//! `Plan action list` — list every plan owned by the current principal.

use async_trait::async_trait;
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

use crate::tools::builtin::plan::{plan_view, require_principal_id, SharedPlanPort};

/// List all plans owned by the calling principal.
pub struct PlanListAction {
    plan_port: SharedPlanPort,
}

impl PlanListAction {
    #[must_use]
    pub fn new(plan_port: SharedPlanPort) -> Self {
        Self { plan_port }
    }
}

#[async_trait]
impl Tool for PlanListAction {
    fn name(&self) -> &'static str {
        "Plan"
    }

    fn description(&self) -> String {
        "Your open plans, then closed ones as `{planId, title, closed}`, oldest first.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {}
        })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(crate::tools::builtin::plan::missing_principal_error())
    }

    async fn execute_with_context(
        &self,
        _params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let principal_id = require_principal_id(ctx)?;
        let records = self.plan_port.list_for_principal(&principal_id).await?;
        let mut plans = Vec::with_capacity(records.len());
        for plan in records.iter().filter(|p| p.closed.is_none()) {
            plans.push(plan_view(plan, false)?);
        }
        for plan in &records {
            if let Some(closed) = &plan.closed {
                plans.push(json!({
                    "planId": plan.plan_id,
                    "title": plan.title,
                    "closed": closed,
                }));
            }
        }
        Ok(json!({
            "count": plans.len(),
            "plans": plans,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::builtin::plan::{PlanCreateAction, TestPlanPort};
    use peko_plan::NodeId;
    use peko_plan::PlanNode;
    use peko_plan::PlanNodeStatus;
    use peko_plan::PlanPort;
    use peko_tools_core::ToolContext;
    use serde_json::json;

    fn ctx_with_principal(id: peko_subject::PrincipalId) -> ToolContext {
        ToolContext::for_hook_run("run", "tc", "Plan").with_principal_id(id.0)
    }

    #[tokio::test]
    async fn list_returns_only_current_principals_plans() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p1 = peko_subject::PrincipalId::generate();
        let p2 = peko_subject::PrincipalId::generate();
        // Pre-populate: 2 for p1, 1 for p2.
        let now = chrono::Utc::now();
        let mk = |step: &str| PlanNode {
            node_id: NodeId::generate(),
            step: step.to_string(),
            status: PlanNodeStatus::Pending,
            depends_on: vec![],
            evidence: None,
            blocked_reason: None,
            created_at: now,
            updated_at: now,
            check_at: None,
        };
        port.create(p1.clone(), "p1a".into(), vec![mk("a")])
            .await
            .unwrap();
        port.create(p1.clone(), "p1b".into(), vec![mk("b")])
            .await
            .unwrap();
        port.create(p2.clone(), "p2a".into(), vec![mk("c")])
            .await
            .unwrap();

        let tool = PlanListAction::new(port.clone());
        let r1 = tool
            .execute_with_context(json!({}), &ctx_with_principal(p1.clone()))
            .await
            .unwrap();
        assert_eq!(r1["count"], 2);
        let r2 = tool
            .execute_with_context(json!({}), &ctx_with_principal(p2.clone()))
            .await
            .unwrap();
        assert_eq!(r2["count"], 1);

        // Closed plans come last, without their steps.
        let first = r1["plans"][0]["planId"].as_str().unwrap();
        port.close(first, &p1, "shipped".into()).await.unwrap();
        let r1 = tool
            .execute_with_context(json!({}), &ctx_with_principal(p1.clone()))
            .await
            .unwrap();
        assert_eq!(r1["plans"][0]["title"], "p1b");
        assert_eq!(r1["plans"][0]["nodes"][0]["status"], "pending");
        let closed = &r1["plans"][1];
        assert_eq!(closed["title"], "p1a");
        assert_eq!(closed["closed"]["reason"], "shipped");
        assert!(closed.get("nodes").is_none(), "{closed}");
        for internal in ["principalId", "schemaVersion", "createdAt"] {
            assert!(r1["plans"][0].get(internal).is_none(), "{r1}");
        }
    }

    #[tokio::test]
    async fn list_requires_principal_context() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let tool = PlanListAction::new(port);
        let ctx = ToolContext::for_hook_run("run", "tc", "Plan");
        let r = tool.execute_with_context(json!({}), &ctx).await;
        assert!(r.is_err());
        // Reference the create tool to keep the import alive when only this test runs.
        let _ = PlanCreateAction::new(std::sync::Arc::new(TestPlanPort::new()));
    }
}
