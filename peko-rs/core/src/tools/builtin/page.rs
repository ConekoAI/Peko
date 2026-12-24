//! Owner-approved static releases. See ADR-162.
use crate::tunnel::page_publish::{run, Action};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use peko_tools_core::{Origin, Tool, ToolContext};
use serde_json::{json, Value};
use std::path::Path;

/// The reviewed snapshot's digest, on the call saved for approval. Never
/// part of the public schema: only an approved replay carries it.
pub(crate) const DIGEST_PARAM: &str = "_page_digest";

pub struct PageTool;

impl PageTool {
    /// The dispatcher adds the snapshot digest to the call saved for approval.
    pub(crate) async fn prepare(params: &mut Value, workspace: Option<&Path>) -> Result<String> {
        let action: Action =
            serde_json::from_value(params.clone()).context("Invalid Page action or arguments")?;
        let root = workspace.context("Page needs the peko's workspace")?;
        let review = run(action, Some(root.into()), None).await?;
        params[DIGEST_PARAM] = review["digest"].clone();
        let mut reason = review["review"]
            .as_str()
            .context("Missing page review")?
            .to_owned();
        if let Some(url) = review["preview"].as_str() {
            reason += &format!("\nLocal preview (10 min): {url}");
        }
        Ok(reason)
    }
}

#[async_trait]
impl Tool for PageTool {
    fn name(&self) -> &'static str {
        "Page"
    }

    fn description(&self) -> String {
        "Manage public static pages as your owner. List pages, review history, restore a retained release, publish a workspace HTML file, ZIP or folder containing index.html, or remove a page. Use slug for a new address or replace for an existing URL. Each change waits for one owner approval. Everyone with the link can copy all files. Never include secrets. Share the returned link separately. See the publishing page of the peko skill.\n\n## Result\nList returns publishing and pages. A completed change returns page with url and state.".into()
    }

    fn parameters(&self) -> Value {
        json!({"type":"object","required":["action"],"additionalProperties":false,"properties":{
            "action":{"type":"string","enum":["list","publish","remove","history","restore"],"description":"What to do."},
            "spa":{"type":"boolean","description":"For publish, serve index.html on unmatched extensionless navigation."},
            "version":{"type":"string","description":"Release UUID from history to restore."},
            "path":{"type":"string","description":"Source for publish, inside your workspace."},
            "slug":{"type":"string","description":"New URL prefix, up to 40 lowercase letters, digits and single hyphens."},
            "replace":{"type":"string","description":"Existing URL to update instead of creating a page."},
            "address":{"type":"string","description":"Page URL for history, restore or remove."}
        }})
    }
    fn parallelizable(&self) -> bool {
        false
    }
    async fn resolve_call(&self, params: &Value, _ctx: &ToolContext) -> Result<Option<Value>> {
        let mut params = params.clone();
        params.as_object_mut().and_then(|o| o.remove(DIGEST_PARAM));
        serde_json::from_value::<Action>(params)?;
        Ok(None)
    }
    async fn execute(&self, _params: Value) -> Result<Value> {
        anyhow::bail!("Page needs a ToolContext")
    }
    async fn execute_with_context(&self, mut params: Value, ctx: &ToolContext) -> Result<Value> {
        ensure!(
            ctx.acting_for().is_owner(),
            "Only an owner run can manage pages"
        );
        let digest = params.as_object_mut().and_then(|o| o.remove(DIGEST_PARAM));
        let action: Action = serde_json::from_value(params)?;
        if matches!(action, Action::List | Action::History { .. }) {
            return run(action, None, None).await;
        }
        ensure!(
            matches!(ctx.acting_for().origin, Origin::Approval { .. }),
            "A page change requires owner approval"
        );
        let approved = digest
            .as_ref()
            .and_then(Value::as_str)
            .context("Missing approved snapshot")?;
        let root = ctx.workspace.as_deref().context("Missing workspace")?;
        run(action, Some(root.into()), Some(approved)).await
    }
}
