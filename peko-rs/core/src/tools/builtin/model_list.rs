//! `ModelList` builtin — discover what models are configured in the
//! principal's catalog before picking which one to spawn a child
//! agent against.
//!
//! Phase 2 of `feature/multi-model-subagents`. Sister of the F35
//! Registered per agent with a weak model-catalog handle.
//!
//! ## Why a tool
//!
//! A parent agent that wants to pick a cheap model for cron or a
//! strong model for analysis needs an in-band discovery path that
//! doesn't require poking at `peko model list` from a shell. The
//! standardized `ModelSpec` (PR 1 of `feature/model-first-config`)
//! captures capability flags, but subjective quality ("very
//! capable, use it for coding") and routing intent ("use it for
//! cron") live in the new `note` field on `ModelConfig` (also Phase
//! 2). `ModelList` surfaces both.
//!
//! ## Filter args
//!
//! - `filter`: one of [`FILTERS`]. Keeps entries whose spec declares the
//!   capability; entries without a spec are named in `unknown`.
//! - `contains`: text in `id`, `display_name` or `note`, ignoring case.
//!   Combined with `filter`, both must match.
//!
//! ## Output shape
//!
//! `{ "count": N, "entries": [...], "unknown"?: [ids] }`. An entry holds
//! only what helps choose a model ([`entry_json`]): never the endpoint,
//! credential id or header values, which can be secret.

use std::sync::Weak;

use async_trait::async_trait;
use serde_json::{json, Value};

use peko_providers::catalog::{ModelCatalog, ModelConfig};
use peko_tools_core::{Tool, ToolError};

/// Synthetic tool name surfaced to the LLM. Single source of truth
/// so registration sites (root) and tests don't drift.
pub const MODEL_LIST_TOOL_NAME: &str = "ModelList";

/// The capabilities `filter` takes.
const FILTERS: [&str; 6] = [
    "vision",
    "tools",
    "thinking",
    "priced",
    "json_mode",
    "decisions",
];

/// `ModelList` builtin — returns the principal's catalog of
/// configured models, optionally filtered.
///
/// Holds a `Weak<ModelCatalog>` rather than `Arc` so the tool does
/// not extend the catalog's lifetime past the daemon itself.
pub struct ModelListTool {
    catalog: Weak<ModelCatalog>,
}

impl ModelListTool {
    /// Construct with a weak handle to the principal's catalog.
    #[must_use]
    pub fn new(catalog: Weak<ModelCatalog>) -> Self {
        Self { catalog }
    }
}

impl std::fmt::Debug for ModelListTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelListTool").finish_non_exhaustive()
    }
}

#[async_trait]
impl Tool for ModelListTool {
    fn name(&self) -> &'static str {
        MODEL_LIST_TOOL_NAME
    }

    fn description(&self) -> String {
        "The models set up on this computer: `id` (pass it as `model` to Agent or ModelCall), \
         context window, what each can do, price and your owner's note. `filter` keeps models \
         known to have a capability; `unknown` names those with nothing recorded."
            .to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "filter": {
                    "type": "string",
                    "enum": FILTERS,
                    "description": "`decisions`: takes ModelCall's `questions`. With `contains`, both must match."
                },
                "contains": {
                    "type": "string",
                    "description": "Text in the id, name or note; case does not matter."
                }
            },
            "additionalProperties": false
        })
    }

    fn parallelizable(&self) -> bool {
        // Read-only snapshot of the catalog. Safe to run alongside
        // itself or other tools.
        true
    }

    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        // ── 1. Parse optional arguments ─────────────────────────────────
        let filter = params
            .get("filter")
            .and_then(Value::as_str)
            .map(str::to_string);
        let contains = params
            .get("contains")
            .and_then(Value::as_str)
            .map(str::to_string);

        // `filter` is constrained by the JSON Schema, but `additionalProperties`
        // is `false` so unknown keys fail validation upstream. We still
        // do a defensive bounds check here in case the validator is
        // bypassed in tests.
        if let Some(ref f) = filter {
            if !FILTERS.contains(&f.as_str()) {
                return Err(ToolError::Other(format!(
                    "unknown filter '{f}'; expected one of {}",
                    FILTERS.join(", ")
                ))
                .into());
            }
        }

        // ── 2. Upgrade the Weak ref; bail if the catalog is gone ────────
        let catalog = self
            .catalog
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("the engine is stopping; ModelList cannot run"))?;

        // ── 3. Snapshot the catalog and apply filters ──────────────────
        let entries = catalog.list_all().await;
        let mut matched: Vec<&ModelConfig> = entries
            .iter()
            .filter(|e| contains_matches(e, contains.as_deref()))
            .collect();

        // Stable order: id ASC. Same ordering as `peko model list`.
        matched.sort_by(|a, b| a.id.cmp(&b.id));
        // Nothing recorded is not a no: name the entries a filter cannot judge.
        let unknown: Vec<&str> = matched
            .iter()
            .filter(|e| filter.is_some() && e.spec.is_none())
            .map(|e| e.id.as_str())
            .collect();
        matched.retain(|e| filter_matches(e, filter.as_deref()));

        let entries: Vec<Value> = matched.iter().map(|e| entry_json(e)).collect();
        let mut out = json!({ "count": entries.len(), "entries": entries });
        if !unknown.is_empty() {
            out["unknown"] = json!(unknown);
        }
        Ok(out)
    }
}

