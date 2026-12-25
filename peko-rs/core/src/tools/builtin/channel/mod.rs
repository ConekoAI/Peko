//! `peko_channel_read` / `peko_channel_send` — channel read + send tools.
//!
//! These are the agentic-loop entry points for PR-4a (read) and PR-5c
//! (send). The principal's agentic loop calls either on demand; the
//! audit ring buffer (PR-3c) observes every event regardless of
//! whether a tool fires. No daemon-side cross-principal reach — the
//! principal invokes the tool itself, so the boundary model stays
//! intact.
//!
//! ## Implementation
//!
//! Both are thin wrappers around the [`peko_channel::ChannelPort`]
//! trait (`peek` / `post` respectively). They pull `PrincipalId` out
//! of the [`ToolContext`] and use it as the `sender` argument, so the
//! principal boundary is enforced at the port call site (which has
//! its own `NotMember` check).
//!
//! ADR-066 P2: no capability gate — the membership check at the
//! port call site is the boundary; these tools do not gate further.

pub mod annotate;
pub mod ask;
pub mod attach;
pub mod block;
pub mod channel_read;
pub mod channel_send;
pub mod channel_tool;
pub mod contacts;
pub(crate) mod invite_links;
pub mod suggest;
pub use annotate::{AnnotateTool, ANNOTATE_TOOL_NAME};
pub use ask::{AskTool, ASK_TOOL_NAME};
pub use attach::{AttachTool, ATTACH_TOOL_NAME};
pub use block::{BlockTool, BLOCK_TOOL_NAME};
pub use channel_read::ChannelReadTool;
pub use channel_send::{
    ChannelSendArgs, ChannelSendResult, ChannelSendTool, CHANNEL_SEND_TOOL_NAME,
};
pub use channel_tool::{ChannelTool, CHANNEL_TOOL_NAME};
pub use suggest::{SuggestTool, SUGGEST_TOOL_NAME};

/// The log line of the message `reference` names: a post's line `id` as it
/// is, or its `msg_id`. ChannelRead shows both, so a model copies either;
/// the log pages, threads and watches by line. `field` names the argument
/// in the error, as in "ChannelRead: since".
pub(crate) async fn line_of(
    port: &dyn peko_channel::ChannelPort,
    channel: &peko_channel::ChannelId,
    field: &str,
    reference: &str,
) -> anyhow::Result<String> {
    let reference = reference.trim();
    if reference.parse::<u64>().is_ok() {
        return Ok(reference.to_string());
    }
    match port.find_post(channel, reference).await {
        Ok(Some((line, _))) => Ok(line),
        Ok(None) => anyhow::bail!(
            "{field} {reference} is not a message in {}; use a post's `id` or `msg_id` from \
             ChannelRead",
            channel.as_str()
        ),
        // The call itself reports an unknown channel.
        Err(peko_channel::ChannelError::NotFound(_)) => Ok(reference.to_string()),
        Err(e) => anyhow::bail!("{field}: {e}"),
    }
}

/// The `msg_id` of the message `reference` names, by its `msg_id` or its
/// line `id`; the error is [`line_of`]'s.
pub(crate) async fn msg_id_of(
    port: &dyn peko_channel::ChannelPort,
    channel: &peko_channel::ChannelId,
    field: &str,
    reference: &str,
) -> anyhow::Result<String> {
    let reference = reference.trim();
    let Ok(line) = reference.parse::<u64>() else {
        return Ok(reference.to_string());
    };
    let page = port
        .peek_tail(channel, 1, Some(&line.saturating_add(1).to_string()))
        .await
        .map_err(|e| anyhow::anyhow!("{field}: {e}"))?;
    match page.events.into_iter().find(|(id, _)| id == reference) {
        Some((
            _,
            peko_channel::ChannelEvent::Posted {
                msg_id: Some(msg_id),
                ..
            },
        )) => Ok(msg_id),
        _ => anyhow::bail!(
            "{field} {reference} is not a message in {}; use a post's `id` or `msg_id` from \
             ChannelRead",
            channel.as_str()
        ),
    }
}

/// Whom the calling run's posts are marked as written for (ADR-134 D9):
/// `owner` only when it acts for the owner, no visitor started it, and it is
/// not the nightly memory pass.
pub(crate) fn acted_for(ctx: &peko_tools_core::ToolContext) -> Option<String> {
    let owner = crate::security::memory_gate::writes_for_owner(ctx.acting_for.as_ref()?);
    Some(if owner { "owner" } else { "visitor" }.to_string())
}

/// Build the principal-scoped `ChannelSend` tool for `caller_did`, using
/// the shared channel port and resolving the current cross-runtime context
/// per invocation. Caller identity and reply locks survive tunnel changes.
///
/// Returns `None` when the runtime has no channel port installed — the
/// tool is useless without one.
#[must_use]
pub fn build_channel_send_tool(
    tooling: &crate::tools::runtime::ToolingRuntime,
    caller_did: &str,
) -> Option<std::sync::Arc<dyn peko_tools_core::Tool>> {
    let port = tooling.services().channel_port()?;
    let tool = ChannelSendTool::new_local_only(port, caller_did.to_string())
        .with_services(std::sync::Arc::downgrade(tooling.services()));
    Some(std::sync::Arc::new(tool))
}
