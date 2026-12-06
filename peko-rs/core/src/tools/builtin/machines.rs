//! `Machines` — list the owner's computers and use one (ADR-145 D5).
//!
//! `list` shows this computer (`here`) and the account's others, with
//! what each lends this peko; `use` attaches the turn to one, so its
//! `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Bash` and `Computer` calls
//! run there until the turn ends or the next `use`. Owner runs only
//! (`security::floor::OWNER_ONLY_TOOLS`).

use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::{json, Value};

/// Wire name.
pub const MACHINES_TOOL_NAME: &str = "Machines";

/// Lists and uses the owner's computers.
#[derive(Default)]
pub struct MachinesTool;

impl MachinesTool {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for MachinesTool {
    fn name(&self) -> &'static str {
        MACHINES_TOOL_NAME
    }

    fn description(&self) -> String {
        r#"Use your owner's other computers. You live on this one (`here`); another computer your owner lends you tools on can run your file tools, `Bash` and `Computer` for you, while your memory and workspace stay here.

- `list`: this computer and your owner's others: each one's name, system, status (`here`, `online`, `offline`, `lends nothing to you`, `not heard from`), the folders and tools it lends you, and which one this turn uses now.
- `use` with `machine`: this turn's `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Bash` and `Computer` calls run on that computer until the turn ends or you `use` another. Every other tool still runs here. `use` with `here` comes back. Switch as often as the work needs: to read your own notes while working on another computer, `use here`, read them, then `use` it again.

On another computer, paths are its own: relative ones start in the first folder it lends you, and only the folders it lends are reached. A tool it does not lend fails there; nothing falls back to this computer. Each result from another computer starts with `[on <name>]`.

Your owner lends tools on a computer from that computer (`peko computer lend`, or Peko Desktop's Settings).

## Result
`list`: `{machines: [{machine, id, system, status, tools, roots, ask, current}]}`. `use`: the machine now in use, or why not (`unknown`, `not_lent`, `offline`)."#
            .to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "use"],
                    "description": "`list` the computers; `use` one for the rest of this turn."
                },
                "machine": {
                    "type": "string",
                    "description": "use: a computer's name from `list`, or `here`."
                }
            },
            "required": ["action"]
        })
    }

    fn parallelizable(&self) -> bool {
        // A call after `use` in the same batch must see the new computer.
        false
    }

    async fn execute(&self, _params: Value) -> anyhow::Result<Value> {
        Err(anyhow::anyhow!(
            "Machines requires a ToolContext (use execute_with_context)"
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        anyhow::ensure!(
            ctx.acting_for().is_owner(),
            "Machines is only for work done for the owner"
        );
        let lending = crate::lending::service().ok_or_else(|| {
            anyhow::anyhow!("other computers cannot be used from here (no engine is running)")
        })?;
        let principal = ctx
            .principal_id
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Machines requires a peko"))?;
        let peko = lending.peko_key(principal).await.ok_or_else(|| {
            anyhow::anyhow!("this peko has no key, so it cannot use other computers")
        })?;
        let run = ctx.run_id.as_str();
        match params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "list" => Ok(json!({ "machines": lending.list(&peko, run).await })),
            "use" => {
                let machine = params
                    .get("machine")
                    .and_then(Value::as_str)
                    .filter(|m| !m.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!("`use` needs `machine`: a name from `list`, or `here`")
                    })?;
                let session = ctx.session_id.as_deref().unwrap_or_default();
                match lending.use_machine(&peko, run, session, machine).await {
                    Ok(row) => Ok(json!({ "using": row })),
                    Err(refusal) => {
                        Err(anyhow::anyhow!("[{}] {}", refusal.reason, refusal.message))
                    }
                }
            }
            other => Err(anyhow::anyhow!(
                "unknown action {other:?}; use `list` or `use`"
            )),
        }
    }
}
