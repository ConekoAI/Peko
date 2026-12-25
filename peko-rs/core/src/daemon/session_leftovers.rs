//! What a run left in its session's inbox.
//!
//! A run reads its inbox at the start of each iteration, so a message or
//! a completion that arrives during its last one is still queued when it
//! ends. Whoever held the session's run permit for the run looks once
//! more before letting go:
//!
//! - the IPC handler does it itself, for the client that is waiting, and
//!   leaves only what comes after that to [`settle_late`]
//!   (`ipc::handlers::principal`);
//! - a group's responder too: its turns take no permit
//!   (`daemon::channel_binding`);
//! - every other run in a conversation (a post from another computer, a
//!   cron turn, a continuation) goes through [`settle`];
//! - an `Agent` run into a conversation wakes the session
//!   (`daemon::completion_wake`), which comes here.
//!
//! A message can also miss that last look: its sender found the run going
//! and put it in the inbox just after. So the sender looks again too
//! ([`settle_late`]).

use std::sync::Arc;

use tracing::warn;

use crate::agents::subagent_executor::{AgenticEventSink, PeerTurnSurface};
use crate::async_exec::executor::wake::WAKE_TURN_MARKER;
use crate::principal::child_turns::{PeerChildTurns, PeerTurnSurfaceImpl};
use crate::principal::manager::RunRegistrar;
use peko_session::{AsyncInboxLike, RunPermitGuard, SteeringMessage};

/// The note a stop leaves in the session's inbox for the next run.
pub(crate) const STOP_NOTE: &str = "The user stopped your previous turn. When you next respond, \
     briefly acknowledge what was interrupted and any partial state worth keeping.";

/// Bound on chained wake turns. Each turn drains the inbox at its first
/// iteration, so a chain longer than this means the turns themselves keep
/// producing completions: stop and let the next push's wake notice start
/// again instead of spinning.
const MAX_WAKE_CHAIN: u8 = 4;

/// How often a session whose run is just ending is looked at again.
const RUN_ENDING_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Let go of `session` after a run there: answer what the run did not
/// take in ([`answer`]), then release `permit`. `stopped` says a person
/// stopped the run. A parked session (ADR-089 D2) keeps its inbox: the
/// run takes it in when it continues.
///
/// Not for a group's session: a message there has an author, which the
/// inbox does not keep, and the responder answers it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn settle(
    turns: &PeerChildTurns,
    inboxes: &peko_session::InboxRegistry,
    port: &Arc<dyn peko_channel::ChannelPort>,
    principal: &peko_subject::PrincipalId,
    session: &str,
    permit: RunPermitGuard,
    mut stopped: bool,
    stoppable: Option<&RunRegistrar>,
) {
    let mut held = Some(permit);
    while let Some(permit) = held.take() {
        // The run that ended may not be off the books yet.
        while turns.executor().has_active_run_for_child(session).await {
            tokio::time::sleep(RUN_ENDING_POLL).await;
        }
        if turns.is_parked(session) {
            return;
        }
        answer(turns, inboxes, port, principal, session, stopped, stoppable).await;
        stopped = false;
        drop(permit);
        held = reclaim(inboxes, session).await;
    }
}

/// [`settle`], in the background when there is something to answer: the
/// caller has its own answer to give. When there is not, the session is
/// free as this returns.
pub(crate) async fn settle_in_background(
    turns: Arc<PeerChildTurns>,
    inboxes: Arc<peko_session::InboxRegistry>,
    port: Arc<dyn peko_channel::ChannelPort>,
    principal: peko_subject::PrincipalId,
    session: String,
    permit: RunPermitGuard,
) {
    let waiting = match inboxes.peek_inbox(&session).await {
        Some(inbox) => !inbox.is_empty().await,
        None => false,
    };
    if !waiting {
        drop(permit);
        settle_late(turns, inboxes, port, principal, session).await;
        return;
    }
    tokio::spawn(async move {
        settle(
            &turns, &inboxes, &port, &principal, &session, permit, false, None,
        )
        .await;
    });
}

