//! What a run left in its session's inbox.
//!
//! A run reads its inbox at the start of each iteration, so a message or
//! a completion that arrives during its last one is still queued when it
//! ends. A run that a person's message started is followed up by the IPC
//! handler (`ipc::handlers::principal`), a group's by its responder
//! (`daemon::channel_binding`). A run the daemon started itself (a cron
//! turn, a completion wake) has nobody else to do it.

use std::sync::Arc;

use tracing::warn;

use crate::agents::subagent_executor::{AgenticEventSink, PeerTurnSurface};
use crate::async_exec::executor::wake::WAKE_TURN_MARKER;
use crate::principal::child_turns::{PeerChildTurns, PeerTurnSurfaceImpl};

/// Bound on chained wake turns. Each turn drains the inbox at its first
/// iteration, so a chain longer than this means the turns themselves keep
/// producing completions: stop and let the next push's wake notice start
/// again instead of spinning.
const MAX_WAKE_CHAIN: u8 = 4;

/// Answer what people wrote in `session` while a run was going there and
/// the run did not take in: a turn for each message, in order, its reply
/// posted in the conversation. Then run on completions still queued
/// ([`wake_turns`]). The caller holds the session's run permit.
///
/// Not for a group's session: a message there has an author, which the
/// inbox does not keep, and the responder answers it.
pub(crate) async fn answer(
    turns: &PeerChildTurns,
    inboxes: &peko_session::InboxRegistry,
    port: &Arc<dyn peko_channel::ChannelPort>,
    principal: &peko_subject::PrincipalId,
    session: &str,
) {
    let Some(inbox) = inboxes.peek_inbox(session).await else {
        return;
    };
    loop {
        let written = inbox.drain_steering().await;
        if written.is_empty() {
            break;
        }
        for message in written {
            let origin = peko_tools_core::Origin::Ingress { channel: None };
            if let Err(e) =
                turn_and_post(turns, port, principal, session, &message.content, origin).await
            {
                // The turn is recorded as the conversation's failure, or
                // parked with the message saved, like any other.
                warn!(
                    session,
                    "turn for a message queued during a run failed: {e:#}"
                );
            }
        }
    }
    wake_turns(turns, inboxes, session, port, principal, session).await;
}

/// Drive wake turns in `session` while its inbox (`inbox_key`) holds
/// anything, posting each reply in its conversation, if it has one. Each
/// turn's first iteration takes in what is queued. The caller holds the
/// session's run permit.
pub(crate) async fn wake_turns(
    turns: &PeerChildTurns,
    inboxes: &peko_session::InboxRegistry,
    inbox_key: &str,
    port: &Arc<dyn peko_channel::ChannelPort>,
    principal: &peko_subject::PrincipalId,
    session: &str,
) {
    for _ in 0..MAX_WAKE_CHAIN {
        let pending = match inboxes.peek_inbox(inbox_key).await {
            Some(inbox) => !inbox.is_empty().await,
            None => false,
        };
        if !pending {
            return;
        }
        // e.g. the session was deleted underneath us, or the trunk refused
        // a resume: the items stay queued for the session's next run.
        if let Err(e) = turn_and_post(
            turns,
            port,
            principal,
            session,
            WAKE_TURN_MARKER,
            peko_tools_core::Origin::Wake,
        )
        .await
        {
            warn!(
                session,
                "wake turn failed ({e:#}); leaving the inbox queued"
            );
            return;
        }
    }
}

/// One turn in `session` under its natural stamp (ADR-078: the session
/// goes on with its own work), its reply posted in the conversation.
async fn turn_and_post(
    turns: &PeerChildTurns,
    port: &Arc<dyn peko_channel::ChannelPort>,
    principal: &peko_subject::PrincipalId,
    session: &str,
    message: &str,
    origin: peko_tools_core::Origin,
) -> anyhow::Result<()> {
    let acting_for = turns.root_stamp(None, session, origin).await;
    let channel = turns.session_channel(session).await;
    let sink: AgenticEventSink = Arc::new(|_| {});
    let outcome = turns
        .drive_conversation_turn(
            channel.as_ref().map(|id| (port, id)),
            session,
            message,
            Vec::new(),
            sink,
            None,
            None,
            acting_for,
        )
        .await?;
    // `PeerChildTurns`' own executor carries no peer surface, so the reply
    // is posted here.
    let surface = PeerTurnSurfaceImpl::new(
        Arc::clone(turns.session_manager()),
        Arc::clone(port),
        principal.clone(),
    );
    if let Some(channel) = surface.conversation_channel(session).await {
        surface.post_reply(&channel, &outcome.final_text).await;
    }
    Ok(())
}
