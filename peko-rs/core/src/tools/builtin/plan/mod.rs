//! Plan domain actions backed by the principal-owned PlanPort.

mod add_step;
mod close;
mod create;
mod get;
mod list;
mod mark_step;
mod record_evidence;

pub(crate) use add_step::PlanAddStepAction;
pub(crate) use close::PlanCloseAction;
pub(crate) use create::PlanCreateAction;
pub(crate) use get::PlanGetAction;
pub(crate) use list::PlanListAction;
pub(crate) use mark_step::PlanMarkStepAction;
pub(crate) use record_evidence::PlanRecordEvidenceAction;

use anyhow::Result as AnyhowResult;
use peko_plan::{NodeId, PlanError, PlanNodeStatus, PlanPort, PlanRecord};
use peko_subject::PrincipalId;
use peko_tools_core::ToolContext;
use std::sync::Arc;

#[cfg(test)]
use async_trait::async_trait;
#[cfg(test)]
use peko_plan::Result;

/// Shared handle threaded through every `Plan*Tool` constructor.
pub type SharedPlanPort = Arc<dyn PlanPort>;

/// Surface an `anyhow::Error` for tool callers that omit the
/// `principal_id` from [`ToolContext`] — same shape as
/// `tasks::missing_session_error`.
pub fn missing_principal_error() -> anyhow::Error {
    anyhow::anyhow!("peko_plan tool requires a peko context")
}

/// Pull `PrincipalId` out of a [`ToolContext`], returning
/// `missing_principal_error()` if absent.
///
/// `ToolContext::principal_id` is `Option<String>` (the wire form
/// shared with the F37 funnel). Wrap into the newtype
/// [`PrincipalId`] here so the [`peko_plan::PlanPort`] method
/// signatures match without forcing every tool to repeat the
/// constructor call.
pub fn require_principal_id(ctx: &ToolContext) -> AnyhowResult<PrincipalId> {
    ctx.principal_id
        .clone()
        .ok_or_else(missing_principal_error)
        .map(PrincipalId)
}

// One text per field that several actions take: the model sees one.
const PLAN_ID_TEXT: &str = "The plan's id";
const NODE_ID_TEXT: &str = "The step's id. For a new step: your own short id, unique in this plan (e.g. draft, send); left out, one is made";
const STATUS_TEXT: &str = "The step's state; a new step is pending";
const REASON_TEXT: &str = "Why the step is blocked or failed, or why the plan is closed";
const CHECK_AT_TEXT: &str = "When to come back to the step: a length from now (30m, 4h, 7d, 2w), a date, or an RFC 3339 time; '' clears it";

/// A plan as the tool shows it: its steps with their state and whatever
/// else is set, or, with `full`, everything recorded.
pub(crate) fn plan_view(plan: &PlanRecord, full: bool) -> AnyhowResult<serde_json::Value> {
    let nodes: Vec<serde_json::Value> = plan
        .nodes
        .iter()
        .map(|node| {
            let mut view = serde_json::json!({
                "nodeId": node.node_id,
                "step": node.step,
                "status": node.status.as_str(),
            });
            if !node.depends_on.is_empty() {
                view["dependsOn"] = serde_json::json!(node.depends_on);
            }
            if let Some(at) = node.check_at {
                view["checkAt"] = serde_json::json!(at);
            }
            if let PlanNodeStatus::Blocked { reason, .. } | PlanNodeStatus::Failed { reason, .. } =
                &node.status
            {
                if !reason.is_empty() {
                    view["reason"] = serde_json::json!(reason);
                }
            }
            if full {
                if let Some(evidence) = &node.evidence {
                    view["evidence"] = serde_json::to_value(evidence)?;
                }
                view["createdAt"] = serde_json::json!(node.created_at);
                view["updatedAt"] = serde_json::json!(node.updated_at);
            }
            Ok(view)
        })
        .collect::<AnyhowResult<_>>()?;
    let mut view = serde_json::json!({
        "planId": plan.plan_id,
        "title": plan.title,
        "nodes": nodes,
    });
    if let Some(closed) = &plan.closed {
        view["closed"] = serde_json::to_value(closed)?;
    }
    if full {
        view["createdAt"] = serde_json::json!(plan.created_at);
        view["updatedAt"] = serde_json::json!(plan.updated_at);
    }
    Ok(view)
}

