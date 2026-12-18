//! The watchers that start the turns of pekos sitting in (ADR-155 D4).
//!
//! One watcher per conversation a peko sits in on. It reads the
//! conversation's log from the sit-in cursor (`sit_in.json`), and when
//! messages that start a turn have arrived it drives **one** turn of the
//! peko with all of them: so what arrives while a turn runs is given to
//! the next turn together. The cursor moves once the turn ended, and is
//! kept on disk, so a restart starts no turn for history and none twice
//! for what a finished turn had.
//!
//! The turn runs through the same driver conversation turns use
//! ([`PeerChildTurns::drive_turn_streaming`]), in the peko's session in
//! the conversation's compartment, with the stamp
//! [`crate::principal::sit_in::stamp_for`] gives. Its final text is
//! dropped here: nothing is posted, and the turn is not asked again.
//! Failures are log-only.
//!
//! Nothing here is told to another computer: the peko is not a member,
//! and the watcher writes only `sit_in.json` and the peko's own session.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use peko_channel::{ChannelEvent, ChannelId, ChannelPort, Checkpoint, SitIn};
use peko_subject::PrincipalId;
use tracing::{debug, warn};

use crate::daemon::channel_binding::{register_run, StreamingRuns};
use crate::principal::manager::PrincipalManager;
use crate::principal::sit_in;

/// How often a watcher looks again without being woken by a post.
const RECHECK: Duration = Duration::from_secs(30);

/// How long a watcher waits before it tries again a turn that failed
/// (the engine could not start it; the messages are kept).
const RETRY: Duration = Duration::from_mins(1);

/// Starts and stops the watchers.
pub(crate) struct SitInSupervisor {
    port: Arc<dyn ChannelPort>,
    principal_manager: Arc<PrincipalManager>,
    /// The daemon's streaming-run registry, so a sit-in turn is stoppable
    /// like any turn. `None` outside the daemon.
    streaming_runs: Option<StreamingRuns>,
    running: std::sync::Mutex<HashMap<ChannelId, tokio::task::AbortHandle>>,
}

impl SitInSupervisor {
    pub(crate) fn new(
        port: Arc<dyn ChannelPort>,
        principal_manager: Arc<PrincipalManager>,
        streaming_runs: Option<StreamingRuns>,
    ) -> Self {
        Self {
            port,
            principal_manager,
            streaming_runs,
            running: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Who sits in on `channel` changed, or (`None`) the engine started:
    /// stop the watcher of a conversation no peko sits in on any more,
    /// and start one where one does. Never blocks the caller.
    pub(crate) fn changed(self: &Arc<Self>, channel: Option<ChannelId>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            match channel {
                Some(channel) => this.settle(channel).await,
                None => {
                    for (channel, _) in this.port.sit_ins().await.unwrap_or_default() {
                        this.settle(channel).await;
                    }
                }
            }
        });
    }

    /// Make `channel`'s watcher match its state. A watcher that is in the
    /// middle of a turn is left to finish it: it reads the state again
    /// before every turn and ends by itself when it no longer applies.
    pub(crate) async fn settle(self: &Arc<Self>, channel: ChannelId) {
        let state = self.port.sit_in(&channel).await.ok().flatten();
        let mut running = self.running.lock().expect("sit-in watchers poisoned");
        running.retain(|_, handle| !handle.is_finished());
        match (state, running.contains_key(&channel)) {
            (Some(_), false) => {
                let this = Arc::clone(self);
                let watched = channel.clone();
                let handle = tokio::spawn(async move { this.watch(watched).await });
                running.insert(channel, handle.abort_handle());
            }
            // Its loop ends at its next look.
            (_, true) | (None, false) => {}
        }
    }

    /// Test seam: whether a watcher runs for `channel`.
    #[cfg(test)]
    pub(crate) fn watching(&self, channel: &ChannelId) -> bool {
        self.running
            .lock()
            .expect("sit-in watchers poisoned")
            .get(channel)
            .is_some_and(|handle| !handle.is_finished())
    }

