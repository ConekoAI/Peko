//! Tauri commands for the model-first catalog (RP6 + model-first migration).
//!
//! The desktop's model management surfaces call these so the UI can list
//! built-in presets, add a configured model, and edit/remove/test catalog
//! entries without shelling out. All commands proxy the model-first
//! `RequestPacket::{ModelList, ModelTemplates, ModelAdd, ModelUpdate,
//! ModelRemove, ModelTest, ModelReload}` variants over the runtime's Unix
//! datagram IPC.
//!
//! Field-name contract: the runtime emits snake_case fields (matching the
//! rest of the IPC envelope); the projections below rename to camelCase on
//! the JS side, matching the `ModelSummary` shapes the
//! TS frontend consumes.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ── ModelSpec mirror (PR 4 / feature/model-first-config) ────────────
//
// The runtime's `peko_runtime::providers::spec::ModelSpec` round-trips
// through IPC as `Option<ModelSpec>`. The desktop is read-only for spec
// (per the IPC contract — edits go through the catalog file via
// `peko model add|edit`), so this is a one-way surface that simply
// lets the gallery render capability badges without further IPC
// round-trips. The wire-format enums are snake_case on the runtime
// side and must mirror verbatim here so the JS layer's string-literal
// unions line up.

fn default_streaming_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct ModelPricingHint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_per_million: Option<f64>,
    /// Price of input read from the prompt cache; `None` = input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_per_million: Option<f64>,
    /// Price of input written to the prompt cache; `None` = input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelToolSupport {
    #[default]
    None,
    FunctionCalling,
    Full,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelThinkingMode {
    #[default]
    Disabled,
    Optional,
    Required,
    CustomBudget,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct ModelSpec {
    #[serde(default)]
    pub image_input: bool,
    #[serde(default)]
    pub audio_input: bool,
    #[serde(default)]
    pub video_input: bool,
    #[serde(default)]
    pub tool_support: ModelToolSupport,
    #[serde(default = "default_streaming_true")]
    pub streaming: bool,
    #[serde(default)]
    pub thinking: ModelThinkingMode,
    #[serde(default)]
    pub json_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricingHint>,
}

/// Catalog-summary view of one configured model entry.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ModelSummary {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    /// Short wire id: `"openai"` or `"anthropic"`.
    pub api_format: String,
    pub base_url: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    pub requires_key: bool,
    pub is_local: bool,
    pub enabled: bool,
    /// PR 4: read-only declarative capability descriptor. `None` for
    /// entries written before the runtime had spec support; the
    /// frontend falls back to `ModelSpec::default()` (text-only) in
    /// that case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ModelSpec>,
    /// How hard the model thinks on every turn (`low` … `max`); `None`
    /// sends no effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The levels the model takes, as listed when it was added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
}

/// Result of live-testing a configured model.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ModelTestResult {
    pub id: String,
    pub ok: bool,
    pub message: String,
    pub latency_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_used: Option<String>,
    pub tested_at: String,
}

/// JS-facing arguments for `model_add`. Converted to the snake_case JSON
/// shape the runtime expects before sending.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelAddArgs {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub custom: bool,
    #[serde(default)]
    pub api_format: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub requires_key: Option<bool>,
    #[serde(default)]
    pub model: Vec<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub credential_id: Option<String>,
    /// Limits, in tokens; `None` leaves them unset.
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// How hard the model thinks (`low` … `max`); `None` sends no effort.
    #[serde(default)]
    pub effort: Option<String>,
    /// The levels the model takes, as its endpoint listed them.
    #[serde(default)]
    pub effort_levels: Vec<String>,
    /// Capabilities (which inputs the model takes, ...); `None` leaves
    /// the entry without a descriptor.
    #[serde(default)]
    pub spec: Option<ModelSpec>,
}

impl ModelAddArgs {
    /// Convert the JS-facing camelCase struct into the snake_case JSON
    /// shape the runtime's `ModelAddArgs` expects.
    fn into_runtime_value(self) -> serde_json::Value {
        let mut value = serde_json::json!({});
        if let Some(v) = self.name {
            value["name"] = v.into();
        }
        if let Some(v) = self.display_name {
            value["display_name"] = v.into();
        }
        if self.custom {
            value["custom"] = true.into();
        }
        if let Some(v) = self.api_format {
            value["api_format"] = v.into();
        }
        if let Some(v) = self.base_url {
            value["base_url"] = v.into();
        }
        if let Some(v) = self.requires_key {
            value["requires_key"] = v.into();
        }
        if !self.model.is_empty() {
            value["model"] = self.model.into();
        }
        if let Some(v) = self.key {
            value["key"] = v.into();
        }
        if let Some(v) = self.credential_id {
            value["credential_id"] = v.into();
        }
        if let Some(v) = self.context_window {
            value["context_window"] = v.into();
        }
        if let Some(v) = self.max_output_tokens {
            value["max_output_tokens"] = v.into();
        }
        if let Some(v) = self.effort {
            value["effort"] = v.into();
        }
        if !self.effort_levels.is_empty() {
            value["effort_levels"] = self.effort_levels.into();
        }
        if let Some(spec) = self.spec {
            value["spec"] = serde_json::to_value(spec).unwrap_or_default();
        }
        value
    }
}

