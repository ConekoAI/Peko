//! `Plan action mark_step` — flip a node to a new status.

use async_trait::async_trait;
use peko_plan::NodeId;
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

use crate::tools::builtin::plan::{
    parse_check_at, plan_error, plan_view, require_principal_id, status_of, CheckAtParam,
    SharedPlanPort, CHECK_AT_TEXT, NODE_ID_TEXT, PLAN_ID_TEXT, REASON_TEXT, STATUS_TEXT,
};

/// Update a node's status (`pending` / `in_progress` / `completed` /
/// `blocked` / `failed`), its check-in, or both.
pub struct PlanMarkStepAction {
    plan_port: SharedPlanPort,
}

impl PlanMarkStepAction {
    #[must_use]
    pub fn new(plan_port: SharedPlanPort) -> Self {
        Self { plan_port }
    }
}

#[async_trait]
impl Tool for PlanMarkStepAction {
    fn name(&self) -> &'static str {
        "Plan"
    }

    fn description(&self) -> String {
        "Set a step's `status`, its `checkAt`, or both. Completing a step clears its check-in."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "planId":  { "type": "string", "description": PLAN_ID_TEXT },
                "nodeId":  { "type": "string", "description": NODE_ID_TEXT },
                "status":  {
                    "type": "string",
                    "enum": ["pending","in_progress","completed","blocked","failed"],
                    "description": STATUS_TEXT
                },
                "reason":  { "type": "string", "description": REASON_TEXT },
                "checkAt": { "type": "string", "description": CHECK_AT_TEXT }
            },
            "required": ["planId","nodeId"]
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
            .ok_or_else(|| anyhow::anyhow!("Plan action mark_step requires 'planId'"))?
            .to_string();
        let node_id_str = params
            .get("nodeId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Plan action mark_step requires 'nodeId'"))?
            .to_string();
        let status = status_of(&params)?;
        let node_id = NodeId::parse(&node_id_str).map_err(|e| anyhow::anyhow!("{e}"))?;
        // A completed step keeps no check-in (the port clears it).
        let completed = matches!(status, Some(peko_plan::PlanNodeStatus::Completed { .. }));
        let check_at = match parse_check_at(params.get("checkAt"))? {
            CheckAtParam::Unchanged => None,
            CheckAtParam::Clear => Some(None),
            CheckAtParam::At(at) => Some(Some(at)),
        }
        .filter(|_| !completed);
        let port = &self.plan_port;
        let mark = |status| port.mark_node_status(&plan_id, &principal_id, &node_id, status);
        let set = |at| port.set_node_check_at(&plan_id, &principal_id, &node_id, at);
        let changed = match (status, check_at) {
            (None, None) => {
                anyhow::bail!("mark_step: nothing to change; give `status`, `checkAt` or both")
            }
            (Some(status), None) => mark(status).await,
            (None, Some(at)) => set(at).await,
            (Some(status), Some(at)) => match mark(status).await {
                Ok(_) => set(at).await,
                refused => refused,
            },
        };
        match changed {
            Ok(record) => plan_view(&record, false),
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
    async fn mark_step_happy_path_flips_pending_to_in_progress() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let create = PlanCreateAction::new(port.clone());
        let created = create
            .execute_with_context(
                json!({ "title": "t", "nodes": [{ "step": "a" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let node_id = created["nodes"][0]["nodeId"].as_str().unwrap().to_string();
        let tool = PlanMarkStepAction::new(port);
        let updated = tool
            .execute_with_context(
                json!({ "planId": plan_id, "nodeId": node_id, "status": "in_progress" }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        assert_eq!(updated["nodes"][0]["status"], "in_progress");
    }

    /// ADR-084: `checkAt` is set at create (relative), rescheduled and
    /// cleared by mark_step, and dropped when the step completes; a
    /// malformed value is an error.
    #[tokio::test]
    async fn check_at_is_set_rescheduled_and_cleared() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let created = PlanCreateAction::new(port.clone())
            .execute_with_context(
                json!({ "title": "t", "nodes": [{ "step": "follow up", "checkAt": "2d" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let check_at = |v: &serde_json::Value| {
            v["nodes"][0]["checkAt"]
                .as_str()
                .map(|s| chrono::DateTime::parse_from_rfc3339(s).unwrap())
        };
        let first = check_at(&created).expect("checkAt set");
        let hours = (first.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_hours();
        assert!((47..=48).contains(&hours), "{hours}");
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let node_id = created["nodes"][0]["nodeId"].as_str().unwrap().to_string();
        let tool = PlanMarkStepAction::new(port);
        let mark = |extra: serde_json::Value| {
            let mut params = json!({ "planId": plan_id, "nodeId": node_id });
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            params
        };

        let moved = tool
            .execute_with_context(
                mark(json!({ "status": "blocked", "reason": "waiting", "checkAt": "2030-01-01T09:00:00Z" })),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        assert_eq!(
            check_at(&moved).unwrap().to_rfc3339(),
            "2030-01-01T09:00:00+00:00"
        );
        let cleared = tool
            .execute_with_context(
                mark(json!({ "status": "blocked", "checkAt": "" })),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        assert!(check_at(&cleared).is_none(), "{cleared}");
        assert_eq!(cleared["nodes"][0]["reason"], "waiting", "{cleared}");

        // A check-in alone leaves the state as it is.
        let snoozed = tool
            .execute_with_context(mark(json!({ "checkAt": "2w" })), &ctx_with(p.clone()))
            .await
            .unwrap();
        assert!(check_at(&snoozed).is_some(), "{snoozed}");
        assert_eq!(snoozed["nodes"][0]["status"], "blocked", "{snoozed}");
        for (params, expected) in [
            (json!({}), "nothing to change"),
            (
                json!({ "reason": "still waiting" }),
                "`reason` goes with `status`",
            ),
            (
                json!({ "checkAt": "2d", "reason": "still waiting" }),
                "`reason` goes with `status`",
            ),
            (
                json!({ "status": "completed", "reason": "sent by mail" }),
                "`record_evidence`",
            ),
        ] {
            let error = tool
                .execute_with_context(mark(params), &ctx_with(p.clone()))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }

        tool.execute_with_context(
            mark(json!({ "status": "pending", "checkAt": "1h" })),
            &ctx_with(p.clone()),
        )
        .await
        .unwrap();
        let done = tool
            .execute_with_context(
                mark(json!({ "status": "completed", "checkAt": "1h" })),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        assert!(check_at(&done).is_none(), "completing clears it: {done}");
        let error = tool
            .execute_with_context(mark(json!({ "checkAt": "1h" })), &ctx_with(p.clone()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("is completed"), "{error}");

        let error = tool
            .execute_with_context(
                mark(json!({ "status": "pending", "checkAt": "soonish" })),
                &ctx_with(p),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("RFC 3339"), "{error}");
    }

    #[tokio::test]
    async fn mark_step_errors_on_unknown_node() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let create = PlanCreateAction::new(port.clone());
        let created = create
            .execute_with_context(
                json!({ "title": "t", "nodes": [{ "step": "a" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let tool = PlanMarkStepAction::new(port);
        let res = tool
            .execute_with_context(
                json!({
                    "planId": plan_id,
                    "nodeId": "node_00000000",
                    "status": "in_progress"
                }),
                &ctx_with(p),
            )
            .await
            .unwrap_err();
        let node = created["nodes"][0]["nodeId"].as_str().unwrap();
        assert!(
            res.to_string().contains("not found in plan")
                && res.to_string().contains(&format!("{node} (pending)")),
            "{res}"
        );
    }

    #[tokio::test]
    async fn mark_step_shows_the_reason() {
        let port = std::sync::Arc::new(TestPlanPort::new());
        let p = peko_subject::PrincipalId::generate();
        let create = PlanCreateAction::new(port.clone());
        let created = create
            .execute_with_context(
                json!({ "title": "t", "nodes": [{ "step": "a" }] }),
                &ctx_with(p.clone()),
            )
            .await
            .unwrap();
        let plan_id = created["planId"].as_str().unwrap().to_string();
        let node_id = created["nodes"][0]["nodeId"].as_str().unwrap().to_string();
        let tool = PlanMarkStepAction::new(port);
        let updated = tool
            .execute_with_context(
                json!({
                    "planId": plan_id,
                    "nodeId": node_id,
                    "status": "blocked",
                    "reason": "waiting on review"
                }),
                &ctx_with(p),
            )
            .await
            .unwrap();
        assert_eq!(updated["nodes"][0]["reason"], "waiting on review");
    }
}