/// Apply the `filter` predicate. `None` means no capability filter.
fn filter_matches(e: &ModelConfig, filter: Option<&str>) -> bool {
    let Some(f) = filter else {
        return true;
    };
    match f {
        "vision" => e.spec.as_ref().is_some_and(|s| s.image_input),
        "tools" => e.spec.as_ref().is_some_and(|s| {
            use peko_providers::spec::ToolSupport;
            !matches!(s.tool_support, ToolSupport::None)
        }),
        "thinking" => e.spec.as_ref().is_some_and(|s| {
            use peko_providers::spec::ThinkingMode;
            !matches!(s.thinking, ThinkingMode::Disabled)
        }),
        "priced" => e
            .spec
            .as_ref()
            .and_then(|s| s.pricing.as_ref())
            .is_some_and(|p| p.input_per_million.is_some() || p.output_per_million.is_some()),
        "json_mode" => e.spec.as_ref().is_some_and(|s| s.json_mode),
        "decisions" => e.spec.as_ref().is_some_and(|s| s.decisions),
        // Unknown filter values are rejected in `execute`; reaching
        // here with an unknown value is a programmer error.
        _ => true,
    }
}

/// Whether `needle` is in the entry's `id`, `display_name` or `note`,
/// ignoring case. Empty needle = no-op.
fn contains_matches(e: &ModelConfig, needle: Option<&str>) -> bool {
    let Some(needle) = needle.map(str::to_lowercase) else {
        return true;
    };
    [Some(&e.id), Some(&e.display_name), e.note.as_ref()]
        .into_iter()
        .flatten()
        .any(|text| text.to_lowercase().contains(&needle))
}

/// What the caller needs to choose a model. Fields with nothing recorded
/// are left out, and `enabled` appears only when the model is off.
fn entry_json(e: &ModelConfig) -> Value {
    use peko_providers::spec::{ThinkingMode, ToolSupport};

    let mut entry = json!({
        "id": e.id,
        "display_name": e.display_name,
        "model_id": e.model_id,
        "context_window": e.context_window,
        "max_output_tokens": e.max_output_tokens,
        "effort": e.effort.map(|x| x.as_wire()),
        "note": e.note,
        "enabled": (!e.enabled).then_some(false),
    });
    if let Some(s) = &e.spec {
        entry["image_input"] = json!(s.image_input);
        entry["audio_input"] = json!(s.audio_input);
        entry["video_input"] = json!(s.video_input);
        entry["tool_support"] = json!(match s.tool_support {
            ToolSupport::None => "none",
            ToolSupport::FunctionCalling => "function_calling",
            ToolSupport::Full => "full",
        });
        entry["thinking"] = json!(match s.thinking {
            ThinkingMode::Disabled => "disabled",
            ThinkingMode::Optional => "optional",
            ThinkingMode::Required => "required",
            ThinkingMode::CustomBudget => "custom_budget",
        });
        entry["json_mode"] = json!(s.json_mode);
        entry["decisions"] = json!(s.decisions);
        if let Some(p) = &s.pricing {
            let mut pricing = json!({
                "input_per_million": p.input_per_million,
                "output_per_million": p.output_per_million,
                "cache_read_per_million": p.cache_read_per_million,
                "cache_write_per_million": p.cache_write_per_million,
            });
            drop_nulls(&mut pricing);
            entry["pricing"] = pricing;
        }
    }
    drop_nulls(&mut entry);
    entry
}

