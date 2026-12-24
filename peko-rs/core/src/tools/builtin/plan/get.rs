//! `Plan action get` — fetch a single plan by id (with principal-scope check).

use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

use crate::tools::builtin::plan::{
    plan_error, plan_view, require_principal_id, SharedPlanPort, PLAN_ID_TEXT,
};

/// Fetch a single plan by id, scoped to the calling principal.
pub struct PlanGetAction {
    plan_port: SharedPlanPort,
}

impl PlanGetAction {
    #[must_use]
    pub fn new(plan_port: SharedPlanPort) -> Self {
        Self { plan_port }
    }
}

#[async_trait]
impl Tool for PlanGetAction {
    fn name(&self) -> &'static str {
        "Plan"
    }

    fn description(&self) -> String {
        "One plan, open or closed, with each step's evidence and times.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "planId": {
                    "type": "string",
                    "description": PLAN_ID_TEXT
                }
            },
            "required": ["planId"]
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(crate::tools::builtin::plan::missing_principal_error())
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let principal_id = require_principal_id(ctx)?;
        let plan_id = params
            .get("planId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Plan action get requires 'planId'"))?
            .to_string();
        match self
            .plan_port
            .get_for_principal(&plan_id, &principal_id)
            .await
        {
            Ok(rec) => plan_view(&rec, true),
            Err(e) => Err(plan_error(&self.plan_port, &plan_id, &principal_id, e).await),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::builtin::plan::{PlanCreateAction, TestPlanPort};
    use peko_tools_core::ToolContext;
    use serde_json::json;

    fn ctx_with(id: peko_subject::PrincipalId) -> ToolContext {
        ToolContext::for_hook_run("run", "tc", "Plan").with_principal_id(id.0)
    }

    #[tokio::test]
    async fn get_returns_existing_plan() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let create = PlanCreateAction::new(port.clone());
        let created = create
            .execute_with_context(
                json!({ "title": "x", "nodes": [{ "step": "a" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let tool = PlanGetAction::new(port);
        let got = tool
            .execute_with_context(json!({ "planId": plan_id }), &ctx_with(p))
            .await
            .unwrap();
        assert_eq!(got["planId"], created["planId"]);
    }

    #[tokio::test]
    async fn get_errors_for_missing_plan() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let tool = PlanGetAction::new(port.clone());
        let miss = || async {
            tool.execute_with_context(
                json!({ "planId": "plan_doesnotexist" }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap_err()
            .to_string()
        };
        assert_eq!(
            miss().await,
            "Plan not found: plan_doesnotexist. You have no open plans"
        );
        let created = PlanCreateAction::new(port)
            .execute_with_context(
                json!({ "title": "ship", "nodes": [{ "step": "a" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let open = format!("{} (ship)", created["planId"].as_str().unwrap());
        assert!(miss().await.ends_with(&open), "{}", miss().await);
    }

    #[tokio::test]
    async fn get_hard_errors_on_principal_mismatch() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let owner = peko_subject::PrincipalId::generate();
        let other = peko_subject::PrincipalId::generate();
        let create = PlanCreateAction::new(port.clone());
        let created = create
            .execute_with_context(
                json!({ "title": "x", "nodes": [{ "step": "a" }] }),
                &ctx_with(owner.clone()),
            )
            .await
            .unwrap();
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let tool = PlanGetAction::new(port);
        let res = tool
            .execute_with_context(json!({ "planId": plan_id }), &ctx_with(other.clone()))
            .await
            .unwrap_err()
            .to_string();
        assert!(res.contains("Plan not found"), "{res}");
        assert!(!res.contains(&owner.0), "names no other peko: {res}");
    }
}
