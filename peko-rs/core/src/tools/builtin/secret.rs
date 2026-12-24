//! `Secret` — ask the owner for a secret (ADR-116).
//!
//! The owner answers on a card in the Peko app or with `peko secret
//! set`; the value goes to the vault, never into the conversation, the
//! model's context, or the ledger. The session that asked is told when
//! it is saved or declined. Owner runs only (the trust floor).

use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

use crate::principal::secret_requests::{
    self, Target, MAX_WAITING, MAX_WHY_CHARS, MIN_REDACTED_LEN, SECRET_REQUEST_TTL_HOURS,
    SECRET_TOOL_NAME,
};

/// Ask the owner for a secret; list the ones the peko has.
pub struct SecretTool;

impl SecretTool {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Default for SecretTool {
    fn default() -> Self {
        Self::new()
    }
}

/// What a `request` asks for; `None` for `list`.
fn target(params: &serde_json::Value) -> anyhow::Result<Option<Target>> {
    let text = |key: &str| params.get(key).and_then(serde_json::Value::as_str);
    match text("action").unwrap_or_default() {
        "request" => {
            let name =
                text("name").ok_or_else(|| anyhow::anyhow!("Secret request needs `name`"))?;
            Target::parse(name, text("server")).map(Some)
        }
        "list" => Ok(None),
        other => anyhow::bail!("Secret: unknown action `{other}` (request or list)"),
    }
}

#[async_trait]
impl Tool for SecretTool {
    fn name(&self) -> &'static str {
        SECRET_TOOL_NAME
    }

    fn description(&self) -> String {
        format!(
            r#"Ask your owner for a secret (a token, password, or API key) without it ever passing through the conversation. Never ask for one in a message, and never accept one pasted there: ask with this tool instead.

- `request` with `name` and `why`: your owner gets a card to enter it, and a note in your conversation with them. Nothing waits: when they save or decline it, you are told in this session.
  - Without `server`, `name` is an environment variable name (e.g. `GITHUB_TOKEN`). Once saved, pass `secrets: ["GITHUB_TOKEN"]` to the `Bash` calls that need it: it is set as that variable for them only, and its value is replaced in output when it is {MIN_REDACTED_LEN} characters or longer. Or pass it as `secret` when typing with `Browser` or `Computer`. Never print it, write it to a file, or put it in a message.
  - With `server`, `name` is a credential slot of that MCP server in your workspace (`{{"credential": "<slot>"}}` in its manifest); the server reads it when it next starts.
- `list`: the secrets you have and the requests still waiting. Never their values.

`why` is shown to the owner (at most {MAX_WHY_CHARS} characters). Asking again for a secret already waiting returns that request. At most {MAX_WAITING} wait at once; a request lapses after {SECRET_REQUEST_TTL_HOURS} hours.

## Result
`request`: `{{id, secret, status: "waiting"}}`. `list`: `{{secrets: [name], waiting: [{{id, secret, why, expires_at}}]}}`."#
        )
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["request", "list"]
                },
                "name": {
                    "type": "string",
                    "description": "request: the variable or, with `server`, the credential slot"
                },
                "why": {
                    "type": "string",
                    "description": "request: what you need it for; your owner reads it"
                },
                "server": {
                    "type": "string",
                    "description": "request: the MCP server whose slot `name` is"
                }
            },
            "required": ["action"]
        })
    }

    fn parallelizable(&self) -> bool {
        // Files requests and reads the vault: calls apply in order.
        false
    }

    async fn resolve_call(
        &self,
        params: &serde_json::Value,
        _ctx: &ToolContext,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        target(params).map(|_| None)
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Secret requires a ToolContext (use execute_with_context)"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::ensure!(
            ctx.acting_for().is_owner(),
            "Secret is only for work done for the owner"
        );
        let principal_id = ctx
            .principal_id
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Secret requires a peko"))?;
        let text = |key: &str| params.get(key).and_then(serde_json::Value::as_str);
        // What was asked for is checked before anything is looked up.
        let target = target(&params)?;
        let desk = secret_requests::secret_desk()
            .ok_or_else(|| anyhow::anyhow!("secrets are not available in this runtime"))?;
        let principal = desk
            .principal(principal_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("peko not loaded"))?;

        match target {
            Some(target) => {
                let record = secret_requests::request(
                    &principal,
                    target,
                    text("why").unwrap_or_default(),
                    ctx.session_id.clone(),
                )
                .await?;
                Ok(json!({
                    "success": true,
                    "id": record.id,
                    "secret": record.target.label(),
                    "status": "waiting",
                    "expires_at": record.expires_at.to_rfc3339(),
                }))
            }
            None => Ok(json!({
                "success": true,
                "secrets": desk.secret_names(principal_id),
                "waiting": secret_requests::waiting(&principal)
                    .iter()
                    .map(|r| json!({
                        "id": r.id,
                        "secret": r.target.label(),
                        "why": r.why,
                        "expires_at": r.expires_at.to_rfc3339(),
                    }))
                    .collect::<Vec<_>>(),
            })),
        }
    }
}