fn drop_nulls(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, field| !field.is_null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_providers::catalog::{ApiFormat, ModelCatalog, ModelCatalogFile, ModelConfig};
    use peko_providers::spec::{ModelSpec, PricingHint, ThinkingMode, ToolSupport};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// Build a stub catalog with one entry whose fields we control.
    async fn catalog_with_entry(e: ModelConfig) -> Arc<ModelCatalog> {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("models.toml");
        let mut entries = BTreeMap::new();
        entries.insert(e.id.clone(), e);
        let file = ModelCatalogFile {
            version: "1".to_string(),
            entries,
        };
        std::fs::write(&path, toml::to_string(&file).expect("serialize catalog"))
            .expect("write catalog");
        ModelCatalog::load_or_init(&path)
            .await
            .expect("load catalog")
    }

    fn entry(
        id: &str,
        display_name: &str,
        spec: Option<ModelSpec>,
        note: Option<&str>,
    ) -> ModelConfig {
        let mut headers = BTreeMap::new();
        headers.insert("X-Stub".to_string(), "true".to_string());
        ModelConfig {
            effort: None,
            effort_levels: Vec::new(),
            id: id.to_string(),
            display_name: display_name.to_string(),
            template_id: None,
            api_format: ApiFormat::AnthropicMessages,
            base_url: "https://example.test".to_string(),
            model_id: format!("wire-{id}"),
            context_window: Some(100_000),
            max_output_tokens: Some(8_000),
            headers,
            credential_id: None,
            requires_key: true,
            enabled: true,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            compat: None,
            spec,
            note: note.map(str::to_string),
        }
    }

    fn vision_spec() -> ModelSpec {
        ModelSpec {
            image_input: true,
            audio_input: false,
            video_input: false,
            tool_support: ToolSupport::FunctionCalling,
            streaming: true,
            thinking: ThinkingMode::Optional,
            json_mode: true,
            decisions: false,
            pricing: Some(PricingHint {
                input_per_million: Some(3.0),
                output_per_million: Some(15.0),
                ..Default::default()
            }),
        }
    }

    fn text_only_spec() -> ModelSpec {
        ModelSpec {
            image_input: false,
            audio_input: false,
            video_input: false,
            tool_support: ToolSupport::None,
            streaming: true,
            thinking: ThinkingMode::Disabled,
            json_mode: false,
            decisions: false,
            pricing: None,
        }
    }

    #[tokio::test]
    async fn model_list_returns_all_when_no_filter() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool.execute(json!({})).await.expect("execute");
        assert_eq!(out["count"], 1);
        assert_eq!(out["entries"][0]["id"], "alpha");
    }

    #[tokio::test]
    async fn model_list_vision_filter_drops_text_only() {
        let cat = catalog_with_entry(entry("vision", "Vision", Some(vision_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));

        let out = tool
            .execute(json!({ "filter": "vision" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1);

        // Now make a second catalog with text-only entry and verify it's filtered out.
        let cat2 = catalog_with_entry(entry("plain", "Plain", Some(text_only_spec()), None)).await;
        let tool2 = ModelListTool::new(Arc::downgrade(&cat2));
        let out2 = tool2
            .execute(json!({ "filter": "vision" }))
            .await
            .expect("execute");
        assert_eq!(out2["count"], 0);
    }

    #[tokio::test]
    async fn model_list_priced_filter_requires_pricing_hint() {
        let priced = entry("priced", "Priced", Some(vision_spec()), None);
        let no_price_spec = ModelSpec {
            pricing: None,
            ..vision_spec()
        };
        let unpriced = entry("unpriced", "Unpriced", Some(no_price_spec), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("models.toml");
        let mut entries = BTreeMap::new();
        entries.insert(priced.id.clone(), priced);
        entries.insert(unpriced.id.clone(), unpriced);
        std::fs::write(
            &path,
            toml::to_string(&ModelCatalogFile {
                version: "1".to_string(),
                entries,
            })
            .expect("serialize"),
        )
        .expect("write");
        let cat = ModelCatalog::load_or_init(&path).await.expect("load");

        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool
            .execute(json!({ "filter": "priced" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1);
        assert_eq!(out["entries"][0]["id"], "priced");
    }

    /// Header values, the credential id and the endpoint are not the
    /// caller's to see; what is not recorded is left out.
    #[tokio::test]
    async fn an_entry_holds_what_helps_choose_a_model_and_nothing_secret() {
        let mut gateway = entry("gw", "Gateway", Some(vision_spec()), Some("for reading"));
        gateway
            .headers
            .insert("X-Api-Key".into(), "sk-tenant-secret".into());
        gateway.credential_id = Some("cred-42".into());
        gateway.base_url = "https://gateway.internal".into();
        let cat = catalog_with_entry(gateway).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool.execute(json!({})).await.expect("execute");
        assert_eq!(
            out["entries"][0],
            json!({
                "id": "gw",
                "display_name": "Gateway",
                "model_id": "wire-gw",
                "context_window": 100_000,
                "max_output_tokens": 8_000,
                "note": "for reading",
                "image_input": true,
                "audio_input": false,
                "video_input": false,
                "tool_support": "function_calling",
                "thinking": "optional",
                "json_mode": true,
                "decisions": false,
                "pricing": {"input_per_million": 3.0, "output_per_million": 15.0},
            })
        );

        let mut off = entry("off", "Off", None, None);
        off.enabled = false;
        let cat = catalog_with_entry(off).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool.execute(json!({})).await.expect("execute");
        assert_eq!(
            out["entries"][0],
            json!({
                "id": "off",
                "display_name": "Off",
                "model_id": "wire-off",
                "context_window": 100_000,
                "max_output_tokens": 8_000,
                "enabled": false,
            })
        );
    }

    /// Every capability filter keeps only entries whose spec declares the
    /// capability; an entry with no spec is named as unknown.
    #[tokio::test]
    async fn capability_filters_keep_only_entries_that_declare_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("models.toml");
        let entries: BTreeMap<_, _> = [
            entry(
                "rich",
                "Rich",
                Some(ModelSpec {
                    decisions: true,
                    ..vision_spec()
                }),
                None,
            ),
            entry("plain", "Plain", Some(text_only_spec()), None),
            entry("unspecced", "Unspecced", None, None),
        ]
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect();
        std::fs::write(
            &path,
            toml::to_string(&ModelCatalogFile {
                version: "1".to_string(),
                entries,
            })
            .expect("serialize"),
        )
        .expect("write");
        let cat = ModelCatalog::load_or_init(&path).await.expect("load");
        let tool = ModelListTool::new(Arc::downgrade(&cat));

        for filter in FILTERS {
            let out = tool
                .execute(json!({ "filter": filter }))
                .await
                .expect("execute");
            let ids: Vec<_> = out["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(ids, ["rich"], "filter {filter}");
            assert_eq!(out["unknown"], json!(["unspecced"]), "filter {filter}");
        }
        let both = tool
            .execute(json!({ "filter": "vision", "contains": "rich" }))
            .await
            .expect("execute");
        assert!(both.get("unknown").is_none(), "{both}");
        let all = tool.execute(json!({})).await.expect("execute");
        assert_eq!(all["count"], 3);
        assert!(all.get("unknown").is_none(), "{all}");
    }

    /// Each entry reports its spec; a needle that matches nothing returns
    /// nothing; one known price (input or output) makes an entry priced.
    #[tokio::test]
    async fn entries_report_their_spec_and_filters_exclude_non_matches() {
        let input_only = ModelSpec {
            pricing: Some(PricingHint {
                input_per_million: Some(1.0),
                output_per_million: None,
                ..Default::default()
            }),
            ..text_only_spec()
        };
        let cat = catalog_with_entry(entry("cheap", "Cheap", Some(input_only), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));

        let all = tool.execute(json!({})).await.expect("execute");
        let spec = &all["entries"][0];
        assert_eq!(spec["tool_support"], "none", "{all}");
        assert_eq!(spec["thinking"], "disabled");
        assert_eq!(spec["image_input"], false);
        assert_eq!(spec["pricing"]["input_per_million"], 1.0);

        let priced = tool
            .execute(json!({"filter": "priced"}))
            .await
            .expect("execute");
        assert_eq!(priced["count"], 1, "input price alone counts: {priced}");
        let none = tool
            .execute(json!({"contains": "zzz"}))
            .await
            .expect("execute");
        assert_eq!(none["count"], 0, "{none}");
    }

    #[tokio::test]
    async fn model_list_contains_matches_note() {
        let cat = catalog_with_entry(entry(
            "haiku",
            "Haiku",
            Some(text_only_spec()),
            Some("very cheap, use it for cron"),
        ))
        .await;

        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool
            .execute(json!({ "contains": "cron" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1, "note substring must match");

        let out2 = tool
            .execute(json!({ "contains": "CRON" }))
            .await
            .expect("execute");
        assert_eq!(out2["count"], 1, "note match must be case-insensitive");
    }

    #[tokio::test]
    async fn model_list_contains_matches_id_and_display_name() {
        let cat =
            catalog_with_entry(entry("haiku", "Haiku 4.5", Some(text_only_spec()), None)).await;

        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool
            .execute(json!({ "contains": "haiku" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1, "id substring must match");

        let cat = catalog_with_entry(entry("GPT-5", "Five", None, None)).await;
        let upper = ModelListTool::new(Arc::downgrade(&cat));
        let out = upper
            .execute(json!({ "contains": "gpt" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1, "id match must ignore case");

        let out2 = tool
            .execute(json!({ "contains": "4.5" }))
            .await
            .expect("execute");
        assert_eq!(out2["count"], 1, "display_name substring must match");
    }

    #[tokio::test]
    async fn model_list_empty_needle_returns_all() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let out = tool
            .execute(json!({ "contains": "" }))
            .await
            .expect("execute");
        assert_eq!(out["count"], 1);
    }

    #[tokio::test]
    async fn model_list_rejects_unknown_filter() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let result = tool.execute(json!({ "filter": "magic" })).await;
        assert!(result.is_err(), "unknown filter must error");
    }

    #[tokio::test]
    async fn model_list_drops_catalog_when_weak_drops() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        drop(cat);
        let result = tool.execute(json!({})).await;
        assert!(result.is_err(), "dropped Weak must error");
    }

    #[tokio::test]
    async fn model_list_metadata_is_direct_and_parallelizable() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        assert_eq!(tool.name(), MODEL_LIST_TOOL_NAME);
        assert!(tool.parallelizable());
    }

    #[tokio::test]
    async fn model_list_schema_advertises_filter_and_contains() {
        let cat = catalog_with_entry(entry("alpha", "Alpha", Some(text_only_spec()), None)).await;
        let tool = ModelListTool::new(Arc::downgrade(&cat));
        let schema = tool.parameters();
        let props = schema["properties"].as_object().expect("properties");
        assert!(props.contains_key("filter"));
        assert!(props.contains_key("contains"));
        let filter_enum: Vec<&str> = schema["properties"]["filter"]["enum"]
            .as_array()
            .expect("enum")
            .iter()
            .map(|v| v.as_str().expect("string"))
            .collect();
        for f in FILTERS {
            assert!(filter_enum.contains(&f), "missing filter enum value {f}");
        }
        assert_eq!(schema["additionalProperties"], json!(false));
    }
}
