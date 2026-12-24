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

/// The computer a `use` names; empty for `list`.
fn machine(params: &Value) -> anyhow::Result<&str> {
    let machine = params["machine"].as_str().unwrap_or_default();
    anyhow::ensure!(
        params["action"] != "use" || !machine.trim().is_empty(),
        "`use` needs `machine`: a name or `id` from `list`, or `here`"
    );
    Ok(machine)
}

#[async_trait]
impl Tool for MachinesTool {
    fn name(&self) -> &'static str {
        MACHINES_TOOL_NAME
    }

    fn description(&self) -> String {
        r#"Run your file tools, `Bash` and `Computer` on another of your owner's computers that lends them to you. You live on this one (`here`); your memory and workspace stay here.

- `list`: your owner's computers, each with `status` (`here`, `online`, `offline`, `lends nothing to you`, `not heard from`), the `tools` and folders (`roots`) it lends you, the tools whose calls wait for your owner's yes at that computer (`ask`, up to ten minutes), and whether this turn uses it (`current`).
- `use` with `machine`: until the turn ends or the next `use`, `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Bash` and `Computer` run there; every other tool still runs here. `use` with `here` comes back.

There, relative paths start in the first lent folder, only lent folders are reached, and `Bash` takes no `run_in_background` or `secrets`. A tool it does not lend fails; nothing falls back to this computer. Each result starts with `[on <name>]`. Your owner lends tools from that computer (`peko computer lend`, or Peko Chat's Settings)."#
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
                    "description": "use: a computer's name or `id` from `list`, or `here`."
                }
            },
            "required": ["action"]
        })
    }

    fn parallelizable(&self) -> bool {
        // A call after `use` in the same batch must see the new computer.
        false
    }

    async fn resolve_call(
        &self,
        params: &Value,
        _ctx: &ToolContext,
    ) -> anyhow::Result<Option<Value>> {
        machine(params).map(|_| None)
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
                let machine = machine(&params)?;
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