/// [`settle`], in the background, for a session its run has already let go
/// of: only when someone wrote there since and no other run has it.
pub(crate) async fn settle_late(
    turns: Arc<PeerChildTurns>,
    inboxes: Arc<peko_session::InboxRegistry>,
    port: Arc<dyn peko_channel::ChannelPort>,
    principal: peko_subject::PrincipalId,
    session: String,
) {
    let Some(permit) = reclaim(&inboxes, &session).await else {
        return;
    };
    tokio::spawn(async move {
        settle(
            &turns, &inboxes, &port, &principal, &session, permit, false, None,
        )
        .await;
    });
}

/// The permit again, when someone wrote between the last look at the
/// inbox and letting go. Not for a completion still queued: its turn
/// failed, and the session's next run takes it in.
async fn reclaim(inboxes: &peko_session::InboxRegistry, session: &str) -> Option<RunPermitGuard> {
    let inbox = inboxes.peek_inbox(session).await?;
    if inbox.peer_messages_waiting().await == 0 {
        return None;
    }
    inboxes.try_acquire_run(session).await
}

/// Answer what people wrote in `session` while a run was going there and
/// the run did not take in: a turn for each message, in order, its reply
/// posted in the conversation. Then run on completions still queued
/// ([`wake_turns`]), unless the person just stopped the peko. The caller
/// holds the session's run permit.
async fn answer(
    turns: &PeerChildTurns,
    inboxes: &peko_session::InboxRegistry,
    port: &Arc<dyn peko_channel::ChannelPort>,
    principal: &peko_subject::PrincipalId,
    session: &str,
    mut stopped: bool,
    stoppable: Option<&RunRegistrar>,
) {
    let Some(inbox) = inboxes.peek_inbox(session).await else {
        return;
    };
    loop {
        let written = take_written(inbox.as_ref(), stopped).await;
        if written.messages.is_empty() {
            if stopped || written.after_stop {
                return;
            }
            break;
        }
        for message in written.messages {
            let origin = peko_tools_core::Origin::Ingress { channel: None };
            let turn = turn_and_post(
                turns,
                port,
                principal,
                session,
                &message.content,
                origin,
                stoppable,
            );
            stopped = match turn.await {
                Ok(ended) => ended == Ended::Stopped,
                Err(e) => {
                    // The turn is recorded as the conversation's failure,
                    // or parked with the message saved, like any other.
                    warn!(
                        session,
                        "turn for a message queued during a run failed: {e:#}"
                    );
                    false
                }
            };
        }
    }
    wake_turns(turns, inboxes, session, port, principal, session).await;
}

/// What [`take_written`] took.
pub(crate) struct Written {
    pub messages: Vec<SteeringMessage>,
    /// A stop's note is among what stays: nothing but what was written
    /// after it is to be acted on.
    pub after_stop: bool,
}