/// JS-facing arguments for `model_update`. Converted to the snake_case JSON
/// shape the runtime expects before sending.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelUpdateArgs {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_key: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Replace the capability descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ModelSpec>,
    /// Replace the effort; `"none"` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl ModelUpdateArgs {
    /// Convert the JS-facing camelCase struct into the snake_case JSON
    /// shape the runtime's `ModelUpdateArgs` expects.
    fn into_runtime_value(self) -> serde_json::Value {
        let mut value = serde_json::json!({ "id": self.id });
        if let Some(v) = self.display_name {
            value["display_name"] = v.into();
        }
        if let Some(v) = self.api_format {
            value["api_format"] = v.into();
        }
        if let Some(v) = self.base_url {
            value["base_url"] = v.into();
        }
        if let Some(v) = self.model_id {
            value["model_id"] = v.into();
        }
        if let Some(v) = self.context_window {
            value["context_window"] = v.into();
        }
        if let Some(v) = self.max_output_tokens {
            value["max_output_tokens"] = v.into();
        }
        if let Some(headers) = self.headers {
            value["headers"] = serde_json::Value::Object(
                headers.into_iter().map(|(k, v)| (k, v.into())).collect(),
            );
        }
        if let Some(v) = self.credential_id {
            value["credential_id"] = v.into();
        }
        if let Some(v) = self.requires_key {
            value["requires_key"] = v.into();
        }
        if let Some(v) = self.enabled {
            value["enabled"] = v.into();
        }
        if let Some(v) = self.effort {
            value["effort"] = v.into();
        }
        if let Some(spec) = self.spec {
            value["spec"] = serde_json::to_value(spec).unwrap_or_default();
        }
        value
    }
}

/// If a runtime response is an error packet, surface its message.
fn check_runtime_error(resp: &serde_json::Value) -> Result<(), String> {
    if resp.get("type").and_then(|t| t.as_str()) == Some("error") {
        let msg = resp
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("runtime error")
            .to_string();
        return Err(msg);
    }
    Ok(())
}

fn project_model(m: &serde_json::Value) -> Option<ModelSummary> {
    let headers = m
        .get("headers")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default();

    let spec = m
        .get("spec")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<ModelSpec>(v.clone()).ok());

    Some(ModelSummary {
        id: m.get("id")?.as_str()?.to_string(),
        display_name: m
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        template_id: m
            .get("template_id")
            .and_then(|v| v.as_str())
            .map(std::string::ToString::to_string),
        api_format: m
            .get("api_format")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        base_url: m
            .get("base_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        model_id: m
            .get("model_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        context_window: m
            .get("context_window")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok()),
        max_output_tokens: m
            .get("max_output_tokens")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok()),
        headers,
        credential_id: m
            .get("credential_id")
            .and_then(|v| v.as_str())
            .map(std::string::ToString::to_string),
        requires_key: m
            .get("requires_key")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        is_local: m.get("is_local").and_then(|v| v.as_bool()).unwrap_or(false),
        enabled: m.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
        spec,
        effort: m.get("effort").and_then(|v| v.as_str()).map(str::to_string),
        effort_levels: m
            .get("effort_levels")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    })
}

fn project_model_tested(value: &serde_json::Value) -> Option<ModelTestResult> {
    Some(ModelTestResult {
        id: value.get("id")?.as_str()?.to_string(),
        ok: value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false),
        message: value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        latency_ms: value
            .get("latency_ms")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        http_status: value
            .get("http_status")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok()),
        model_used: value
            .get("model_used")
            .and_then(|v| v.as_str())
            .map(std::string::ToString::to_string),
        tested_at: value
            .get("tested_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// List configured models from the runtime catalog.
#[tauri::command]
pub async fn model_list() -> Result<Vec<ModelSummary>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_list()
        .await
        .map_err(|e| format!("model_list failed: {e}"))?;
    check_runtime_error(&value)?;
    let models = value
        .get("models")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(project_model).collect())
        .unwrap_or_default();
    Ok(models)
}

