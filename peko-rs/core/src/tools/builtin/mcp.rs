//! Operational MCP surface; configuration remains ordinary workspace files.
use crate::extensions::mcp::service::PrincipalMcpRuntime;
use anyhow::Result;
use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::{json, Value};
use std::sync::Arc;

pub struct McpTool {
    runtime: Arc<PrincipalMcpRuntime>,
}
impl McpTool {
    pub fn new(runtime: Arc<PrincipalMcpRuntime>) -> Self {
        Self { runtime }
    }
}
#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        "MCP"
    }
    fn description(&self) -> String {
        "Your MCP servers. Their tools appear as `mcp__<server>__<tool>`. Add or change a server \
         by writing `mcp/<id>/server.json` (format: Skill `peko`, page `changing-yourself`).\n\
         - status: each server's state, tool count and error, without connecting. Optional `server`.\n\
         - refresh: read the server files and tool lists again. Optional `server`.\n\
         - reconnect: replace the connection and clear its retry wait. Takes `server`.\n\
         - authenticate: a sign-in URL for your owner to open. Takes `server`.\n\
         - resources, resource_templates, prompts: list what a server offers. Take `server`.\n\
         - read_resource: takes `server`, `uri`.\n\
         - get_prompt: takes `server`, `name`, optional `arguments`."
            .into()
    }
    fn parameters(&self) -> Value {
        let actions = [
            "status",
            "refresh",
            "reconnect",
            "authenticate",
            "resources",
            "resource_templates",
            "read_resource",
            "prompts",
            "get_prompt",
        ];
        let variants:Vec<_> = actions.iter().map(|action| {
            let mut required=vec!["action"]; let mut allowed=vec!["action","server"];
            if !["status","refresh"].contains(action) {required.push("server");}
            if *action == "read_resource" {allowed.push("uri");required.push("uri");}
            if *action == "get_prompt" {allowed.extend(["name","arguments"]);required.push("name");}
            json!({"properties":{"action":{"const":action}},"required":required,"propertyNames":{"enum":allowed}})
        }).collect();
        json!({"type":"object","properties":{
            "action":{"type":"string","enum":actions},"server":{"type":"string","minLength":1,"description":"The server's id: its folder in `mcp/`."},
            "uri":{"type":"string","minLength":1,"description":"From resources, or a filled-in resource template."},"name":{"type":"string","minLength":1,"description":"From prompts."},
            "arguments":{"type":"object","additionalProperties":{"type":"string"},"description":"The prompt's arguments; every value is a string."}
        },"required":["action"],"additionalProperties":false,"oneOf":variants})
    }
    fn parallelizable(&self) -> bool {
        false
    }
    async fn execute(&self, _: Value) -> Result<Value> {
        anyhow::bail!("MCP requires peko invocation context")
    }
    async fn execute_with_context(&self, params: Value, context: &ToolContext) -> Result<Value> {
        let action = params["action"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("MCP requires action"))?;
        self.runtime
            .operate(action, params["server"].as_str(), &params, context)
            .await
    }
}