/// `error` for the caller; a plan that is not there names the open ones.
pub(crate) async fn plan_error(
    port: &SharedPlanPort,
    plan_id: &str,
    principal_id: &PrincipalId,
    error: PlanError,
) -> anyhow::Error {
    if !matches!(
        error,
        PlanError::NotFound | PlanError::PrincipalMismatch { .. }
    ) {
        return anyhow::anyhow!("{error}");
    }
    let open: Vec<String> = port
        .list_for_principal(principal_id)
        .await
        .unwrap_or_default()
        .iter()
        .filter(|plan| plan.closed.is_none())
        .map(|plan| format!("{} ({})", plan.plan_id, plan.title))
        .collect();
    if open.is_empty() {
        anyhow::anyhow!("Plan not found: {plan_id}. You have no open plans")
    } else {
        anyhow::anyhow!(
            "Plan not found: {plan_id}. Your open plans: {}",
            open.join(", ")
        )
    }
}

/// Parse the structured `PlanNodeStatus` from the JSON a tool receives.
/// `blocked` and `failed` carry `reason` (empty when none is given) and
/// the time; the other variants take no extra payload.
pub fn parse_status_param(s: &str, reason: Option<&str>) -> AnyhowResult<PlanNodeStatus> {
    use chrono::Utc;
    match s {
        "pending" => Ok(PlanNodeStatus::Pending),
        "in_progress" => Ok(PlanNodeStatus::InProgress),
        "completed" => Ok(PlanNodeStatus::Completed {
            completed_at: Utc::now(),
        }),
        "blocked" => Ok(PlanNodeStatus::Blocked {
            reason: reason.unwrap_or_default().to_string(),
            since: Utc::now(),
        }),
        "failed" => Ok(PlanNodeStatus::Failed {
            reason: reason.unwrap_or_default().to_string(),
            last_attempt_at: Utc::now(),
        }),
        other => Err(anyhow::anyhow!("unknown plan node status: {other}")),
    }
}

/// The state that a step's `status` and `reason` ask for; `None` without
/// `status`.
fn status_of(step: &serde_json::Value) -> AnyhowResult<Option<PlanNodeStatus>> {
    let text = |field: &str| step.get(field).and_then(serde_json::Value::as_str);
    let reason = text("reason").filter(|reason| !reason.trim().is_empty());
    match text("status") {
        // Only these two keep it.
        Some(status) if reason.is_some() && !matches!(status, "blocked" | "failed") => {
            Err(anyhow::anyhow!(
                "`reason` goes with `blocked` or `failed`, not `{status}`: leave it out, and \
                 record what the step produced with `record_evidence`"
            ))
        }
        Some(status) => parse_status_param(status, reason).map(Some),
        None if reason.is_some() => Err(anyhow::anyhow!(
            "`reason` goes with `status`: give `blocked` or `failed` too"
        )),
        None => Ok(None),
    }
}

/// Parse a step's `dependsOn`. Every entry must be a valid node id: a
/// malformed one would otherwise drop the dependency silently and let
/// the step start early.
pub fn parse_depends_on(value: Option<&serde_json::Value>) -> AnyhowResult<Vec<NodeId>> {
    let entries = match value {
        None | Some(serde_json::Value::Null) => return Ok(Vec::new()),
        Some(v) => v
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("'dependsOn' must be an array of node ids"))?,
    };
    entries
        .iter()
        .map(|entry| {
            let raw = entry.as_str().ok_or_else(|| {
                anyhow::anyhow!("'dependsOn' entries must be node ids, got {entry}")
            })?;
            NodeId::parse(raw).map_err(|e| anyhow::anyhow!("dependsOn: {e}"))
        })
        .collect()
}

/// What a call says about a step's `checkAt` (ADR-084).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckAtParam {
    /// Absent or null: leave it as it is.
    Unchanged,
    /// An empty string: clear it.
    Clear,
    /// Come back to the step at this time.
    At(chrono::DateTime<chrono::Utc>),
}

impl CheckAtParam {
    /// The time to store on a new step.
    #[must_use]
    pub fn time(self) -> Option<chrono::DateTime<chrono::Utc>> {
        match self {
            Self::At(at) => Some(at),
            Self::Unchanged | Self::Clear => None,
        }
    }
}

/// Parse a step's `checkAt` (ADR-084): a time, a date, or a length from now
/// (`"90m"`, `"2d"`) so the model does no clock arithmetic. An empty string
/// clears it; an absent or null value leaves it alone.
pub fn parse_check_at(value: Option<&serde_json::Value>) -> AnyhowResult<CheckAtParam> {
    let raw = match value {
        None | Some(serde_json::Value::Null) => return Ok(CheckAtParam::Unchanged),
        Some(v) => v
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("'checkAt' must be a string"))?
            .trim(),
    };
    if raw.is_empty() {
        return Ok(CheckAtParam::Clear);
    }
    peko_cron::tools::parse_when(
        raw,
        chrono::Utc::now(),
        &chrono::Local,
        peko_cron::tools::When::Ahead,
    )
    .map(CheckAtParam::At)
    .map_err(|_| {
        anyhow::anyhow!(
            "checkAt: use a time ahead such as 30m, 4h, 7d or 2w, or an RFC 3339 time; \
             got {raw:?}"
        )
    })
}

