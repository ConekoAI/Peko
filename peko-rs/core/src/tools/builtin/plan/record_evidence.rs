//! `Plan action record_evidence` — record per-node evidence (output, artifacts, decided_by).

use async_trait::async_trait;
use peko_plan::{NodeEvidence, NodeId};
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

use crate::tools::builtin::plan::{
    plan_error, plan_view, require_principal_id, SharedPlanPort, NODE_ID_TEXT, PLAN_ID_TEXT,
};

/// Record per-node evidence: a free-form output string, an array of
/// artifact paths, and an optional `decided_by` attribution.
pub struct PlanRecordEvidenceAction {
    plan_port: SharedPlanPort,
}

impl PlanRecordEvidenceAction {
    #[must_use]
    pub fn new(plan_port: SharedPlanPort) -> Self {
        Self { plan_port }
    }
}

#[async_trait]
impl Tool for PlanRecordEvidenceAction {
    fn name(&self) -> &'static str {
        "Plan"
    }

    fn description(&self) -> String {
        "Record what a step produced; `get` shows it.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "planId":     { "type": "string", "description": PLAN_ID_TEXT },
                "nodeId":     { "type": "string", "description": NODE_ID_TEXT },
                "output":     { "type": "string", "description": "A short summary of the outcome" },
                "artifacts":  {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "File paths or other references"
                },
                "decidedBy":  {
                    "type": "string",
                    "description": "Who decided or produced it"
                }
            },
            "required": ["planId","nodeId","output"]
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
            .ok_or_else(|| anyhow::anyhow!("Plan action record_evidence requires 'planId'"))?
            .to_string();
        let node_id_str = params
            .get("nodeId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Plan action record_evidence requires 'nodeId'"))?
            .to_string();
        let output = params
            .get("output")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Plan action record_evidence requires 'output'"))?
            .to_string();
        let artifacts = params
            .get("artifacts")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let decided_by = params
            .get("decidedBy")
            .and_then(|v| v.as_str())
            .map(String::from);
        let node_id = NodeId::parse(&node_id_str).map_err(|e| anyhow::anyhow!("{e}"))?;
        let evidence = NodeEvidence {
            output,
            artifacts,
            decided_by,
        };
        match self
            .plan_port
            .set_node_evidence(&plan_id, &principal_id, &node_id, evidence)
            .await
        {
            Ok(rec) => plan_view(&rec, false),
            Err(e) => Err(plan_error(&self.plan_port, &plan_id, &principal_id, e).await),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::builtin::plan::{PlanCreateAction, PlanGetAction, TestPlanPort};
    use peko_tools_core::ToolContext;
    use serde_json::json;

    fn ctx_with(id: peko_subject::PrincipalId) -> ToolContext {
        ToolContext::for_hook_run("run", "tc", "Plan").with_principal_id(id.0)
    }

    #[tokio::test]
    async fn record_evidence_happy_path() {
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
        let tool = PlanRecordEvidenceAction::new(port.clone());
        tool.execute_with_context(
            json!({
                "planId": plan_id,
                "nodeId": node_id,
                "output": "compiled cleanly",
                "artifacts": ["/tmp/build.log"],
                "decidedBy": "root-agent"
            }),
            &ctx_with(p.clone()),
        )
        .await
        .unwrap();
        let updated = PlanGetAction::new(port)
            .execute_with_context(json!({ "planId": plan_id }), &ctx_with(p))
            .await
            .unwrap();
        let evidence = &updated["nodes"][0]["evidence"];
        assert_eq!(evidence["output"], "compiled cleanly");
        assert_eq!(evidence["artifacts"][0], "/tmp/build.log");
        assert_eq!(evidence["decidedBy"], "root-agent");
    }

    #[tokio::test]
    async fn record_evidence_errors_on_unknown_node() {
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
        let tool = PlanRecordEvidenceAction::new(port);
        let res = tool
            .execute_with_context(
                json!({
                    "planId": plan_id,
                    "nodeId": "node_zzzzzzzz",
                    "output": "x"
                }),
                &ctx_with(p),
            )
            .await
            .unwrap_err();
        assert!(res.to_string().contains("not found in plan"), "{res}");
    }
}