/// Add a model to the runtime catalog.
#[tauri::command]
pub async fn model_add(args: ModelAddArgs) -> Result<ModelSummary, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let payload = args.into_runtime_value();
    let value = client
        .model_add(payload)
        .await
        .map_err(|e| format!("model_add failed: {e}"))?;
    check_runtime_error(&value)?;
    project_model(value.get("model").unwrap_or(&serde_json::Value::Null))
        .ok_or_else(|| "model_add response missing `model`".to_string())
}

/// Update an existing configured model.
#[tauri::command]
pub async fn model_update(args: ModelUpdateArgs) -> Result<ModelSummary, String> {
    if args.id.is_empty() {
        return Err("model id must not be empty".to_string());
    }

    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let payload = args.into_runtime_value();
    let value = client
        .model_update(payload)
        .await
        .map_err(|e| format!("model_update failed: {e}"))?;
    check_runtime_error(&value)?;
    project_model(value.get("model").unwrap_or(&serde_json::Value::Null))
        .ok_or_else(|| "model_update response missing `model`".to_string())
}

/// Remove a configured model from the runtime catalog.
#[tauri::command]
pub async fn model_remove(id: String) -> Result<bool, String> {
    if id.is_empty() {
        return Err("model id must not be empty".to_string());
    }

    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_remove(&id)
        .await
        .map_err(|e| format!("model_remove failed: {e}"))?;
    check_runtime_error(&value)?;
    Ok(value
        .get("removed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

/// Live-test a configured model.
#[tauri::command]
pub async fn model_test(id: String) -> Result<ModelTestResult, String> {
    if id.is_empty() {
        return Err("model id must not be empty".to_string());
    }

    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_test(&id)
        .await
        .map_err(|e| format!("model_test failed: {e}"))?;
    check_runtime_error(&value)?;
    project_model_tested(&value)
        .ok_or_else(|| "model_test response missing required fields".to_string())
}

/// The chat models an endpoint offers, read from the endpoint with the
/// key typed into the form, so the model is picked from a list instead
/// of typed. Nothing is stored.
#[tauri::command]
pub async fn model_discover(
    base_url: String,
    api_format: String,
    key: Option<String>,
) -> Result<Vec<DiscoveredModel>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_discover(
            &base_url,
            &api_format,
            key.as_deref().filter(|k| !k.is_empty()),
        )
        .await
        .map_err(|e| format!("model_discover failed: {e}"))?;
    check_runtime_error(&value)?;
    project_models_discovered(&value)
        .ok_or_else(|| "model_discover response missing models".to_string())
}

/// What a model list or models.dev says about a model (runtime
/// `ModelFactsWire`). Every field is optional: absent is "not said".
/// The shape stays snake_case, as `ModelSpec` does.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct ModelFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ModelThinkingFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricingHint>,
}

/// How a model thinks, and the effort levels it takes.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct ModelThinkingFacts {
    #[serde(default)]
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// A model an endpoint lists: `reported` is the endpoint's own word,
/// `suggested` what models.dev says (for the person to accept).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub reported: ModelFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<ModelFacts>,
}

/// `details` when the runtime sends them; a runtime from before them
/// sends ids only.
fn project_models_discovered(value: &serde_json::Value) -> Option<Vec<DiscoveredModel>> {
    let ids = value.get("models")?.as_array()?;
    if let Some(details) = value.get("details").and_then(|d| d.as_array()) {
        if details.len() == ids.len() {
            return Some(
                details
                    .iter()
                    .filter_map(|d| serde_json::from_value(d.clone()).ok())
                    .collect(),
            );
        }
    }
    Some(
        ids.iter()
            .filter_map(|m| m.as_str())
            .map(|id| DiscoveredModel {
                id: id.to_string(),
                display_name: None,
                reported: ModelFacts::default(),
                suggested: None,
            })
            .collect(),
    )
}

/// One provider the runtime names (runtime `ProviderInfo`, ADR-132):
/// where it is and how it is paid for, never which models it has.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// `openai_completions`, `openai_responses`, or `anthropic_messages`.
    pub api_format: String,
    /// `key`, `plan`, `none`.
    #[serde(default)]
    pub auth: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_url: Option<String>,
    #[serde(default)]
    pub has_balance: bool,
    /// `bundled` or `models_dev`.
    #[serde(default)]
    pub source: String,
}