/// Take what people wrote out of `inbox`; everything else stays for the
/// next run to read.
///
/// A stopped run does not end the instant Stop is pressed: a running tool
/// returns first. What was written before the stop was stopped with it and
/// stays too, as context that asks for no answer of its own. `stopped`
/// says the run was stopped, in case its note is not there yet.
pub(crate) async fn take_written(inbox: &dyn AsyncInboxLike, stopped: bool) -> Written {
    let mut queued: Vec<SteeringMessage> = inbox
        .drain_steering()
        .await
        .into_iter()
        .map(|env| SteeringMessage {
            id: env.id,
            content: env.content,
            queued_at: env.queued_at,
            from_peer: env.from_peer,
        })
        .collect();
    let note = queued
        .iter()
        .rposition(|m| !m.from_peer && m.content == STOP_NOTE);
    let after_stop = match note {
        Some(at) => at + 1,
        None if stopped => queued.len(),
        None => 0,
    };
    let (messages, notes): (Vec<_>, Vec<_>) = queued
        .split_off(after_stop)
        .into_iter()
        .partition(|m| m.from_peer);
    for mut kept in queued.into_iter().chain(notes) {
        kept.from_peer = false;
        inbox.push(kept.into()).await;
    }
    Written {
        messages,
        after_stop: note.is_some(),
    }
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
        let Some(inbox) = inboxes.peek_inbox(inbox_key).await else {
            return;
        };
        if inbox.is_empty().await {
            return;
        }
        // What the nightly pass's agents found in other people's
        // conversations is taken in under the pass's limits.
        let origin = if inbox.memory_run_waiting().await {
            crate::security::memory_gate::limited_run_origin(session)
        } else {
            peko_tools_core::Origin::Wake
        };
        // e.g. the session was deleted underneath us, or the trunk refused
        // a resume: the items stay queued for the session's next run.
        if let Err(e) = turn_and_post(
            turns,
            port,
            principal,
            session,
            WAKE_TURN_MARKER,
            origin,
            None,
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

/// How a turn that did not fail ended.
#[derive(PartialEq, Eq)]
enum Ended {
    Answered,
    /// The person stopped it.
    Stopped,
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
    stoppable: Option<&RunRegistrar>,
) -> anyhow::Result<Ended> {
    let acting_for = turns.root_stamp(None, session, origin).await;
    let channel = turns.session_channel(session).await;
    let sink: AgenticEventSink = Arc::new(|_| {});
    let (cancel, _registration) = stoppable.map(|register| register(session)).unzip();
    let outcome = match turns
        .drive_conversation_turn(
            channel.as_ref().map(|id| (port, id)),
            session,
            message,
            Vec::new(),
            sink,
            cancel.clone(),
            None,
            acting_for,
        )
        .await
    {
        Ok(outcome) => outcome,
        Err(_) if cancel.is_some_and(|c| c.is_cancelled()) => return Ok(Ended::Stopped),
        Err(e) => return Err(e),
    };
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
    Ok(Ended::Answered)
}

#[cfg(test)]
mod tests {
    use crate::daemon::cron_engine::tests::{done, Talking};
    use peko_session::SteeringMessage;
    use std::sync::Arc;

    /// Send `text` while a run goes in the conversation: it is queued for
    /// that run, never refused.
    async fn write_meanwhile(t: &Talking, text: &str) {
        let taken = done(t.write(text)).await;
        assert!(
            taken
                .as_ref()
                .is_ok_and(|r| r == crate::principal::manager::QUEUED_NOTICE),
            "{taken:?}"
        );
    }

    async fn conversation(t: &Talking) -> (String, peko_channel::ChannelId) {
        let ingress = t
            .manager
            .ensure_peer_child_ingress(&t.principal, &t.owner)
            .await
            .unwrap();
        (ingress.child_id, ingress.dm_channel.unwrap())
    }

    /// A post that came over the tunnel, already in the conversation.
    fn post(
        t: &Talking,
        channel: &peko_channel::ChannelId,
        text: &'static str,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        let (manager, id) = (Arc::clone(&t.manager), t.principal.id.clone());
        let (owner, channel) = (t.owner.clone(), channel.clone());
        tokio::spawn(async move {
            // `cancel` stops the first turn only: each turn registers its own.
            let stoppable = cancel.map(|cancel| {
                let first = std::sync::Mutex::new(Some(cancel));
                move |_: &str| {
                    let cancel = first.lock().unwrap().take().unwrap_or_default();
                    (cancel, Box::new(()) as Box<dyn Send + Sync>)
                }
            });
            manager
                .receive_channel_dm_post(
                    &id,
                    &owner,
                    &channel,
                    text,
                    &[],
                    None,
                    None,
                    stoppable
                        .as_ref()
                        .map(|s| s as &crate::principal::manager::RunRegistrar),
                )
                .await
                .map_err(|e| format!("{e:#}"))
        })
    }

    /// A message sent while a turn writes its last answer is not taken in
    /// by it: it is answered right after, in the same conversation.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_as_a_streamed_turn_ends_is_answered() {
        let t = Talking::new().await;
        t.adapter.queue_text("It is cold out.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        let first = t.write("Is it cold out?");
        t.until_asked(1).await;
        write_meanwhile(&t, "Any rain?").await;
        release.notify_one();

        assert_eq!(done(first).await.unwrap(), "It is cold out.");
        t.until_posted(4).await;
        assert_eq!(
            t.posts().await,
            [
                "Is it cold out?",
                "Any rain?",
                "It is cold out.",
                "No, no rain."
            ]
        );
        assert!(t.asked(1).contains("Any rain?"));
    }

    /// The same for a message that came over the tunnel.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_as_a_remote_posts_turn_ends_is_answered() {
        let t = Talking::new().await;
        let (_, channel) = conversation(&t).await;
        t.adapter.queue_text("It is cold out.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        let first = post(&t, &channel, "Is it cold out?", None);
        t.until_asked(1).await;
        done(post(&t, &channel, "Any rain?", None)).await.unwrap();
        release.notify_one();

        done(first).await.unwrap();
        t.until_posted(2).await;
        assert_eq!(t.posts().await, ["It is cold out.", "No, no rain."]);
        assert!(t.asked(1).contains("Any rain?"));
    }

    /// A turn that fails leaves the message sent meanwhile to be answered
    /// all the same.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_sent_as_a_turn_fails_is_answered() {
        let t = Talking::new().await;
        let (_, channel) = conversation(&t).await;
        t.adapter.queue_error("HTTP error 401: invalid api key");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        let first = post(&t, &channel, "Is it cold out?", None);
        t.until_asked(1).await;
        done(post(&t, &channel, "Any rain?", None)).await.unwrap();
        release.notify_one();

        let failed = done(first).await;
        assert!(failed.is_err(), "{failed:?}");
        t.until_posted(1).await;
        assert_eq!(t.posts().await, ["No, no rain."]);
    }

    /// The person stops a turn and writes on before it has ended: what
    /// they wrote after the stop is answered. What they wrote before it
    /// was stopped too, and waits, as the stop's note does, for the next
    /// turn.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_written_after_a_stop_is_answered() {
        let t = Talking::new().await;
        let (session, channel) = conversation(&t).await;
        t.adapter.queue_text("It is cold out.");
        let _never = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        let cancel = tokio_util::sync::CancellationToken::new();
        let first = post(&t, &channel, "Is it cold out?", Some(cancel.clone()));
        t.until_asked(1).await;
        let inbox = t
            .manager
            .shared_inbox_registry()
            .get_or_create(&session)
            .await;
        inbox
            .push(SteeringMessage::new(super::STOP_NOTE).into())
            .await;
        inbox
            .push(SteeringMessage::from_peer("Any rain?").into())
            .await;
        cancel.cancel();

        done(first).await.unwrap();
        t.until_posted(1).await;
        assert_eq!(t.posts().await, ["No, no rain."]);
        assert!(t.asked(1).contains("Any rain?"));
    }

    /// A stop can come when the answer is complete and the turn only waits
    /// for a summary. The answer stands, as the session already has it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_stop_after_the_answer_does_not_take_it_back() {
        let t = Talking::new().await;
        let (session, _) = conversation(&t).await;
        t.adapter.queue_text("It is cold out.");
        let cancel = tokio_util::sync::CancellationToken::new();
        let stop = cancel.clone();
        let turns = t.manager.peer_child_turns_for(&t.principal).await.unwrap();
        let origin = peko_tools_core::Origin::Ingress { channel: None };
        let answered = turns
            .drive_turn_streaming(
                &session,
                "Is it cold out?",
                // The loop tells what it used once the answer is saved.
                Arc::new(move |event| {
                    if matches!(event, peko_engine::AgenticEvent::Usage { .. }) {
                        stop.cancel();
                    }
                }),
                Some(cancel.clone()),
                None,
                turns.root_stamp(None, &session, origin).await,
            )
            .await
            .unwrap();
        assert!(cancel.is_cancelled());
        assert_eq!(answered.final_text, "It is cold out.");
    }

    /// The peko's `Agent` tool runs a turn in a person's conversation (the
    /// trunk tells its owner something). A message the person sends
    /// meanwhile is queued for that turn, and answered after it when the
    /// turn did not take it in.
    #[tokio::test(flavor = "multi_thread")]
    // Both the process's wake hook and `PEKO_HOME` (`Talking`) are set here.
    #[serial_test::serial]
    #[serial_test::serial(wake_hook)]
    async fn a_message_sent_during_an_agent_run_in_the_conversation_is_answered() {
        use peko_tools_core::Tool as _;
        let t = Talking::new().await;
        conversation(&t).await;
        let roles = t.principal.workspace_path.join("roles");
        std::fs::create_dir_all(&roles).unwrap();
        std::fs::write(
            roles.join("primary.md"),
            "---\ndescription: \"Ada\"\n---\n\nYou are ada.\n",
        )
        .unwrap();
        let observability = Arc::new(peko_observability::Observability::new("test"));
        crate::daemon::completion_wake::install_completion_wake(
            Arc::clone(&t.manager),
            t.manager.shared_inbox_registry(),
            Arc::clone(&observability),
            t.manager.channel_port().unwrap(),
        );
        let agent = crate::tools::builtin::messaging::caller_aware::CallerAwareAgentTool::new(
            Arc::downgrade(&t.manager),
            observability,
        );

        t.adapter.queue_text("Organized.");
        let trunk = peko_tools_core::ActingFor::runtime();
        t.manager
            .receive_trunk(t.principal.id.clone(), "upkeep".into(), None, trunk.clone())
            .await
            .unwrap();
        t.adapter.queue_text("The report is ready.");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("Yes, I sent it to Bob.");
        let ctx = peko_tools_core::ToolContext::for_hook_run("run", "call", "Agent")
            .with_principal_name("ada")
            .with_session_id(crate::principal::routers::root::trunk_session_id())
            .with_acting_for(trunk);
        let run = tokio::spawn(async move {
            agent
                .execute_with_context(
                    serde_json::json!({
                        "action": "resume",
                        "path": "/user-test-owner",
                        "prompt": "Tell them the report is ready.",
                        "role": "primary",
                        "wait": true,
                    }),
                    &ctx,
                )
                .await
                .map_err(|e| format!("{e:#}"))
        });
        tokio::select! {
            () = t.until_asked(2) => {}
            () = async { while !run.is_finished() { tokio::time::sleep(std::time::Duration::from_millis(10)).await } } =>
                panic!("the run did not start: {:?}", run.await),
        }
        assert!(t.asked(1).contains("Tell them the report is ready."));

        write_meanwhile(&t, "Did Bob get it?").await;
        release.notify_one();
        done(run).await.unwrap();
        t.until_posted(3).await;
        crate::async_exec::executor::wake::uninstall_completion_wake_handler();
        assert_eq!(
            t.posts().await,
            [
                "Did Bob get it?",
                "The report is ready.",
                "Yes, I sent it to Bob."
            ]
        );
        assert!(t.asked(2).contains("Did Bob get it?"));
    }

    /// An inbox a person's message is slow to reach.
    #[derive(Default)]
    struct SlowInbox {
        inbox: crate::async_exec::inbox::SessionInbox,
        on_its_way: Arc<tokio::sync::Notify>,
        arrive: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl peko_session::AsyncInboxLike for SlowInbox {
        async fn drain_all(&self) -> Vec<peko_session::AsyncInboxItem> {
            peko_session::AsyncInboxLike::drain_all(&self.inbox).await
        }
        async fn drain_steering(&self) -> Vec<peko_session::SteeringEnvelope> {
            peko_session::AsyncInboxLike::drain_steering(&self.inbox).await
        }
        async fn push(&self, item: peko_session::AsyncInboxItem) {
            if matches!(&item, peko_session::AsyncInboxItem::Steering(m) if m.from_peer) {
                self.on_its_way.notify_one();
                self.arrive.notified().await;
            }
            peko_session::AsyncInboxLike::push(&self.inbox, item).await;
        }
        async fn len(&self) -> usize {
            peko_session::AsyncInboxLike::len(&self.inbox).await
        }
        async fn memory_run_waiting(&self) -> bool {
            peko_session::AsyncInboxLike::memory_run_waiting(&self.inbox).await
        }
        async fn peer_messages_waiting(&self) -> usize {
            peko_session::AsyncInboxLike::peer_messages_waiting(&self.inbox).await
        }
    }

    /// A message finds a run going, and the run ends before the message is
    /// in the inbox: nobody else will look, so its sender does.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_that_misses_the_end_of_a_run_is_answered() {
        for over_the_tunnel in [false, true] {
            let (on_its_way, arrive) = (
                Arc::new(tokio::sync::Notify::new()),
                Arc::new(tokio::sync::Notify::new()),
            );
            let slow = (Arc::clone(&on_its_way), Arc::clone(&arrive));
            let t = Talking::with_inboxes(Arc::new(peko_session::InboxRegistry::new(Arc::new(
                move || {
                    Arc::new(SlowInbox {
                        on_its_way: Arc::clone(&slow.0),
                        arrive: Arc::clone(&slow.1),
                        ..Default::default()
                    })
                },
            ))))
            .await;
            let (session, channel) = conversation(&t).await;
            t.adapter.queue_text("No, no rain.");
            let run = t
                .manager
                .shared_inbox_registry()
                .try_acquire_run(&session)
                .await
                .unwrap();
            let sent = if over_the_tunnel {
                post(&t, &channel, "Any rain?", None)
            } else {
                let sent = t.write("Any rain?");
                tokio::spawn(async move { sent.await.unwrap().map(|_| ()) })
            };
            tokio::time::timeout(std::time::Duration::from_secs(20), on_its_way.notified())
                .await
                .expect("the message was not queued");
            drop(run);
            arrive.notify_one();
            done(sent).await.unwrap();
            t.until_asked(1).await;
            t.until_posted(if over_the_tunnel { 1 } else { 2 }).await;
            assert_eq!(t.posts().await.last().unwrap(), "No, no rain.");
        }
    }

    /// A peko goes on with a finished background task, someone writes, and
    /// that turn fails: the message is answered all the same.
    #[tokio::test(flavor = "multi_thread")]
    // Both the process's wake hook and `PEKO_HOME` (`Talking`) are set here.
    #[serial_test::serial]
    #[serial_test::serial(wake_hook)]
    async fn a_message_sent_during_a_wake_turn_that_fails_is_answered() {
        use crate::async_exec::executor::wake;
        let t = Talking::new().await;
        let (session, _) = conversation(&t).await;
        let inboxes = t.manager.shared_inbox_registry();
        crate::daemon::completion_wake::install_completion_wake(
            Arc::clone(&t.manager),
            Arc::clone(&inboxes),
            Arc::new(peko_observability::Observability::new("test")),
            t.manager.channel_port().unwrap(),
        );
        t.adapter.queue_error("HTTP error 401: invalid api key");
        let release = t.adapter.hold_last();
        t.adapter.queue_text("No, no rain.");
        inboxes
            .get_or_create(&session)
            .await
            .push(SteeringMessage::new("The backup is done.").into())
            .await;
        wake::notify_completion_wake(wake::CompletionWakeNotice {
            task_id: "backup".into(),
            session_key: session,
            tool_name: "Bash".into(),
            principal_id: Some(t.principal.id.0.clone()),
            via_steering: true,
        });
        t.until_asked(1).await;
        write_meanwhile(&t, "Any rain?").await;
        release.notify_one();
        t.until_posted(2).await;
        wake::uninstall_completion_wake_handler();
        assert_eq!(t.posts().await, ["Any rain?", "No, no rain."]);
    }
}
