//! Completion-driven wake — the daemon side of the async delivery gap
//! (ADR-063 (delivery gap), 2026-09-27).
//!
//! A terminal async task pushes its outcome into the parent session's
//! inbox. While a run is in flight that suffices (the loop drains at
//! the next iteration), but an IDLE session used to get nothing: the
//! completion waited for the next unrelated user message — "background"
//! was effectively "fire and forget".
//!
//! The executor (framework layer, no principal/session machinery) fires
//! the process-global wake hook after each delivered completion; this
//! module is the handler the daemon installs. It mirrors the steering
//! successor path (`ipc::handlers::principal::run_steering_successor`):
//!
//! 1. `try_acquire_run` on the target session — `None` means a run is
//!    in flight and will drain the inbox itself, so there is nothing
//!    to do. Holding the permit for the whole chain serializes us
//!    against ingress turns and other wake handlers for this session.
//! 2. Resolve the owning principal from the task's stamped
//!    `principal_id`; build the shared `PeerChildTurns` bundle (the
//!    same recipe cron's origin-session driver uses).
//! 3. What a person wrote and an `Agent` run in their conversation did
//!    not take in is answered first, each in a turn of its own
//!    (`daemon::session_leftovers::settle`).
//! 4. Drive a wake turn whose first iteration drains the inbox — the
//!    completion is injected by the loop's existing synthesis, the
//!    marker text only explains the turn in the transcript. Chain while
//!    items remain (a wake turn can itself complete more tasks),
//!    bounded so a self-perpetuating chain cannot spin forever
//!    (`daemon::session_leftovers::wake_turns`).
//! 5. If the session is peer-bound, post the reply to the peer's DM
//!    channel — the same projection the cron Send driver performs.

use std::sync::Arc;

use tracing::{debug, warn};

use crate::async_exec::executor::wake::{install_completion_wake_handler, CompletionWakeNotice};
use crate::principal::manager::PrincipalManager;

/// The daemon-side context the wake handler needs, as `Arc` clones of
/// the `AppState` components (the daemon's `AppState` is not itself
/// behind an `Arc`).
struct WakeContext {
    principal_manager: Arc<PrincipalManager>,
    inbox_registry: Arc<peko_session::InboxRegistry>,
    observability: Arc<peko_observability::Observability>,
    channel_port: Arc<dyn peko_channel::ChannelPort>,
}

/// Install the process-global completion wake handler. Called once from
/// `Daemon::run` after `AppState` exists. Re-installing replaces the
/// previous handler (in-process daemon restart, tests).
pub(crate) fn install_completion_wake(
    principal_manager: Arc<PrincipalManager>,
    inbox_registry: Arc<peko_session::InboxRegistry>,
    observability: Arc<peko_observability::Observability>,
    channel_port: Arc<dyn peko_channel::ChannelPort>,
) {
    let ctx = Arc::new(WakeContext {
        principal_manager,
        inbox_registry,
        observability,
        channel_port,
    });
    install_completion_wake_handler(Arc::new(move |notice| {
        // The hook must not block the executor's spawned task — the
        // handler does an LLM turn's worth of work.
        let ctx = Arc::clone(&ctx);
        tokio::spawn(async move {
            handle_completion_wake(ctx, notice).await;
        });
    }));
}

async fn handle_completion_wake(ctx: Arc<WakeContext>, notice: CompletionWakeNotice) {
    let session_key = notice.session_key.trim().to_string();
    if session_key.is_empty() || session_key == "unknown" {
        debug!(
            task = %notice.task_id,
            "completion wake: unattributed session key; leaving the event queued"
        );
        return;
    }

    // The registry key is principal-scoped for the trunk (its id is the
    // same for every principal); the turn below still runs on the plain
    // session id.
    let inbox_key = match &notice.principal_id {
        Some(principal) => peko_session::inbox_key(principal, &session_key),
        None => session_key.clone(),
    };

    // Gate on the run permit: a session with a run in flight drains
    // the inbox at its next iteration — no wake needed. The permit is
    // also the mutual-exclusion token against concurrent wake handlers
    // and post-run successor chains for this session.
    let Some(permit) = ctx.inbox_registry.try_acquire_run(&inbox_key).await else {
        debug!(
            session = %session_key,
            task = %notice.task_id,
            "completion wake: run in flight; loop drains the inbox"
        );
        return;
    };

    let Some(principal_id) = notice.principal_id.clone() else {
        debug!(
            session = %session_key,
            task = %notice.task_id,
            "completion wake: task has no principal stamp; leaving the event queued"
        );
        return;
    };
    let pm = &ctx.principal_manager;
    let Some(principal) = pm
        .get(peko_subject::PrincipalId(principal_id.clone()))
        .await
    else {
        warn!(
            session = %session_key,
            task = %notice.task_id,
            principal = %principal_id,
            "completion wake: principal not loaded; leaving the event queued"
        );
        return;
    };
    if written_by_a_person(&ctx, &principal, &session_key).await {
        match pm.peer_child_turns_for(&principal).await {
            Ok(turns) => {
                super::session_leftovers::settle(
                    &turns,
                    &ctx.inbox_registry,
                    &ctx.channel_port,
                    &principal.id,
                    &session_key,
                    permit,
                    false,
                    None,
                )
                .await;
            }
            Err(e) => warn!(
                session = %session_key,
                "completion wake: cannot build turn driver ({e}); leaving the message queued"
            ),
        }
        return;
    }
    let Some(resolver) = pm.llm_resolver() else {
        warn!(
            session = %session_key,
            "completion wake: no LLM resolver bound; leaving the event queued"
        );
        return;
    };
    let turns = match crate::principal::child_turns::PeerChildTurns::build(
        &principal,
        &resolver,
        Arc::clone(&ctx.observability),
        Some(pm.shared_inbox_registry()),
        pm.tooling(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => {
            warn!(
                session = %session_key,
                "completion wake: cannot build turn driver ({e:#}); leaving the event queued"
            );
            return;
        }
    };

    super::session_leftovers::wake_turns(
        &turns,
        &ctx.inbox_registry,
        &inbox_key,
        &ctx.channel_port,
        &principal.id,
        &session_key,
    )
    .await;
    drop(permit);
    // What someone wrote during the last of these turns, or one that failed.
    if written_by_a_person(&ctx, &principal, &session_key).await {
        if let Ok(turns) = pm.peer_child_turns_for(&principal).await {
            super::session_leftovers::settle_late(
                turns,
                Arc::clone(&ctx.inbox_registry),
                Arc::clone(&ctx.channel_port),
                principal.id.clone(),
                session_key,
            )
            .await;
        }
    }
}

/// Whether a message waits in `session` that someone wrote there. Not in a
/// group: the channel's responder answers those, with their authors.
async fn written_by_a_person(
    ctx: &WakeContext,
    principal: &Arc<crate::principal::Principal>,
    session: &str,
) -> bool {
    let Some(inbox) = ctx.inbox_registry.peek_inbox(session).await else {
        return false;
    };
    if inbox.peer_messages_waiting().await == 0 {
        return false;
    }
    let Ok(turns) = ctx.principal_manager.peer_child_turns_for(principal).await else {
        return false;
    };
    let channel = turns.session_channel(session).await;
    channel.is_some() && !turns.in_group(channel.as_ref().map(|c| c.0.as_str())).await
}