/// `None` when the reply has no `providers` (a runtime from before
/// ADR-132 answers with an error, caught earlier).
fn project_providers(value: &serde_json::Value) -> Option<Vec<ProviderInfo>> {
    Some(
        value
            .get("providers")?
            .as_array()?
            .iter()
            .filter_map(|p| serde_json::from_value(p.clone()).ok())
            .collect(),
    )
}

/// The providers the runtime names, so the endpoint is picked rather
/// than copied from a provider's docs. With `search`, providers from
/// models.dev are offered too. A runtime from before the list answers
/// with none, and the form is filled in by hand as before.
#[tauri::command]
pub async fn provider_list(search: Option<String>) -> Result<Vec<ProviderInfo>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let search = search.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let value = client
        .provider_list(search)
        .await
        .map_err(|e| format!("provider_list failed: {e}"))?;
    if check_runtime_error(&value).is_err() {
        return Ok(Vec::new());
    }
    Ok(project_providers(&value).unwrap_or_default())
}

/// What a provider says is left on an account.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ModelBalance {
    pub remaining: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

/// The rate limits a model's last reply reported.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ModelLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_remaining: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_remaining: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_limit: Option<u64>,
    /// When the request limit fills up again, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_reset_at: Option<String>,
    /// When the token limit fills up again, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_reset_at: Option<String>,
    #[serde(default)]
    pub seen_at: String,
}

/// What is left on a configured model's account (runtime
/// `ModelBalanceResult`). Every part is absent when nothing is known.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct ModelLeft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<ModelBalance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ModelLimits>,
}

/// What is left on a configured model's account: the provider's balance
/// where it has one to ask, and the rate limits its last reply
/// reported. Nothing known (or an older runtime) is an empty answer.
#[tauri::command]
pub async fn model_balance(id: String) -> Result<ModelLeft, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_balance(&id)
        .await
        .map_err(|e| format!("model_balance failed: {e}"))?;
    if check_runtime_error(&value).is_err() {
        return Ok(ModelLeft::default());
    }
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Re-read the model catalog and credential vault from disk.
#[tauri::command]
pub async fn model_reload() -> Result<(usize, usize), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .model_reload()
        .await
        .map_err(|e| format!("model_reload failed: {e}"))?;
    check_runtime_error(&value)?;
    let models_count = value
        .get("models_count")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0);
    let keys_count = value
        .get("keys_count")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0);
    Ok((models_count, keys_count))
}

/// A ChatGPT sign-in the engine started (runtime ADR-115): open `url`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanSignInStarted {
    pub flow_id: String,
    pub url: String,
}

/// A model a ChatGPT plan offers.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanModel {
    pub slug: String,
    pub display_name: String,
    /// What the plan's list says about the model.
    #[serde(default)]
    pub reported: ModelFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested: Option<ModelFacts>,
}

/// Where a ChatGPT sign-in stands.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum PlanSignInState {
    Waiting,
    #[serde(rename_all = "camelCase")]
    Done {
        credential_id: String,
        account: String,
        models: Vec<PlanModel>,
    },
    Failed {
        message: String,
    },
    Gone,
}

fn project_plan_sign_in_started(value: &serde_json::Value) -> Option<PlanSignInStarted> {
    Some(PlanSignInStarted {
        flow_id: value.get("flow_id")?.as_str()?.to_string(),
        url: value.get("url")?.as_str()?.to_string(),
    })
}

fn project_plan_sign_in_state(value: &serde_json::Value) -> Option<PlanSignInState> {
    let state = value.get("state")?;
    let text = |key: &str| state.get(key).and_then(|v| v.as_str()).map(str::to_string);
    Some(match state.get("state")?.as_str()? {
        "waiting" => PlanSignInState::Waiting,
        "done" => PlanSignInState::Done {
            credential_id: text("credential_id")?,
            account: text("account").unwrap_or_default(),
            models: state
                .get("models")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    let slug = m.get("slug")?.as_str()?.to_string();
                    let facts = |key: &str| {
                        m.get(key)
                            .and_then(|v| serde_json::from_value::<ModelFacts>(v.clone()).ok())
                    };
                    Some(PlanModel {
                        display_name: m
                            .get("display_name")
                            .and_then(|v| v.as_str())
                            .map_or_else(|| slug.clone(), str::to_string),
                        slug,
                        reported: facts("reported").unwrap_or_default(),
                        suggested: facts("suggested"),
                    })
                })
                .collect(),
        },
        "failed" => PlanSignInState::Failed {
            message: text("message").unwrap_or_default(),
        },
        _ => PlanSignInState::Gone,
    })
}