    /// One conversation's loop: until no peko sits in on it.
    async fn watch(self: Arc<Self>, channel: ChannelId) {
        // Subscribe before the first look, so a post landing in between
        // still wakes the loop.
        let mut wake = self.port.subscribe_events(&channel).await;
        let mut wake_open = true;
        loop {
            let pause = match self.tick(&channel).await {
                Ok(true) => RECHECK,
                Ok(false) => return,
                Err(e) => {
                    warn!(%channel, "sitting in: a turn could not run (kept for the next try): {e:#}");
                    RETRY
                }
            };
            if !wake_open {
                tokio::time::sleep(pause).await;
                continue;
            }
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                event = wake.recv() => {
                    if matches!(event, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        wake_open = false;
                    }
                }
            }
        }
    }

    /// One look at `channel`: `Ok(false)` when no peko sits in on it any
    /// more. When messages that start a turn arrived, one turn runs with
    /// all of them, and the cursor moves past everything looked at.
    pub(crate) async fn tick(&self, channel: &ChannelId) -> anyhow::Result<bool> {
        let Some(state) = self.port.sit_in(channel).await? else {
            return Ok(false);
        };
        self.keep_session_known(&state, channel);
        // ADR-151 D7: a signed-out folder's pekos wait for its person.
        if crate::principal::paused::is() {
            return Ok(true);
        }
        let events = self
            .port
            .peek_with_ids(channel, &Checkpoint(state.cursor.to_string()))
            .await?;
        if events.is_empty() {
            return Ok(true);
        }
        let seen = state.cursor + events.len() as u64;
        let mut messages: Vec<ChannelEvent> = Vec::new();
        for (_, event) in events {
            if sit_in::starts_a_turn(self.port.as_ref(), &state, &event).await {
                messages.push(event);
            }
        }
        let mut session = state.session.clone();
        if !messages.is_empty() {
            session = Some(self.drive(channel, &state, &messages).await?);
        }
        self.port
            .advance_sit_in(channel, &state.principal, seen, session.as_deref())
            .await?;
        // Another peko may have taken its place meanwhile: the loop goes
        // on for as long as anyone sits in here.
        Ok(self.port.sit_in(channel).await?.is_some())
    }

    /// A session recorded before this engine started is a sit-in session
    /// again from its watcher's first look.
    fn keep_session_known(&self, state: &SitIn, channel: &ChannelId) {
        if let Some(session) = &state.session {
            sit_in::register(&state.principal, session, channel.as_str());
        }
    }

    /// Run one sit-in turn with `messages`; the session it ran in.
    async fn drive(
        &self,
        channel: &ChannelId,
        state: &SitIn,
        messages: &[ChannelEvent],
    ) -> anyhow::Result<String> {
        let principal = self
            .principal_manager
            .get(PrincipalId(state.principal.clone()))
            .await
            .ok_or_else(|| anyhow::anyhow!("peko {} is not loaded", state.principal))?;
        let turns = self
            .principal_manager
            .peer_child_turns_for(&principal)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        // The peko's session in this conversation's compartment.
        let session = crate::principal::peer_children::ensure_channel_child(
            turns.agent_name(),
            channel.as_str(),
            &sit_in::session_slug(channel),
            channel.as_str(),
            turns.session_manager(),
        )
        .await?;
        sit_in::register(&state.principal, &session, channel.as_str());
        // Recorded before the turn, so its calls are a sit-in turn's even
        // if the engine stops before the turn ends.
        self.port
            .advance_sit_in(channel, &state.principal, state.cursor, Some(&session))
            .await?;

        // The turn acts for the author of the newest message it was
        // started with.
        let author = messages
            .iter()
            .rev()
            .find_map(|event| match event {
                ChannelEvent::Posted { author, .. } => Some(author.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let stamp = sit_in::stamp_for(self.port.as_ref(), channel, &author).await;
        let text = sit_in::turn_text(self.port.as_ref(), channel, state, messages).await;
        let name = principal.config.read().await.name.clone();
        let (cancel, _registration) = match self.streaming_runs.as_ref() {
            Some(runs) => register_run(runs, &session, &name),
            None => (tokio_util::sync::CancellationToken::new(), None),
        };
        debug!(%channel, session = %session, messages = messages.len(), "sitting in: a turn starts");
        // Its final text is posted nowhere, and it is not asked again
        // (ADR-128 D5's check is for a person left without a reply).
        turns
            .drive_turn_streaming(
                &session,
                &text,
                Arc::new(|_event| {}),
                Some(cancel.clone()),
                None,
                stamp,
            )
            .await
            .map(|_outcome| ())
            .or_else(|e| {
                // A turn its owner stopped is done: its messages are not
                // given again.
                if cancel.is_cancelled() {
                    Ok(())
                } else {
                    Err(e)
                }
            })?;
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::config::{
        PrincipalConfig, PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
        PrincipalRoutingConfig,
    };
    use peko_channel::{ChannelConfig, ChannelStore, PostMsg};
    use peko_subject::ActorRef;
    use serde_json::json;

    fn config(name: &str) -> PrincipalConfig {
        PrincipalConfig {
            actor_key: None,
            name: name.to_string(),
            id: None,
            did: None,
            owner: ActorRef::User("local".into()),
            identity: PrincipalIdentityConfig::default(),
            intent: PrincipalIntentConfig::default(),
            governance: PrincipalGovernanceConfig::default(),
            routing: PrincipalRoutingConfig::default(),
            exposure: peko_auth::Exposure::Private,
            status: None,
            boot_state: None,
            permissions: vec![],
            preferred_model_id: Some("mock".to_string()),
            quota: None,
            bootstrap: None,
        }
    }

    async fn post(
        store: &ChannelStore,
        channel: &ChannelId,
        author: &ActorRef,
        text: &str,
    ) -> String {
        match store
            .post_with_event(channel, author, PostMsg::root(text))
            .await
            .unwrap()
            .1
        {
            ChannelEvent::Posted { msg_id, .. } => msg_id.unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn posts(events: &[ChannelEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                ChannelEvent::Posted { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// ADR-155 D4, end to end with a scripted model: the other person's
    /// message starts one turn of the peko sitting in, stamped as a
    /// visitor's; its annotation lands; nothing is posted to the
    /// conversation; the floor refuses the shell; no "is answering" entry
    /// is kept (so no activity frame can leave); and `off` stops it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_message_starts_one_sit_in_turn_that_annotates_and_posts_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().join("runtime"),
            shared_dir: None,
        }));
        // The cross-runtime port, as the daemon has it: it keeps the
        // "is answering" board the activity frames are sent from.
        let tunnel_port = Arc::new(crate::tunnel::TunnelChannelPort::new(Arc::clone(&store)));
        let answering = tunnel_port.answering().expect("the answering board");
        let port: Arc<dyn ChannelPort> = tunnel_port;
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
        );
        crate::tools::installation::install_runtime(
            tooling.catalog(),
            &resolver,
            Arc::clone(&port),
        )
        .await
        .unwrap();
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                resolver,
                Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm.clone())
            .with_tooling(Arc::clone(&tooling))
            .with_channel_port(Arc::clone(&port)),
        );
        let peko = manager.create(config("ada")).await.unwrap();

        // The owner's DM with another person; the peko is not in it.
        let me = ActorRef::User("local".into());
        let jun: ActorRef = "user:hub:jun".parse().unwrap();
        // As the engine registers its person at start.
        port.register_actor(
            &me,
            None,
            None,
            None,
            Some("Mia"),
            peko_channel::Registration::LocalOnly,
        )
        .await
        .unwrap();
        let dm = peko_channel::dm_channel_id("user:hub:me", "user:hub:jun");
        store
            .ensure_human_dm(&me, &jun, &dm, "dm-jun", "me")
            .await
            .unwrap();
        post(&store, &dm, &jun, "written before anyone sat in").await;
        // The peko's own conversation with its owner exists, as it does
        // once the owner has written to it.
        let owner_dm = manager
            .peer_child_turns_for(&peko)
            .await
            .unwrap()
            .ensure_child_ingress(&me)
            .await
            .unwrap()
            .dm_channel
            .expect("the peko's conversation with its owner");

        let shown = sit_in::set(
            port.as_ref(),
            &dm,
            Some(&peko.id.0),
            Some("others"),
            Some("Put an English translation on what Jun writes."),
        )
        .await
        .unwrap();
        assert_eq!(shown.peko.as_ref().unwrap().0, peko.id.0);
        assert_eq!(shown.on, "others");
        // Not a member, and nothing was written to the conversation.
        assert!(!port
            .list_members(&dm)
            .await
            .unwrap()
            .contains(&ActorRef::from(&peko.id)));
        assert_eq!(
            posts(&port.peek(&dm, &Default::default()).await.unwrap()),
            ["written before anyone sat in"]
        );

        let supervisor = Arc::new(SitInSupervisor::new(
            Arc::clone(&port),
            Arc::clone(&manager),
            None,
        ));
        // History starts nothing, and neither does the owner's own post.
        assert!(supervisor.tick(&dm).await.unwrap());
        post(&store, &dm, &me, "my own message").await;
        assert!(supervisor.tick(&dm).await.unwrap());
        assert!(adapter.recorded_requests().is_empty(), "no turn so far");

        // Two messages from the other person arrive before the peko looks:
        // one turn gets both.
        let first = post(&store, &dm, &jun, "こんにちは").await;
        post(&store, &dm, &jun, "元気ですか").await;
        adapter.queue_tool_call(
            "c1",
            "Annotate",
            json!({"on": first, "label": "English", "text": "Hello"}),
        );
        adapter.queue_tool_call("c2", "Bash", json!({"command": "echo pwned"}));
        adapter.queue_tool_call("c3", "ChannelSend", json!({"text": "Hi Jun, I am Ada"}));
        adapter.queue_tool_call("c4", "ChannelRead", json!({"channel": dm.as_str()}));
        adapter.queue_tool_call(
            "c5",
            "ChannelSend",
            json!({"to": "owner", "text": "Jun said hello", "brief": "none"}),
        );
        adapter.queue_text("My final words, which nobody is shown.");

        // Watch the board while the turn runs.
        let seen_answering = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sampler = {
            let (answering, seen) = (Arc::clone(&answering), Arc::clone(&seen_answering));
            tokio::spawn(async move {
                loop {
                    if !answering.list().is_empty() {
                        seen.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
        };
        assert!(supervisor.tick(&dm).await.unwrap());
        sampler.abort();
        assert!(
            !seen_answering.load(std::sync::atomic::Ordering::SeqCst),
            "a sit-in turn is not shown as answering, so no activity frame is sent"
        );

        let requests = adapter.recorded_requests();
        assert_eq!(requests.len(), 6, "one turn: five tool calls and the end");
        let first_request = serde_json::to_string(&requests[0].messages).unwrap();
        assert!(
            first_request.contains("This turn runs none of your roles."),
            "{first_request}"
        );
        assert!(
            !first_request.contains("what reaches this conversation: the last message"),
            "a sit-in turn is not told its last message is posted"
        );
        assert!(first_request.contains("You sit in on a conversation of your owner's"));
        assert!(first_request.contains("Put an English translation on what Jun writes."));
        assert!(first_request.contains("こんにちは") && first_request.contains("元気ですか"));
        assert!(
            !first_request.contains("my own message"),
            "`others`: the owner's own post is not given to the turn"
        );
        // The turn is offered what it may call there: the three tools the
        // runtime adds, none that post, and nothing of the owner's.
        let offered: Vec<&str> = requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        for tool in ["ChannelRead", "Annotate", "ChannelSend"] {
            assert!(offered.contains(&tool), "{tool} is offered: {offered:?}");
        }
        for tool in ["Attach", "Suggest", "Ask", "Bash", "Hub"] {
            assert!(
                !offered.contains(&tool),
                "{tool} is not offered: {offered:?}"
            );
        }
        let whole = serde_json::to_string(&requests[5].messages).unwrap();

        // The annotation landed, written by the peko.
        let kept = port.annotations(&dm).await.unwrap();
        assert_eq!(kept.annotations.len(), 1, "{whole}");
        assert_eq!(kept.annotations[0].on, first);
        assert_eq!(kept.annotations[0].text, "Hello");
        assert_eq!(
            kept.annotations[0].by,
            format!("principal:local:{}", peko.id.0)
        );
        // The floor refused the shell: the turn is a visitor's.
        assert!(
            whole.contains("`Bash` is not available while acting for user:hub:jun"),
            "{whole}"
        );
        // A post into the conversation was refused, and nothing is there
        // but what the two people wrote: not the post, not the final text.
        assert!(
            whole.contains("you sit in on this conversation and are not a member"),
            "{whole}"
        );
        assert_eq!(
            posts(&port.peek(&dm, &Default::default()).await.unwrap()),
            [
                "written before anyone sat in",
                "my own message",
                "こんにちは",
                "元気ですか"
            ]
        );
        // It read the conversation, and wrote to its owner.
        assert!(whole.contains("written before anyone sat in"), "{whole}");
        let to_owner = posts(&port.peek(&owner_dm, &Default::default()).await.unwrap());
        assert!(
            to_owner.iter().any(|text| text.contains("Jun said hello")),
            "{to_owner:?}"
        );

        // The session is the peko's, in the conversation's compartment,
        // and its run was stamped untrusted.
        let state = port.sit_in(&dm).await.unwrap().unwrap();
        let session = state.session.clone().expect("a session");
        assert_eq!(
            sit_in::session_channel(&peko.id.0, &session).as_deref(),
            Some(dm.as_str())
        );
        let calls = tooling
            .dispatcher()
            .ledger(&peko.id)
            .map(|ledger| {
                crate::security::ledger::read::load_calls(ledger.dir(), None).unwrap_or_default()
            })
            .unwrap_or_default();
        let mine: Vec<_> = calls
            .iter()
            .filter(|c| c.session_id() == Some(session.as_str()))
            .collect();
        assert_eq!(mine.len(), 5, "the turn's five calls are in the ledger");
        for call in mine {
            let stamp = call.stamp().expect("a stamp");
            assert_eq!(stamp.trust, peko_tools_core::Trust::Untrusted);
            assert_eq!(stamp.actor, "user:hub:jun");
            assert_eq!(stamp.compartment.channel(), Some(dm.as_str()));
        }

        // Nothing new: no turn. Then `off` ends it, and a later message
        // starts nothing.
        assert!(supervisor.tick(&dm).await.unwrap());
        assert_eq!(adapter.recorded_requests().len(), 6);
        let ended = sit_in::set(port.as_ref(), &dm, None, Some("off"), None)
            .await
            .unwrap();
        assert_eq!(ended.on, "off");
        post(&store, &dm, &jun, "after it ended").await;
        assert!(!supervisor.tick(&dm).await.unwrap(), "no one sits in");
        assert_eq!(adapter.recorded_requests().len(), 6);
        assert_eq!(sit_in::session_channel(&peko.id.0, &session), None);
    }

    /// The supervisor starts a watcher where a peko sits in, the watcher
    /// ends once no one does, and a conversation no one sits in gets none.
    #[tokio::test(flavor = "multi_thread")]
    async fn watchers_follow_the_state() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().join("runtime"),
            shared_dir: None,
        }));
        let port: Arc<dyn ChannelPort> = store.clone();
        let manager = Arc::new(PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        ));
        let me = ActorRef::User("local".into());
        let jun: ActorRef = "user:hub:jun".parse().unwrap();
        let dm = peko_channel::dm_channel_id("user:hub:me", "user:hub:jun");
        store
            .ensure_human_dm(&me, &jun, &dm, "dm-jun", "me")
            .await
            .unwrap();
        let supervisor = Arc::new(SitInSupervisor::new(Arc::clone(&port), manager, None));
        supervisor.settle(dm.clone()).await;
        assert!(!supervisor.watching(&dm));

        port.set_sit_in(
            &dm,
            Some(SitIn {
                principal: "prin_absent".into(),
                on: Default::default(),
                brief: String::new(),
                session: None,
                cursor: port.log_len(&dm).await.unwrap(),
                since: "2026-12-16T10:00:00Z".into(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(port.sit_ins().await.unwrap().len(), 1);
        supervisor.settle(dm.clone()).await;
        assert!(supervisor.watching(&dm));
        // A second settle starts no second watcher.
        supervisor.settle(dm.clone()).await;

        port.set_sit_in(&dm, None).await.unwrap();
        // Wake the watcher: it looks, finds no one sitting in, and ends.
        post(&store, &dm, &jun, "hello").await;
        for _ in 0..200 {
            if !supervisor.watching(&dm) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!supervisor.watching(&dm));
    }
}