/// Resolve a `NodeId` from a string the LLM supplied. User-supplied
/// ids must round-trip through [`NodeId::parse`]; fresh ids are
/// generated when the field is absent.
pub fn resolve_node_id(s: Option<&str>) -> AnyhowResult<NodeId> {
    match s {
        Some(raw) => NodeId::parse(raw).map_err(|e| anyhow::anyhow!("{e}")),
        None => Ok(NodeId::generate()),
    }
}

// ---------------------------------------------------------------------------
// Test fixture — the production `PlanStorage` in a private tempdir.
// ---------------------------------------------------------------------------

/// Production [`peko_plan::PlanStorage`] rooted in a tempdir that lives as
/// long as the port, so tool tests exercise the real persistence,
/// validation, and ownership rules instead of a hand-maintained mirror.
#[cfg(test)]
pub struct TestPlanPort {
    _dir: tempfile::TempDir,
    storage: peko_plan::PlanStorage,
}

#[cfg(test)]
use peko_plan::{NodeEvidence, PlanNode};

#[cfg(test)]
impl TestPlanPort {
    #[must_use]
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("plan tempdir");
        let storage = peko_plan::PlanStorage::new(dir.path().join("plans"));
        Self { _dir: dir, storage }
    }
}

#[cfg(test)]
impl Default for TestPlanPort {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[async_trait]
impl PlanPort for TestPlanPort {
    async fn get(&self, plan_id: &str) -> Result<Option<PlanRecord>> {
        PlanPort::get(&self.storage, plan_id).await
    }
    async fn get_for_principal(
        &self,
        plan_id: &str,
        principal_id: &PrincipalId,
    ) -> Result<PlanRecord> {
        PlanPort::get_for_principal(&self.storage, plan_id, principal_id).await
    }
    async fn list_for_principal(&self, principal_id: &PrincipalId) -> Result<Vec<PlanRecord>> {
        PlanPort::list_for_principal(&self.storage, principal_id).await
    }
    async fn load_resumable(&self, principal_id: &PrincipalId) -> Result<Vec<PlanRecord>> {
        PlanPort::load_resumable(&self.storage, principal_id).await
    }
    async fn create(
        &self,
        principal_id: PrincipalId,
        title: String,
        nodes: Vec<PlanNode>,
    ) -> Result<PlanRecord> {
        PlanPort::create(&self.storage, principal_id, title, nodes).await
    }
    async fn close(&self, plan_id: &str, principal_id: &PrincipalId, reason: String) -> Result<()> {
        PlanPort::close(&self.storage, plan_id, principal_id, reason).await
    }
    async fn mark_node_status(
        &self,
        plan_id: &str,
        principal_id: &PrincipalId,
        node_id: &NodeId,
        status: PlanNodeStatus,
    ) -> Result<PlanRecord> {
        PlanPort::mark_node_status(&self.storage, plan_id, principal_id, node_id, status).await
    }
    async fn set_node_check_at(
        &self,
        plan_id: &str,
        principal_id: &PrincipalId,
        node_id: &NodeId,
        check_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<PlanRecord> {
        PlanPort::set_node_check_at(&self.storage, plan_id, principal_id, node_id, check_at).await
    }
    async fn set_node_evidence(
        &self,
        plan_id: &str,
        principal_id: &PrincipalId,
        node_id: &NodeId,
        evidence: NodeEvidence,
    ) -> Result<PlanRecord> {
        PlanPort::set_node_evidence(&self.storage, plan_id, principal_id, node_id, evidence).await
    }
    async fn add_node(
        &self,
        plan_id: &str,
        principal_id: &PrincipalId,
        node: PlanNode,
    ) -> Result<PlanRecord> {
        PlanPort::add_node(&self.storage, plan_id, principal_id, node).await
    }
}

mod tool;
pub use tool::PlanTool;

#[cfg(test)]
mod check_at_tests {
    use super::*;

    #[test]
    fn a_check_in_is_a_time_or_a_length_that_fits_one() {
        let parse = |text: &str| parse_check_at(Some(&serde_json::json!(text)));
        for good in ["90m", "2w", "2030-01-31", "2030-01-31T09:00Z"] {
            assert!(matches!(parse(good), Ok(CheckAtParam::At(_))), "{good}");
        }
        for bad in [
            "5天",
            "99999999999999d",
            "200000000000d",
            "18446744073709551615",
            "60",
        ] {
            let error = match parse(bad) {
                Ok(_) => panic!("{bad} is no check-in"),
                Err(e) => e.to_string(),
            };
            assert!(error.contains("checkAt: use"), "{error}");
        }
    }
}