/// Start signing in with ChatGPT. The engine runs the sign-in; the app
/// opens the returned address in the browser.
#[tauri::command]
pub async fn chatgpt_sign_in_start() -> Result<PlanSignInStarted, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .chatgpt_sign_in_start(None)
        .await
        .map_err(|e| format!("chatgpt_sign_in_start failed: {e}"))?;
    check_runtime_error(&value)?;
    project_plan_sign_in_started(&value)
        .ok_or_else(|| "chatgpt_sign_in_start response missing required fields".to_string())
}

/// How a ChatGPT sign-in is going. `pasted_url` hands it the address a
/// browser on another computer ended on.
#[tauri::command]
pub async fn chatgpt_sign_in_status(
    flow_id: String,
    pasted_url: Option<String>,
) -> Result<PlanSignInState, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let pasted = pasted_url
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let value = client
        .chatgpt_sign_in_status(&flow_id, pasted)
        .await
        .map_err(|e| format!("chatgpt_sign_in_status failed: {e}"))?;
    check_runtime_error(&value)?;
    project_plan_sign_in_state(&value)
        .ok_or_else(|| "chatgpt_sign_in_status response missing required fields".to_string())
}

/// Stop waiting for a ChatGPT sign-in.
#[tauri::command]
pub async fn chatgpt_sign_in_cancel(flow_id: String) -> Result<(), String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let value = client
        .chatgpt_sign_in_cancel(&flow_id)
        .await
        .map_err(|e| format!("chatgpt_sign_in_cancel failed: {e}"))?;
    check_runtime_error(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_models_project_with_their_details() {
        // A runtime from before `details` sends ids only.
        let v =
            serde_json::json!({"type": "models_discovered", "request_id": 1, "models": ["a", "b"]});
        let ids: Vec<String> = project_models_discovered(&v)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["a", "b"]);
        let v = serde_json::json!({"type": "models_discovered", "request_id": 1,
            "models": ["glm-5.3"],
            "details": [{"id": "glm-5.3",
                "suggested": {"context_window": 1_000_000, "tools": true,
                    "thinking": {"supported": true, "efforts": ["low", "high"]}}}]});
        let m = project_models_discovered(&v).unwrap().remove(0);
        assert_eq!(m.reported, ModelFacts::default());
        let s = m.suggested.clone().unwrap();
        assert_eq!(s.context_window, Some(1_000_000));
        assert_eq!(s.thinking.unwrap().efforts, ["low", "high"]);
        // The app reads camelCase keys around snake_case facts.
        let out = serde_json::to_value(&m).unwrap();
        assert_eq!(out["suggested"]["context_window"], 1_000_000);
        assert!(out.get("displayName").is_none());
        assert_eq!(
            project_models_discovered(&serde_json::json!({"type": "x"})),
            None
        );
    }

    /// ADR-088: the add and edit forms set which inputs a model takes;
    /// the spec reaches the runtime in its snake_case shape.
    #[test]
    fn providers_are_projected_to_camel_case() {
        let reply = serde_json::json!({
            "type": "provider_list_result", "request_id": 1,
            "providers": [
                {"id": "deepseek", "name": "DeepSeek", "base_url": "https://api.deepseek.com",
                 "api_format": "openai_completions", "auth": ["key"],
                 "key_url": "https://platform.deepseek.com/api_keys", "has_balance": true,
                 "source": "bundled"},
                {"id": "acme", "name": "Acme", "base_url": "https://api.acme.example/v1",
                 "api_format": "anthropic_messages", "auth": ["key"], "source": "models_dev"},
            ]
        });
        let providers = project_providers(&reply).unwrap();
        assert_eq!(providers.len(), 2);
        let wire = serde_json::to_value(&providers).unwrap();
        assert_eq!(wire[0]["baseUrl"], "https://api.deepseek.com");
        assert_eq!(wire[0]["apiFormat"], "openai_completions");
        assert_eq!(wire[0]["keyUrl"], "https://platform.deepseek.com/api_keys");
        assert_eq!(wire[0]["hasBalance"], true);
        assert!(wire[1].get("keyUrl").is_none());
        assert_eq!(wire[1]["hasBalance"], false);
        assert!(project_providers(&serde_json::json!({"type": "error"})).is_none());
    }

    #[test]
    fn what_is_left_is_projected_and_may_be_empty() {
        let reply = serde_json::json!({
            "type": "model_balance_result", "request_id": 1, "id": "m",
            "balance": {"remaining": 20.75, "currency": "USD"},
            "limits": {"requests_remaining": 499, "requests_limit": 500,
                       "requests_reset_at": "2026-11-29T00:01:00+00:00",
                       "seen_at": "2026-11-29T00:00:00+00:00"}
        });
        let left: ModelLeft = serde_json::from_value(reply).unwrap();
        let wire = serde_json::to_value(&left).unwrap();
        assert_eq!(wire["balance"]["remaining"], 20.75);
        assert_eq!(wire["limits"]["requestsRemaining"], 499);
        assert_eq!(wire["limits"]["seenAt"], "2026-11-29T00:00:00+00:00");
        assert_eq!(
            wire["limits"]["requestsResetAt"],
            "2026-11-29T00:01:00+00:00"
        );
        assert!(wire["limits"].get("tokensResetAt").is_none());
        let empty: ModelLeft = serde_json::from_value(serde_json::json!({
            "type": "model_balance_result", "request_id": 1, "id": "m"
        }))
        .unwrap();
        assert_eq!(empty, ModelLeft::default());
    }

    #[test]
    fn model_args_carry_the_spec() {
        let spec = ModelSpec {
            image_input: true,
            audio_input: true,
            video_input: true,
            tool_support: ModelToolSupport::FunctionCalling,
            ..Default::default()
        };
        let add = ModelAddArgs {
            spec: Some(spec.clone()),
            context_window: Some(1_000_000),
            max_output_tokens: Some(128_000),
            ..Default::default()
        }
        .into_runtime_value();
        assert_eq!(add["context_window"], 1_000_000);
        assert_eq!(add["max_output_tokens"], 128_000);
        let thinking = ModelAddArgs {
            effort: Some("high".into()),
            effort_levels: vec!["low".into(), "high".into()],
            ..Default::default()
        }
        .into_runtime_value();
        assert_eq!(thinking["effort"], "high");
        assert_eq!(
            thinking["effort_levels"],
            serde_json::json!(["low", "high"])
        );
        let cleared = ModelUpdateArgs {
            id: "m".into(),
            effort: Some("none".into()),
            ..Default::default()
        }
        .into_runtime_value();
        assert_eq!(cleared["effort"], "none");
        let summary = project_model(&serde_json::json!({
            "id": "m", "effort": "max", "effort_levels": ["low", "max"]
        }))
        .unwrap();
        assert_eq!(summary.effort.as_deref(), Some("max"));
        assert_eq!(summary.effort_levels, ["low", "max"]);
        assert_eq!(add["spec"]["video_input"], true);
        assert_eq!(add["spec"]["tool_support"], "function_calling");
        let update = ModelUpdateArgs {
            id: "omni".into(),
            spec: Some(spec),
            ..Default::default()
        }
        .into_runtime_value();
        assert_eq!(update["spec"]["audio_input"], true);
    }

    #[test]
    fn model_add_args_converts_to_runtime_snake_case() {
        let args = ModelAddArgs {
            name: Some("my-claude".to_string()),
            display_name: Some("My Claude".to_string()),
            custom: true,
            api_format: Some("responses".to_string()),
            base_url: Some("https://api.example.com/v1".to_string()),
            requires_key: Some(true),
            model: vec!["claude-3-5-haiku-latest".to_string()],
            key: Some("secret".to_string()),
            credential_id: None,
            context_window: None,
            max_output_tokens: None,
            effort: None,
            effort_levels: Vec::new(),
            spec: None,
        };
        let value = args.into_runtime_value();
        assert!(value.get("template").is_none());
        assert!(value.get("spec").is_none());
        assert_eq!(value["api_format"].as_str(), Some("responses"));
        assert_eq!(
            value["base_url"].as_str(),
            Some("https://api.example.com/v1")
        );
        assert_eq!(value["custom"].as_bool(), Some(true));
        assert_eq!(value["name"].as_str(), Some("my-claude"));
        assert_eq!(value["display_name"].as_str(), Some("My Claude"));
        assert_eq!(value["requires_key"].as_bool(), Some(true));
        assert_eq!(value["model"].as_array().map(|a| a.len()), Some(1));
        assert_eq!(value["key"].as_str(), Some("secret"));
        // camelCase keys must not leak into the runtime payload.
        assert!(value.get("displayName").is_none());
        assert!(value.get("apiFormat").is_none());
    }

    #[test]
    fn model_update_args_converts_all_fields() {
        let args = ModelUpdateArgs {
            id: "claude-haiku".to_string(),
            display_name: Some("Claude Haiku (edited)".to_string()),
            api_format: Some("anthropic_messages".to_string()),
            base_url: Some("https://api.anthropic.com".to_string()),
            model_id: Some("claude-3-5-haiku-latest".to_string()),
            context_window: Some(200000),
            max_output_tokens: Some(4096),
            headers: Some(BTreeMap::from([(
                "Anthropic-Version".to_string(),
                "2023-06-01".to_string(),
            )])),
            credential_id: Some("cred-1".to_string()),
            requires_key: Some(true),
            enabled: Some(false),
            spec: None,
            effort: Some("low".to_string()),
        };
        let value = args.into_runtime_value();
        assert_eq!(value["effort"], "low");
        assert_eq!(value["id"].as_str(), Some("claude-haiku"));
        assert_eq!(
            value["display_name"].as_str(),
            Some("Claude Haiku (edited)")
        );
        assert_eq!(value["api_format"].as_str(), Some("anthropic_messages"));
        assert_eq!(
            value["base_url"].as_str(),
            Some("https://api.anthropic.com")
        );
        assert_eq!(value["model_id"].as_str(), Some("claude-3-5-haiku-latest"));
        assert_eq!(value["context_window"].as_u64(), Some(200000));
        assert_eq!(value["max_output_tokens"].as_u64(), Some(4096));
        assert_eq!(value["credential_id"].as_str(), Some("cred-1"));
        assert_eq!(value["enabled"].as_bool(), Some(false));

        let headers = value["headers"].as_object().expect("headers object");
        assert_eq!(
            headers.get("Anthropic-Version").and_then(|v| v.as_str()),
            Some("2023-06-01")
        );

        // camelCase keys must not leak into the runtime payload.
        assert!(value.get("displayName").is_none());
        assert!(value.get("modelId").is_none());
    }

    #[test]
    fn model_update_args_omits_none_fields() {
        let args = ModelUpdateArgs {
            id: "openai".to_string(),
            ..Default::default()
        };
        let value = args.into_runtime_value();
        assert!(value["display_name"].is_null());
    }

    #[test]
    fn project_model_maps_runtime_snake_case() {
        let value = serde_json::json!({
            "id": "claude-haiku",
            "display_name": "Claude Haiku",
            "template_id": "anthropic",
            "api_format": "anthropic",
            "base_url": "https://api.anthropic.com",
            "model_id": "claude-3-5-haiku-latest",
            "context_window": 200000u64,
            "max_output_tokens": 4096u64,
            "headers": { "Anthropic-Version": "2023-06-01" },
            "credential_id": "cred-1",
            "requires_key": true,
            "is_local": false,
            "enabled": true,
        });
        let m = project_model(&value).expect("should project");
        assert_eq!(m.id, "claude-haiku");
        assert_eq!(m.template_id.as_deref(), Some("anthropic"));
        assert_eq!(m.api_format, "anthropic");
        assert_eq!(m.model_id, "claude-3-5-haiku-latest");
        assert_eq!(m.context_window, Some(200000));
        assert_eq!(m.max_output_tokens, Some(4096));
        assert_eq!(m.credential_id.as_deref(), Some("cred-1"));
        assert!(m.enabled);
    }

    #[test]
    fn project_model_missing_id_returns_none() {
        let value = serde_json::json!({ "display_name": "No id" });
        assert!(project_model(&value).is_none());
    }

    #[test]
    fn project_model_passes_spec_through() {
        // The runtime emits ModelSpec with snake_case nested enums and
        // an optional pricing object. The desktop projection must
        // round-trip both faithfully so the JS layer's string-literal
        // unions (snake_case 'function_calling' / 'custom_budget'
        // etc.) line up.
        let value = serde_json::json!({
            "id": "openai-gpt-4o",
            "display_name": "GPT-4o",
            "api_format": "openai",
            "base_url": "https://api.openai.com/v1",
            "model_id": "gpt-4o",
            "requires_key": true,
            "is_local": false,
            "enabled": true,
            "spec": {
                "image_input": true,
                "audio_input": false,
                "tool_support": "function_calling",
                "streaming": true,
                "thinking": "disabled",
                "json_mode": true,
                "pricing": {
                    "input_per_million": 2.50,
                    "output_per_million": 10.0,
                }
            }
        });
        let m = project_model(&value).expect("should project");
        let spec = m.spec.expect("spec projected");
        assert!(spec.image_input);
        assert!(!spec.audio_input);
        assert_eq!(spec.tool_support, ModelToolSupport::FunctionCalling);
        assert_eq!(spec.thinking, ModelThinkingMode::Disabled);
        assert!(spec.json_mode);
        assert!(spec.streaming);
        let pricing = spec.pricing.expect("pricing projected");
        assert_eq!(pricing.input_per_million, Some(2.5));
        assert_eq!(pricing.output_per_million, Some(10.0));
    }

    #[test]
    fn project_model_with_no_spec_leaves_spec_none() {
        let value = serde_json::json!({
            "id": "ollama-llama",
            "display_name": "Ollama Llama",
            "api_format": "openai",
            "base_url": "http://localhost:11434/v1",
            "model_id": "llama3.1",
            "requires_key": false,
            "is_local": true,
            "enabled": true,
        });
        let m = project_model(&value).expect("should project");
        assert!(m.spec.is_none());
    }

    #[test]
    fn project_model_spec_required_thinking_snake_case() {
        // o1-style entry: streaming off, thinking required, vision off.
        let value = serde_json::json!({
            "id": "openai-o1",
            "display_name": "o1",
            "api_format": "openai",
            "base_url": "https://api.openai.com/v1",
            "model_id": "o1",
            "requires_key": true,
            "is_local": false,
            "enabled": true,
            "spec": {
                "image_input": false,
                "audio_input": false,
                "tool_support": "function_calling",
                "streaming": false,
                "thinking": "required",
                "json_mode": true,
            }
        });
        let m = project_model(&value).expect("should project");
        let spec = m.spec.expect("spec projected");
        assert!(!spec.streaming);
        assert_eq!(spec.thinking, ModelThinkingMode::Required);
        assert!(!spec.image_input);
    }

    #[test]
    fn project_model_tested_maps_all_fields() {
        let value = serde_json::json!({
            "id": "claude-haiku",
            "ok": true,
            "message": "ok",
            "latency_ms": 123u64,
            "http_status": 200u64,
            "model_used": "claude-3-5-haiku-latest",
            "tested_at": "2026-07-16T00:00:00Z",
        });
        let r = project_model_tested(&value).expect("should project");
        assert_eq!(r.id, "claude-haiku");
        assert!(r.ok);
        assert_eq!(r.message, "ok");
        assert_eq!(r.latency_ms, 123);
        assert_eq!(r.http_status, Some(200));
        assert_eq!(r.model_used.as_deref(), Some("claude-3-5-haiku-latest"));
        assert_eq!(r.tested_at, "2026-07-16T00:00:00Z");
    }

    #[test]
    fn plan_sign_in_replies_are_projected() {
        let started = serde_json::json!({
            "type": "chatgpt_sign_in_started", "request_id": 1,
            "flow_id": "f-1", "url": "https://auth.openai.com/api/accounts/authorize?x"
        });
        assert_eq!(
            project_plan_sign_in_started(&started),
            Some(PlanSignInStarted {
                flow_id: "f-1".into(),
                url: "https://auth.openai.com/api/accounts/authorize?x".into()
            })
        );
        let state = |s: serde_json::Value| {
            project_plan_sign_in_state(&serde_json::json!({
                "type": "chatgpt_sign_in_state", "request_id": 1, "flow_id": "f-1", "state": s
            }))
        };
        assert_eq!(
            state(serde_json::json!({"state": "waiting"})),
            Some(PlanSignInState::Waiting)
        );
        assert_eq!(
            state(serde_json::json!({
                "state": "done", "credential_id": "c-1", "account": "a@example.com",
                "models": [{"slug": "gpt-6.2-sol", "display_name": "GPT-6.2-Sol",
                    "reported": {"context_window": 272_000}}]
            })),
            Some(PlanSignInState::Done {
                credential_id: "c-1".into(),
                account: "a@example.com".into(),
                models: vec![PlanModel {
                    slug: "gpt-6.2-sol".into(),
                    display_name: "GPT-6.2-Sol".into(),
                    reported: ModelFacts {
                        context_window: Some(272_000),
                        ..Default::default()
                    },
                    suggested: None,
                }],
            })
        );
        assert_eq!(
            state(serde_json::json!({"state": "failed", "message": "declined"})),
            Some(PlanSignInState::Failed {
                message: "declined".into()
            })
        );
        assert_eq!(
            state(serde_json::json!({"state": "gone"})),
            Some(PlanSignInState::Gone)
        );
        // The front end reads camelCase and a `state` tag.
        let done = serde_json::to_value(PlanSignInState::Done {
            credential_id: "c-1".into(),
            account: "a".into(),
            models: vec![],
        })
        .unwrap();
        assert_eq!(done["state"], "done");
        assert_eq!(done["credentialId"], "c-1");
    }
}
