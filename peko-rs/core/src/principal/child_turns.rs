//! Peer-child turn driving (agent-session paradigm, sprint 2 Phase 6).
//!
//! Sprint 2 re-routes all external ingress (peko send CLI, tunnel A2A,
//! Hub webchat) into per-peer standing children of the trunk (Phase 5
//! provisioning: [`crate::principal::peer_children`]). This module owns
//! the per-principal construction those ingress paths share in Phase 7:
//!
//! - [`PeerChildTurns::build`] is the ONE builder for peer-child turn
//!   executors. The channel passive-binding driver
//!   (`daemon::channel_binding::ChannelBindingSupervisor::driver_for`)
//!   and the Phase 7 streaming ingress paths both go through it, so
//!   provider resolution, session-manager wiring, registry key, quota
//!   attribution, and — critically — **persona inheritance** cannot
//!   drift between the two.
//! - [`PeerChildTurns::drive_turn_streaming`] drives one streaming turn
//!   in a peer's standing child via
//!   `SubagentExecutor::resume_streaming`, emitting the same
//!   `AgenticEvent` stream shape the IPC `principal_send` drain loop
//!   consumes.
//!
//! ## The conversation role (ADR-087)
//!
//! Conversation turns do not run the root role: the root role supervises
//! the trunk. Each turn resolves its role from the session's channel
//! binding (`meta.json` `bindings[principal].role`), then
//! `routing.peer_agent`, then the seeded `conversation` role, and only
//! then the root role ([`try_peer_child_agent_config`]). Who the
//! principal is — identity, conventions, memory — reaches every role
//! through the T0 tail sections, so the role only says what the job is.
//!
//! ## Live definition
//!
//! The bundle is cached for the principal's lifetime, but its roles and
//! model are not: every turn re-reads `peko.toml`
//! ([`Principal::reload_config_if_changed`]), the binding, and the role
//! file, and re-resolves the provider when `preferred_model_id` changed.
//! An edit to any of them applies to the next turn without a daemon
//! restart. When no role can be read at turn time (mid-save, deleted),
//! the turn keeps the last one that could.
//!
//! ## Registry key (cross-guard)
//!
//! Every executor of a principal registers runs in that principal's task
//! registry (`ToolingRuntime::task_registry_for`), whatever its agent
//! name, so `has_active_subagent_run_for_child` sees Agent-tool runs,
//! channel-driven turns, and streaming ingress turns on the same child
//! and refuses the second (no double-run of one session JSONL).

use std::sync::Arc;

use anyhow::Result;
use tokio::sync::RwLock;

use peko_auth::ActorRef;
use peko_observability::Observability;
use peko_session::manager::SessionManager;

use crate::agents::agent_config::AgentConfig;
use crate::agents::subagent_executor::{
    AgenticEventSink, ExecutionConfig, StreamingResumeOutcome, SubagentExecutor,
};
use crate::principal::agent_runner::build_agent_config;
use crate::principal::config::PrincipalConfig;
use crate::principal::factory::DefaultPrincipalRouterFactory;
use crate::principal::peer_dm::{ensure_peer_dm_channel, post_peer_dm_reply, PeerDmSubscriberHook};
use crate::principal::routers::root::{default_root_prompt, trunk_session_id};
use crate::principal::Principal;

/// The role conversations run when neither their binding nor
/// `routing.peer_agent` names one (ADR-087 D3).
pub(crate) const CONVERSATION_ROLE: &str = "conversation";

/// Raw content of the compiled-in `conversation` role. A seed source
/// (`genesis::seed_default_conversation_role`), not a render-time
/// fallback: a missing file falls back to the root role.
pub(crate) fn conversation_role_seed_content() -> &'static str {
    include_str!("../resources/roles/conversation/ROLE.md")
}

/// The agent name peer-child sessions are stamped with and the
/// session manager is built for: the root role's name. It does not
/// change with the role a conversation runs (ADR-087 D5), so session
/// metadata stays stable when a binding's role changes.
pub(crate) fn peer_child_session_agent_name(
    config: &PrincipalConfig,
    workspace_path: &std::path::Path,
) -> String {
    DefaultPrincipalRouterFactory::try_resolve_root_agent_prompt(
        &config.routing,
        &workspace_path.join("roles"),
    )
    .map(|prompt| prompt.name)
    .unwrap_or_else(|_| default_root_prompt().name)
}

/// The `AgentConfig` a conversation turn runs with no binding role:
/// the principal's default conversation role (see
/// [`try_peer_child_agent_config`]). Panics only when no conversation
/// role resolves AND the root role is missing — the same configuration
/// error that made the root router fail before.
pub(crate) fn peer_child_agent_config(
    config: &PrincipalConfig,
    workspace_path: &std::path::Path,
) -> AgentConfig {
    try_peer_child_agent_config(config, workspace_path, None, false)
        .unwrap_or_else(|e| panic!("{e}"))
}

/// Resolve the role a conversation turn runs (ADR-087 D4) and build
/// its `AgentConfig`. First match wins:
///
/// 1. `binding_role` — the channel binding's `role`;
/// 2. `routing.peer_agent` — the principal-wide default (ADR-052 D3);
/// 3. in a group, the seeded `group` role
///    ([`crate::principal::genesis::GROUP_ROLE`]);
/// 4. [`CONVERSATION_ROLE`];
/// 5. the root role (`routing.root_prompt` → `roles/root.md`), which
///    errors when absent.
///
/// A named role that does not resolve warns and falls through, so a bad
/// value never breaks ingress. The config's `role` is the role it runs
/// (`{{role_name}}`, `kb/roles/<role>.md`); its `name` stays
/// [`peer_child_session_agent_name`], the identity sessions, the run
/// registry, and the agent DID key on.
fn try_peer_child_agent_config(
    config: &PrincipalConfig,
    workspace_path: &std::path::Path,
    binding_role: Option<&str>,
    in_group: bool,
) -> Result<AgentConfig> {
    let roles_dir = workspace_path.join("roles");
    let named = [
        (binding_role, "the channel binding"),
        (config.routing.peer_agent.as_deref(), "routing.peer_agent"),
    ];
    for (role, source) in named {
        let Some(role) = role.filter(|r| !r.trim().is_empty()) else {
            continue;
        };
        match crate::principal::agent_prompt::resolve_agent_prompt(role, &roles_dir) {
            Ok(prompt) => return Ok(role_agent_config(role, &prompt, config, workspace_path)),
            Err(e) => tracing::warn!(
                "cannot resolve role '{role}' named by {source}: {e:#}. \
                 Falling back to the next default."
            ),
        }
    }
    let group = in_group.then_some(crate::principal::genesis::GROUP_ROLE);
    for role in group.into_iter().chain([CONVERSATION_ROLE]) {
        match crate::principal::agent_prompt::resolve_agent_prompt(role, &roles_dir) {
            Ok(prompt) => return Ok(role_agent_config(role, &prompt, config, workspace_path)),
            Err(e) => tracing::debug!("no {role} role, using the next default: {e:#}"),
        }
    }
    let prompt =
        DefaultPrincipalRouterFactory::try_resolve_root_agent_prompt(&config.routing, &roles_dir)?;
    Ok(build_agent_config(
        &prompt,
        config.preferred_model_id.clone(),
    ))
}

/// The `AgentConfig` of a turn sitting in on a conversation (ADR-155
/// D4): no role of the peko's, only [`crate::principal::sit_in::FRAME`].
fn sit_in_agent_config(config: &PrincipalConfig, workspace_path: &std::path::Path) -> AgentConfig {
    let prompt = crate::principal::agent_prompt::AgentPrompt {
        name: "sit-in".to_string(),
        path: std::path::PathBuf::new(),
        frontmatter: crate::principal::agent_prompt::AgentPromptFrontmatter::default(),
        body: crate::principal::sit_in::FRAME.to_string(),
    };
    let mut agent_config = build_agent_config(&prompt, config.preferred_model_id.clone());
    agent_config.name = peer_child_session_agent_name(config, workspace_path);
    agent_config
}

fn role_agent_config(
    role: &str,
    prompt: &crate::principal::agent_prompt::AgentPrompt,
    config: &PrincipalConfig,
    workspace_path: &std::path::Path,
) -> AgentConfig {
    let mut agent_config = build_agent_config(prompt, config.preferred_model_id.clone());
    agent_config.name = peer_child_session_agent_name(config, workspace_path);
    agent_config.role = Some(role.to_string());
    agent_config
}

/// The trust source of test bundles built from parts: everyone is the
/// owner.
#[cfg(test)]
struct TestOwnerTrust;

#[cfg(test)]
#[async_trait::async_trait]
impl crate::security::TrustSource for TestOwnerTrust {
    async fn trust_of(
        &self,
        _actor: &ActorRef,
        _keys: &(dyn peko_subject::ActorKeys + Sync),
    ) -> peko_tools_core::Trust {
        peko_tools_core::Trust::Owner
    }
    async fn owner(&self) -> ActorRef {
        ActorRef::User("local".into())
    }
}

tokio::task_local! {
    /// ADR-134 D10: how the words a request carries reached the engine,
    /// when not by the owner's own hands (`"http"`: an `owner` API key).
    pub(crate) static INGRESS_VIA: Option<String>;
}

/// Result of [`PeerChildTurns::ensure_child_ingress`]: the peer's
/// standing-child session id plus, when a channel port is attached and
/// provisioning succeeded, the peer's DM channel (Phase 11 — the
/// conversation's channel-tier home; `None` keeps the pre-Phase-11
/// degrade posture: standalone/test contexts simply don't post).
#[derive(Debug, Clone)]
pub(crate) struct PeerChildIngress {
    pub child_id: String,
    pub dm_channel: Option<peko_channel::ChannelId>,
}

/// The session manager a principal's peer children live in. Mirrors
/// `agent_runner`'s root-agent construction: same sessions dir, root
/// agent prompt name, owner as the session peer. Factored out of
/// [`PeerChildTurns::build`] so the Phase 12a cross-runtime DM mirror
/// bootstrap (`TunnelHost::dm_channel_mirror_bootstrap`) can do a
/// child-only ensure without building the full turn bundle (which
/// requires a resolvable model).
pub(crate) fn peer_child_session_manager(
    principal: &Principal,
    agent_name: &str,
    owner: &ActorRef,
) -> Arc<RwLock<SessionManager>> {
    Arc::new(RwLock::new(
        SessionManager::new()
            .with_sessions_dir_internal(principal.memory.sessions_dir())
            .with_agent_name(agent_name)
            .with_peer_principal(owner.clone())
            .with_user(&owner.to_string()),
    ))
}

/// Per-principal peer-child turn bundle: the shared
/// [`SubagentExecutor`] (persona-carrying), the session manager the
/// peer children live in, and the ownership anchor for the resume
/// guard stack.
///
/// Cheap to share: every field is an `Arc` or an owned `String`.
pub(crate) struct PeerChildTurns {
    executor: SubagentExecutor,
    session_manager: Arc<RwLock<SessionManager>>,
    /// The caller session key the resume guards anchor at: the
    /// principal's trunk session (`root:self`). The trunk is a
    /// base-session caller, so the ownership guards admit any session
    /// in the principal's tree (and while the trunk is still dangling —
    /// no self-turn has run — the subtree check still admits its own
    /// children, exactly where peer children live).
    parent_session_key: String,
    /// The root agent's prompt name, stamped as the agent name on
    /// provisioned peer-child sessions.
    agent_name: String,
    /// The principal's own id — the creator (auto-member) of peer DM
    /// channels (Phase 10).
    principal_id: peko_subject::PrincipalId,
    /// Sprint 3 Phase 10: the daemon-global channel port DM channels
    /// are provisioned through. `None` in standalone/test contexts —
    /// provisioning is then skipped (debug log) and session behavior
    /// is unchanged.
    channel_port: Option<Arc<dyn peko_channel::ChannelPort>>,
    /// Phase 10: post-create kickoff hook (the daemon's
    /// `ChannelBindingSupervisor::ensure_subscriber`) so a freshly
    /// provisioned DM channel gets its subscriber without a restart.
    dm_subscriber_hook: Option<PeerDmSubscriberHook>,
    /// Phase 10: per-principal serialization for the DM channel
    /// find-or-create (the manager's `session_creation_lock` — shared
    /// across all `PeerChildTurns` instances built for this
    /// principal). `None` falls back to unsynchronized provisioning
    /// (tests only).
    dm_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    /// ADR-078: who each actor is to this principal. `None` only for
    /// test bundles built from parts.
    trust: Option<Arc<dyn crate::security::TrustSource>>,
    /// Activity record for `Idle` schedules: human-started turns mark
    /// the principal active when they start and end. `None` outside
    /// the daemon.
    idle_detector: Option<Arc<peko_cron::IdleDetector>>,
    /// Where each turn re-reads the persona and model from. `None` only
    /// for test bundles built from parts, which run `executor` as is.
    live: Option<LiveDefinition>,
    /// ADR-141 D8: the runtime's usage record, which a visitor's budget is
    /// checked against. `None` outside the daemon (no budgets).
    usage_log: Option<Arc<crate::usage::UsageLog>>,
}

/// The principal a bundle was built for and the persona and model its
/// last turn ran, so the next turn can pick up edits (see "Live
/// definition" in the module docs).
struct LiveDefinition {
    principal: std::sync::Weak<Principal>,
    llm_resolver: Arc<peko_providers::LlmResolver>,
    current: tokio::sync::Mutex<CurrentDefinition>,
}

struct CurrentDefinition {
    agent_config: AgentConfig,
    model: Option<String>,
    /// The catalog entry `provider` was built from, so an edit to the
    /// entry itself (effort, limits, headers, endpoint) reaches the
    /// next turn too, not only a change of `model`.
    entry: Option<serde_json::Value>,
    provider: Arc<peko_providers::Provider>,
}

/// A catalog entry as compared between turns.
fn entry_print(config: &peko_providers::ModelConfig) -> Option<serde_json::Value> {
    serde_json::to_value(config).ok()
}

/// How many of a group's latest lines are looked through for a notice that
/// was already posted.
const NOTICE_LOOKBACK: usize = 200;

impl PeerChildTurns {
    /// Build the bundle for one principal. Fails when the principal
    /// has no resolvable model — the same configuration error that
    /// breaks `peko send` (callers degrade to their no-driver
    /// behavior: bound channels stay active-only, ingress errors out).
    ///
    /// `inbox_registry` is the daemon-shared `InboxRegistry` (Phase 7):
    /// bound onto the executor so child runs drain steering queued by
    /// the `PrincipalManager` / IPC serial-queue fallback (keyed by the
    /// child session id). `None` keeps the per-call standalone drain
    /// (tests and non-daemon contexts).
    pub(crate) async fn build(
        principal: &Arc<Principal>,
        llm_resolver: &Arc<peko_providers::LlmResolver>,
        observability: Arc<Observability>,
        inbox_registry: Option<Arc<peko_session::InboxRegistry>>,
        tooling: Arc<crate::tools::runtime::ToolingRuntime>,
    ) -> Result<Self> {
        principal.reload_config_if_changed().await;
        let (name, owner, agent_config, preferred_model_id) = {
            let config = principal.config.read().await;
            tooling
                .agent_runs()
                .for_principal(&principal.id)
                .set_limit(config.governance.max_running_agents);
            (
                config.name.clone(),
                config.owner.clone(),
                // The default conversation role; each turn re-resolves
                // its own (ADR-087).
                peer_child_agent_config(&config, &principal.workspace_path),
                config.preferred_model_id.clone(),
            )
        };
        let agent_name = {
            let config = principal.config.read().await;
            peer_child_session_agent_name(&config, &principal.workspace_path)
        };

        // Resolve the principal's pinned model through the daemon's
        // shared resolver (`AgentPreference` precedence). A per-call
        // override (`peko send --model`) does NOT re-resolve here —
        // it rides `ExecutionConfig::model_override` at drive time
        // (`Provider::with_model_id` on a clone + pre-flight
        // `SpecGate::check`), so the cached bundle stays
        // override-neutral.
        let (provider, choice) = llm_resolver
            .build(peko_providers::resolver::ResolveRequest {
                agent_model: preferred_model_id.as_deref(),
                ..Default::default()
            })
            .await?;
        let entry = entry_print(&choice.config);

        // Session manager mirrors `agent_runner`'s root-agent
        // construction (see `peer_child_session_manager`).
        let session_manager = peer_child_session_manager(principal, &agent_name, &owner);

        // `SubagentExecutor::new`'s agent name keys the GLOBAL async
        // task registry — see "Registry key" in the module docs.
        //
        // Peer ingress and recursive spawns share principal-wide admission.
        let registry_key = default_root_prompt().name;
        let async_inbox = inbox_registry
            .clone()
            .unwrap_or_else(crate::async_exec::executor::standalone_inbox_registry);
        let executor = SubagentExecutor::new(
            Arc::clone(&session_manager),
            registry_key,
            principal.id.clone(),
            Arc::clone(&tooling),
        )
        .with_principal_name(name)
        .with_principal_workspace(principal.workspace_path.clone())
        .with_principal_plan_port(Arc::clone(&principal.plan_port))
        .with_observability(Some(observability))
        // Phase 7: child runs drain the daemon-shared registry so the
        // ingress serial-queue fallback's steering pushes reach the
        // live turn at its next iteration boundary.
        .with_inbox_registry(inbox_registry)
        // Charge peer-child turns against the principal's meter, like
        // any other subagent run (F39).
        .with_quota_meter(Some(Arc::clone(&principal.quota_meter)))
        // A per-message model (`--model`, the desktop's picker) runs
        // that catalog entry's own provider.
        .with_llm_resolver(Some(Arc::clone(llm_resolver)))
        .with_provider(Arc::clone(&provider))
        .with_agent_config(agent_config.clone());
        let live = LiveDefinition {
            principal: Arc::downgrade(principal),
            llm_resolver: Arc::clone(llm_resolver),
            current: tokio::sync::Mutex::new(CurrentDefinition {
                agent_config,
                model: preferred_model_id,
                entry,
                provider,
            }),
        };
        executor.set_caller_principal_did(principal.did().await.0);
        let trust: Arc<dyn crate::security::TrustSource> =
            Arc::new(crate::principal::trust::PrincipalTrust::new(principal));
        // ADR-078: stamps read conversation rosters through the channel
        // port. Without it every conversation stamped untrusted and acted
        // for the channel, so a group whose only human is the owner ran
        // below owner on every caller that skipped `with_channel_port`
        // (channel-binding wakes, completion wakes, cron origin turns).
        let executor = executor.with_stamps(Some(crate::security::Stamps::new(
            principal.id.clone(),
            Arc::clone(&trust),
            tooling.services().channel_port(),
        )));

        // Tool-bag parity with the root-agent path
        // (`PrincipalContext::core` + `agent_runner`): the peer-ingress
        // path builds no `PrincipalContext`, so without this the peer
        // turn ran with built-ins only — no `Skill` tool, no workspace
        // MCP tools, no `{{roles}}`/`{{skills}}` prompt
        // sections, and no `RoleCatalog` (the tool the root prompt
        // advertises). Both installs are idempotent; the tool-bag
        // install honors the core's once-gate.
        let core = crate::principal::context::ensure_principal_tool_bag(
            tooling,
            &principal.workspace_path,
            &principal.id,
        )
        .await;

        let caller_did = principal.did().await.0;
        crate::tools::installation::install_principal_services(
            &core,
            &principal.id,
            crate::tools::installation::PrincipalBindings {
                sessions_dir: Some(principal.memory.sessions_dir().clone()),
                workspace: Some(principal.workspace_path.clone()),
                plan: Some(Arc::clone(&principal.plan_port)),
                model_catalog: Some(Arc::clone(llm_resolver.catalog())),
                caller_did: Some(&caller_did),
            },
        )
        .await?;
        crate::tools::installation::install_async(&core, &principal.id, async_inbox).await?;

        Ok(Self {
            executor,
            session_manager,
            parent_session_key: trunk_session_id(),
            agent_name,
            principal_id: principal.id.clone(),
            channel_port: None,
            dm_subscriber_hook: None,
            dm_lock: None,
            idle_detector: None,
            trust: Some(trust),
            live: Some(live),
            usage_log: None,
        })
    }

    /// A bundle over an existing executor and session store, for tests
    /// that drive turns without a principal or provider.
    #[cfg(test)]
    pub(crate) fn from_parts(
        executor: SubagentExecutor,
        session_manager: Arc<RwLock<SessionManager>>,
        parent_session_key: String,
    ) -> Self {
        // Test bundles treat every actor as the owner: they exercise turn
        // plumbing, not the trust floor.
        let trust: Arc<dyn crate::security::TrustSource> = Arc::new(TestOwnerTrust);
        let principal_id = executor.principal_id().clone();
        let executor = executor.with_stamps(Some(crate::security::Stamps::new(
            principal_id.clone(),
            Arc::clone(&trust),
            None,
        )));
        Self {
            principal_id,
            executor,
            session_manager,
            parent_session_key,
            agent_name: "root".to_string(),
            channel_port: None,
            dm_subscriber_hook: None,
            dm_lock: None,
            idle_detector: None,
            trust: Some(trust),
            live: None,
            usage_log: None,
        }
    }

    /// Phase 10: attach the channel port peer DM channels are
    /// provisioned through (`None` keeps provisioning disabled — the
    /// standalone/test default).
    pub(crate) fn with_channel_port(
        mut self,
        port: Option<Arc<dyn peko_channel::ChannelPort>>,
    ) -> Self {
        // ADR-078: stamps read conversation rosters through the port.
        // `None` keeps the port `build` already gave them.
        if let (Some(trust), Some(port)) = (&self.trust, &port) {
            self.executor = self.executor.with_stamps(Some(crate::security::Stamps::new(
                self.principal_id.clone(),
                Arc::clone(trust),
                Some(Arc::clone(port)),
            )));
        }
        self.channel_port = port;
        self
    }

    /// Whom `author` is, as a run driver, given the subject permissions
    /// were checked against (ADR-057 D2).
    pub(crate) async fn driver(
        &self,
        author: &ActorRef,
        authority: &ActorRef,
    ) -> crate::security::Driver {
        match self.executor.stamps() {
            Some(stamps) => stamps.driver(author, authority).await,
            None => crate::security::Driver {
                actor: peko_channel::ActorInfo::from_subject(author, None).address,
                name: None,
                trust: peko_tools_core::Trust::Untrusted,
            },
        }
    }

    /// The stamp a run root gives a turn in `session_id` (ADR-078 D1).
    /// A turn whose words came through the HTTP door (an `owner` API key,
    /// ADR-121) is marked `origin_actor = "http"` (ADR-134 D2, D10).
    /// With a driver, the run acts for it, capped at the session's
    /// ceiling; without one (a completion wake), the session continues
    /// its own work under its natural stamp.
    pub(crate) async fn root_stamp(
        &self,
        driver: Option<&crate::security::Driver>,
        session_id: &str,
        origin: peko_tools_core::Origin,
    ) -> peko_tools_core::ActingFor {
        let metas = self
            .session_manager
            .write()
            .await
            .list_all_sessions(false)
            .await
            .unwrap_or_default();
        let compartment =
            crate::security::compartment_of(&metas, peko_session::SessionId::from(session_id));
        let origin = match origin {
            peko_tools_core::Origin::Ingress { channel: None } => {
                peko_tools_core::Origin::Ingress {
                    channel: compartment.channel().map(str::to_string),
                }
            }
            other => other,
        };
        match (self.executor.stamps(), driver) {
            (Some(stamps), Some(driver)) => {
                let mut stamp = stamps.enter(driver, compartment, origin).await;
                if let Some(via) = INGRESS_VIA.try_with(Clone::clone).ok().flatten() {
                    stamp.origin_actor = Some(via);
                }
                stamp
            }
            (Some(stamps), None) => stamps.natural(compartment, origin).await,
            (None, Some(driver)) => peko_tools_core::ActingFor {
                origin_actor: None,
                actor: driver.actor.clone(),
                name: driver.name.clone(),
                trust: driver.trust,
                compartment,
                origin,
                owner_request: false,
            },
            (None, None) => peko_tools_core::ActingFor::unattributed(),
        }
    }

    /// Phase 10: attach the post-create subscriber kickoff hook.
    pub(crate) fn with_dm_subscriber_hook(mut self, hook: Option<PeerDmSubscriberHook>) -> Self {
        self.dm_subscriber_hook = hook;
        self
    }

    /// Phase 10: attach the per-principal DM provisioning lock (the
    /// manager's `session_creation_lock`).
    pub(crate) fn with_dm_lock(mut self, lock: Option<Arc<tokio::sync::Mutex<()>>>) -> Self {
        self.dm_lock = lock;
        self
    }

    /// Record human-started turns as principal activity
    /// (`peko_cron::idle`).
    pub(crate) fn with_idle_detector(
        mut self,
        detector: Option<Arc<peko_cron::IdleDetector>>,
    ) -> Self {
        self.idle_detector = detector;
        self
    }

    /// ADR-141 D8: a turn its visitor's budget stopped. The park learns
    /// whom it is for (the owner's request names them), and the first
    /// time it parks the visitor is told, once, in the conversation, when
    /// the peko answers again. Their posts meanwhile wait with the run.
    async fn note_budget_park(&self, session_id: &str, stamp: &peko_tools_core::ActingFor) {
        // ADR-155 D4: a peko sitting in writes nothing into the
        // conversation, the runtime's notices included.
        if crate::principal::sit_in::session_channel(&self.principal_id.0, session_id).is_some() {
            return;
        }
        let Some(principal) = self.live.as_ref().and_then(|l| l.principal.upgrade()) else {
            return;
        };
        let Some(run) = principal
            .parking
            .get(session_id)
            .filter(|run| run.kind == crate::common::disruption::VISITOR_BUDGET)
        else {
            return;
        };
        principal.parking.note_actor(session_id, &stamp.actor);
        if run.attempts != 1 {
            return;
        }
        let (Some(port), Some(channel)) = (
            &self.channel_port,
            run.conversation
                .as_deref()
                .and_then(peko_channel::ChannelId::parse),
        ) else {
            return;
        };
        let (until, now) = (run.next_attempt_at, chrono::Utc::now());
        // In a group it holds only them: the others are still answered, and
        // their turns end this park, so the notice says whom it is for and
        // is looked for before it is posted again.
        let (text, notice) = if self.in_group(run.conversation.as_deref()).await {
            let who = match stamp.actor.parse::<ActorRef>() {
                Ok(actor) => port.actor_info(&actor).await.address,
                Err(_) => stamp.actor.clone(),
            };
            let name = stamp.name.clone().unwrap_or_else(|| who.clone());
            let notice = peko_protocol::channel::Notice::new(
                peko_protocol::channel::NOTICE_MEMBER_BUDGET_SPENT,
            )
            .with("until", until.to_rfc3339())
            .with("who", who);
            let recent = port.peek_tail(&channel, NOTICE_LOOKBACK, None).await;
            let told = recent.is_ok_and(|page| {
                page.events.iter().any(|(_, event)| {
                    matches!(event, peko_channel::ChannelEvent::Posted { notice: Some(n), .. }
                        if *n == notice)
                })
            });
            if told {
                return;
            }
            let text = crate::usage::budget::member_notice(&name, until, now);
            (text, notice)
        } else {
            let notice =
                peko_protocol::channel::Notice::new(peko_protocol::channel::NOTICE_BUDGET_SPENT)
                    .with("until", until.to_rfc3339());
            (crate::usage::budget::visitor_notice(until, now), notice)
        };
        if let Err(e) = port
            .post(
                &channel,
                &peko_subject::ActorRef::from(&self.principal_id),
                peko_channel::PostMsg::root(text).with_notice(Some(notice)),
            )
            .await
        {
            tracing::warn!(session = %session_id, "visitor budget notice not posted: {e:#}");
        }
    }

    /// ADR-141 D8: check visitors' budgets against `log`.
    pub(crate) fn with_usage_log(mut self, log: Option<Arc<crate::usage::UsageLog>>) -> Self {
        self.usage_log = log;
        self
    }

    /// The gate a turn acting for `stamp` asks before each model call: a
    /// visitor's budget (ADR-141 D8). `None` for the owner's own turns.
    fn budget_gate(
        &self,
        stamp: &peko_tools_core::ActingFor,
    ) -> Option<Arc<dyn peko_quota::UsageGate>> {
        let log = self.usage_log.clone()?;
        let principal = self.live.as_ref()?.principal.upgrade()?;
        crate::usage::budget::VisitorBudgetGate::for_stamp(
            log,
            principal.workspace_path.clone(),
            &self.principal_id.0,
            stamp,
            self.channel_port.clone(),
        )
    }

    /// Mark the principal active when a turn was started by a person
    /// (ADR-078 `Origin::Ingress`); cron turns and completion wakes are
    /// not activity.
    async fn note_activity(&self, acting_for: &peko_tools_core::ActingFor) {
        if let (Some(detector), peko_tools_core::Origin::Ingress { .. }) =
            (&self.idle_detector, &acting_for.origin)
        {
            detector.record_activity(&self.principal_id.0).await;
        }
    }

    /// The shared executor (the channel driver reads its steering
    /// inbox and active-run check from it).
    pub(crate) fn executor(&self) -> &SubagentExecutor {
        &self.executor
    }

    /// The session manager the principal's peer children live in.
    pub(crate) fn session_manager(&self) -> &Arc<RwLock<SessionManager>> {
        &self.session_manager
    }

    /// The root agent's prompt name, stamped on created sessions
    /// (ADR-049 Phase 3: group child provisioning).
    pub(crate) fn agent_name(&self) -> &str {
        &self.agent_name
    }

    /// Find-or-create the peer's standing child of the trunk and (Phase
    /// 11) surface the peer's DM channel alongside — the ingress
    /// handlers post the inbound message + reply to the returned
    /// channel (`principal::peer_dm::post_peer_dm_inbound` /
    /// `post_peer_dm_reply`). Idempotent per peer (Phase 5 semantics).
    ///
    /// Sprint 3 Phase 10: also find-or-creates the peer's DM channel
    /// (`dm-<slug>`, bound to the child's path) when a channel port is
    /// attached — EVERY external ingress path funnels through here, so
    /// no ingress can provision a child without its DM channel.
    /// Provisioning failures degrade to a warning (the ingress turn
    /// itself is unaffected); a missing port skips provisioning with a
    /// debug log (standalone/test contexts). `dm_channel` is `None` in
    /// both cases (callers skip the posts).
    pub(crate) async fn ensure_child_ingress(&self, peer: &ActorRef) -> Result<PeerChildIngress> {
        let port = self
            .channel_port
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Conversation ingress requires a channel store"))?;
        let known = port.actor_info(peer).await;
        let peer = if known.identity_key != known.address {
            known.subject()
        } else {
            let hub = peer.route().filter(|r| r.is_hub()).map(|r| r.id());
            port.register_actor(
                peer,
                hub,
                None,
                None,
                None,
                if hub.is_some() {
                    peko_channel::Registration::Registered
                } else {
                    peko_channel::Registration::LocalOnly
                },
            )
            .await?
            .subject()
        };
        let slug = crate::principal::peer_children::peer_child_slug(&peer)?;
        let initial_lock = self
            .dm_lock
            .clone()
            .unwrap_or_else(|| Arc::new(tokio::sync::Mutex::new(())));
        let initial_guard = initial_lock.lock().await;
        let me = port.actor_info(&ActorRef::from(&self.principal_id)).await;
        let other = port.actor_info(&peer).await;
        let expected = peko_channel::dm_channel_id(&me.dm_key(), &other.dm_key());
        // Fresh for this peko when it is not in the DM yet, or is (the
        // other peko opened it, which makes both members) but has no
        // binding of its own: its subscriber starts now, so the other
        // peko's posts bring its keepalive forward (ADR-086).
        let created = !port
            .list_for_principal(&self.principal_id)
            .await?
            .contains(&expected)
            || port
                .binding_for(&expected, &self.principal_id)
                .await
                .ok()
                .flatten()
                .is_none();
        let channel = port
            .ensure_dm(&self.principal_id, &peer, &format!("/{slug}"))
            .await?;
        drop(initial_guard);
        let child_id = crate::principal::peer_children::ensure_channel_child(
            &self.agent_name,
            channel.as_str(),
            &slug,
            &peer.to_string(),
            &self.session_manager,
        )
        .await?;

        // Tests may leave `dm_lock` unset; a call-local mutex gives no
        // cross-call serialization (documented on the field).
        let fallback_lock = tokio::sync::Mutex::new(());
        let lock = self.dm_lock.as_deref().unwrap_or(&fallback_lock);
        match ensure_peer_dm_channel(
            &port,
            &self.principal_id,
            &peer,
            &child_id,
            &self.session_manager,
            lock,
        )
        .await
        {
            Ok(provision) => {
                if created || provision.created {
                    if let Some(hook) = &self.dm_subscriber_hook {
                        hook(self.principal_id.clone(), provision.channel.clone());
                    }
                }
                Ok(PeerChildIngress {
                    child_id,
                    dm_channel: Some(provision.channel),
                })
            }
            Err(e) => {
                tracing::warn!(
                    peer = %peer,
                    child = %child_id,
                    "peer DM channel provisioning failed (ingress unaffected): {e:#}"
                );
                Ok(PeerChildIngress {
                    child_id,
                    dm_channel: None,
                })
            }
        }
    }

    /// The conversation channel a peer turn's session is bound to
    /// (ADR-073: the binding is solely `channel_id`). `None` for an
    /// unknown or unbound session.
    async fn conversation_channel(&self, session_id: &str) -> Option<String> {
        let metas = self
            .session_manager
            .write()
            .await
            .list_all_sessions(false)
            .await
            .unwrap_or_default();
        metas
            .iter()
            .find(|m| m.session_id.to_string() == session_id)
            .and_then(|meta| meta.channel_id.clone())
    }

    /// The role this principal's binding on `channel` names (ADR-087
    /// D4). `None` without a channel, a port, a binding, or a role.
    async fn binding_role(&self, channel: Option<&str>) -> Option<String> {
        let channel = peko_channel::ChannelId::parse(channel?)?;
        let port = self.channel_port.as_ref()?;
        match port.binding_for(&channel, &self.principal_id).await {
            Ok(binding) => binding?.role,
            Err(e) => {
                tracing::warn!(%channel, "cannot read the binding's role: {e:#}");
                None
            }
        }
    }

    /// Whether `channel` is a group: its turns default to the `group`
    /// role. `false` without a channel or a port, and when the kind
    /// cannot be read.
    pub(crate) async fn in_group(&self, channel: Option<&str>) -> bool {
        let Some(channel) = channel.and_then(peko_channel::ChannelId::parse) else {
            return false;
        };
        let Some(port) = self.channel_port.as_ref() else {
            return false;
        };
        matches!(
            port.conversation_kind(&channel).await,
            Ok(peko_channel::ConversationKind::Group)
        )
    }

    /// Drive one streaming turn in the peer's standing child session.
    ///
    /// Blocks until the run reaches a terminal state and returns the
    /// final text + token usage. Every `AgenticEvent` flows to
    /// `on_event` in the IPC drain-loop shape; `cancel` is observed by
    /// the child loop at iteration boundaries. The full resume guard
    /// stack applies (spawn-trigger / subtree / archived / active-run
    /// cross-check / depth / cost pre-flight) — a concurrent turn on
    /// the same child from ANY path sharing the registry key is
    /// refused with `err_run_active`.
    ///
    /// `override_model` is the per-message configured-model override
    /// (`peko send --model`): threaded into `ExecutionConfig`’s
    /// `model_override` so the run's pre-flight `SpecGate` check and
    /// provider override behave exactly like a parent-picked subagent
    /// model. `None` keeps the principal's pinned model.
    ///
    /// No completion announcement and no cleanup: the reply goes to
    /// the caller, and standing children outlive their runs. The turn
    /// has no wall-clock timeout (`timeout_seconds: 0`) — parity with
    /// the retired root-agent ingress path; cancellation is via
    /// `cancel` (the IPC `PrincipalStop` token).
    ///
    /// `acting_for` is the run root's stamp (ADR-078): the ingress
    /// driver, the cron job's creator, or the session's own natural
    /// stamp for a completion wake. The executor re-caps it against the
    /// session before the run starts.
    ///
    /// A turn a person started counts as principal activity at its start
    /// and its end (`peko_cron::idle`), so an `Idle` schedule never fires
    /// mid-conversation.
    pub(crate) async fn drive_turn_streaming(
        &self,
        session_id: &str,
        message: &str,
        on_event: AgenticEventSink,
        cancel: Option<tokio_util::sync::CancellationToken>,
        override_model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
    ) -> Result<StreamingResumeOutcome> {
        self.drive_turn_streaming_with_media(
            session_id,
            message,
            Vec::new(),
            on_event,
            cancel,
            override_model,
            acting_for,
        )
        .await
    }

    /// [`Self::drive_turn_streaming`] with media attached to the turn
    /// (ADR-088 D4): a model that takes them gets media blocks.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn drive_turn_streaming_with_media(
        &self,
        session_id: &str,
        message: &str,
        media: Vec<crate::agents::subagent_executor::MediaInput>,
        on_event: AgenticEventSink,
        cancel: Option<tokio_util::sync::CancellationToken>,
        override_model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
    ) -> Result<StreamingResumeOutcome> {
        self.note_activity(&acting_for).await;
        let stamp = acting_for.clone();
        let lane = self.lane(override_model.as_deref()).await;
        let stopped = cancel.clone();
        let gate = self.budget_gate(&stamp);
        let outcome = peko_quota::usage::with_gate(
            gate,
            self.drive_turn(
                session_id,
                message,
                media,
                on_event,
                cancel,
                override_model,
                acting_for,
            ),
        )
        .await;
        // A queued continuation would outlive the Hub authorization
        // for this one post. Community work always needs a fresh claim.
        if stamp.compartment.is_community() {
            return outcome;
        }
        self.settle(session_id, &lane, &outcome, stopped.as_ref(), &stamp)
            .await;
        self.note_budget_park(session_id, &stamp).await;
        self.note_activity(&stamp).await;
        // An invite link the model retyped goes out as the one this
        // session made (`invite_links`).
        outcome.map(|mut outcome| {
            outcome.final_text = crate::tools::builtin::channel::invite_links::repair(
                session_id,
                &outcome.final_text,
            );
            outcome
        })
    }

    /// [`Self::drive_turn_streaming_with_media`] for a turn whose reply is
    /// posted to `channel`. Two runs of one peko can be at work at once
    /// (its owner's DM turn and a group's turn): when the peko posted in
    /// `channel` from another session while this turn ran, its reply is
    /// held back and the turn is asked once more, shown those posts; the
    /// outcome's text is that answer (empty when the second ask fails).
    /// What the turn posted in `channel` itself does not hold its final
    /// text back, unless the final text only repeats one of those posts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn drive_conversation_turn(
        &self,
        channel: Option<(
            &Arc<dyn peko_channel::ChannelPort>,
            &peko_channel::ChannelId,
        )>,
        session_id: &str,
        message: &str,
        media: Vec<crate::agents::subagent_executor::MediaInput>,
        on_event: AgenticEventSink,
        cancel: Option<tokio_util::sync::CancellationToken>,
        override_model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
    ) -> Result<StreamingResumeOutcome> {
        let tip = match channel {
            Some((port, id)) => crate::principal::channel_digest::channel_tip(port, id).await,
            None => None,
        };
        // What an earlier turn staged and never posted is not this turn's.
        // An empty message continues a parked run, which keeps its own, and
        // a run already in the session keeps its own: this turn is refused.
        if let (Some((_, id)), false) = (channel, message.is_empty()) {
            if !self.executor.has_active_run_for_child(session_id).await {
                crate::principal::reply_options::clear(id, &self.principal_id);
            }
        }
        let mut outcome = self
            .drive_turn_streaming_with_media(
                session_id,
                message,
                media,
                Arc::clone(&on_event),
                cancel.clone(),
                override_model.clone(),
                acting_for.clone(),
            )
            .await?;
        // A person wrote, in a conversation of their own with this peko,
        // and the turn ended having written them nothing: no post here and
        // no reply. That is right now and then (the owner is answering
        // this person themselves), and a miss the rest of the time: a
        // turn that noted the owner, kept its notes, and forgot the person
        // waiting. It is asked once; saying nothing again stands.
        if let Some((port, id)) = channel {
            let by_a_person = !acting_for.is_owner()
                && (acting_for.actor.starts_with("user:")
                    || acting_for.actor.starts_with("visitor:"));
            if by_a_person
                && crate::principal::quiet_reply::postable(&outcome.final_text, false).is_none()
                && !self.in_group(Some(id.as_str())).await
            {
                let own_path = self.session_path(session_id).await;
                let wrote_here = !crate::principal::channel_digest::posts_from_here(
                    port,
                    &self.principal_id,
                    id,
                    tip.as_deref(),
                    own_path.as_deref(),
                )
                .await
                .is_empty();
                if !wrote_here {
                    tracing::info!(session_id, %id, "a person's message got no reply; asking the turn once more");
                    match self
                        .drive_turn_streaming(
                            session_id,
                            UNANSWERED_NOTE,
                            Arc::clone(&on_event),
                            cancel.clone(),
                            override_model.clone(),
                            acting_for.clone(),
                        )
                        .await
                    {
                        Ok(second) => outcome.final_text = second.final_text,
                        Err(e) => tracing::warn!(
                            session_id,
                            "the second ask of an unanswered person failed: {e}"
                        ),
                    }
                }
            }
        }
        let Some((port, id)) = channel.filter(|_| !outcome.final_text.trim().is_empty()) else {
            return Ok(outcome);
        };
        let own_path = self.session_path(session_id).await;
        // A turn may post here while it works (an early line, a finding).
        // Its final text is posted all the same: a turn that said what it
        // was about to do and then wrote the result as its final text
        // must not lose the result (2026-12-03 live run: four of four
        // group answers lost). Only a final text that repeats one of
        // those posts word for word is dropped; a turn with nothing left
        // to say answers `NO_REPLY`.
        let said = outcome.final_text.trim();
        let from_here = crate::principal::channel_digest::posts_from_here(
            port,
            &self.principal_id,
            id,
            tip.as_deref(),
            own_path.as_deref(),
        )
        .await;
        // The turn wrote here itself, and its closing text only says there
        // is nothing more to say: a remark about the conversation, where
        // `NO_REPLY` was meant. Not posted. (The same guard a group has;
        // here only for a turn whose words already reached the person.)
        if !from_here.is_empty() && crate::principal::quiet_reply::closes_with_nothing(said) {
            tracing::info!(
                session_id,
                %id,
                "conversation turn closed by saying it has nothing to add; not posted"
            );
            outcome.final_text = String::new();
            return Ok(outcome);
        }
        if from_here.iter().any(|post| post.trim() == said) {
            tracing::info!(
                session_id,
                %id,
                "conversation turn already posted its final text here itself; not posted twice"
            );
            outcome.final_text = String::new();
            return Ok(outcome);
        }
        let posted = crate::principal::channel_digest::own_posts_from_elsewhere(
            port,
            &self.principal_id,
            id,
            tip.as_deref(),
            own_path.as_deref(),
        )
        .await;
        if posted.is_empty() {
            return Ok(outcome);
        }
        let again = crate::principal::genesis::conversation_overlap_message(&posted);
        outcome.final_text = match self
            .drive_turn_streaming(
                session_id,
                &again,
                on_event,
                cancel,
                override_model,
                acting_for,
            )
            .await
        {
            Ok(second) => second.final_text,
            Err(e) => {
                tracing::warn!(
                    session_id,
                    "conversation turn: the second ask failed; nothing posted: {e}"
                );
                String::new()
            }
        };
        Ok(outcome)
    }

    /// `session_id`'s slug path, as the `via` of its posts carries it.
    async fn session_path(&self, session_id: &str) -> Option<String> {
        let id = peko_session::id::SessionId::parse(session_id)?;
        let metas = self
            .session_manager
            .write()
            .await
            .list_all_sessions(false)
            .await
            .ok()?;
        metas
            .iter()
            .any(|m| m.session_id == id)
            .then(|| peko_session::path::compute_path(&metas, id))
    }

    /// The daemon's channel port, when the turns post to conversations.
    pub(crate) fn channel_port(&self) -> Option<&Arc<dyn peko_channel::ChannelPort>> {
        self.channel_port.as_ref()
    }

    /// The channel `session_id` is bound to, if it is a conversation.
    pub(crate) async fn session_channel(
        &self,
        session_id: &str,
    ) -> Option<peko_channel::ChannelId> {
        let metas = self
            .session_manager
            .write()
            .await
            .list_all_sessions(false)
            .await
            .ok()?;
        metas
            .iter()
            .find(|m| m.session_id.to_string() == session_id)
            .and_then(|m| m.channel_id.as_deref())
            .and_then(peko_channel::ChannelId::parse)
    }

    /// Whether `session_id` waits on a disruption (ADR-089 D2).
    pub(crate) fn is_parked(&self, session_id: &str) -> bool {
        self.live
            .as_ref()
            .and_then(|live| live.principal.upgrade())
            .is_some_and(|principal| principal.parking.get(session_id).is_some())
    }

    /// The lane a turn runs on (ADR-089 D4): the model it uses — the
    /// per-message override, else the principal's preferred model.
    pub(crate) async fn lane(&self, override_model: Option<&str>) -> String {
        if let Some(model) = override_model {
            return model.to_string();
        }
        if let Some(principal) = self.live.as_ref().and_then(|l| l.principal.upgrade()) {
            if let Some(model) = principal.config.read().await.preferred_model_id.clone() {
                return model;
            }
        }
        "default".to_string()
    }

    /// After a turn (ADR-089 D2, D5): a run that went through unparks its
    /// session and lets the sessions waiting on its lane continue; a
    /// disruption parks the session to continue later; a failure ends it.
    /// Either way the conversation's last failure is kept beside it, not
    /// in it. A run the user stopped is neither.
    async fn settle(
        &self,
        session_id: &str,
        lane: &str,
        outcome: &Result<StreamingResumeOutcome>,
        stopped: Option<&tokio_util::sync::CancellationToken>,
        stamp: &peko_tools_core::ActingFor,
    ) {
        use crate::principal::run_failure::{conversation_key, disrupted, RunFailure};
        let Some(principal) = self.live.as_ref().and_then(|l| l.principal.upgrade()) else {
            return;
        };
        let conversation = self.conversation_channel(session_id).await;
        let key = conversation
            .clone()
            .unwrap_or_else(|| conversation_key(None, session_id));
        let now = chrono::Utc::now();
        match outcome {
            Ok(_) => {
                principal.run_failures.clear(&key);
                principal.parking.unpark(session_id);
                principal.parking.lane_recovered(lane, now);
                // A model call went through, so the peko's own limit no
                // longer holds either.
                principal.parking.limit_lifted(now);
            }
            Err(_) if stopped.is_some_and(tokio_util::sync::CancellationToken::is_cancelled) => {
                principal.parking.unpark(session_id);
            }
            Err(e) => {
                principal.run_failures.record(&key, RunFailure::new(e));
                match disrupted(e) {
                    Some(disruption) => {
                        let run =
                            principal
                                .parking
                                .park(session_id, conversation, lane, disruption, now);
                        if crate::security::memory_gate::is_limited_run(stamp) {
                            principal.parking.note_memory_run(session_id);
                        }
                        tracing::info!(
                            principal = %self.principal_id,
                            session = %session_id,
                            kind = %run.kind,
                            attempts = run.attempts,
                            next = %run.next_attempt_at,
                            "run parked; it continues at its next attempt"
                        );
                    }
                    None => {
                        principal.parking.unpark(session_id);
                    }
                }
            }
        }
    }

    /// The executor for the next turn: the cached one with the persona
    /// and provider the principal's files define now (see "Live
    /// definition" in the module docs). Fails only when a changed
    /// `preferred_model_id` does not resolve, as it would at build.
    async fn turn_executor(
        &self,
        binding_role: Option<&str>,
        in_group: bool,
        sits_in: bool,
    ) -> Result<SubagentExecutor> {
        let Some(live) = &self.live else {
            return Ok(self.executor.clone());
        };
        let Some(principal) = live.principal.upgrade() else {
            return Ok(self.executor.clone());
        };
        principal.reload_config_if_changed().await;
        let (agent_config, model, max_running_agents) = {
            let config = principal.config.read().await;
            (
                if sits_in {
                    Ok(sit_in_agent_config(&config, &principal.workspace_path))
                } else {
                    try_peer_child_agent_config(
                        &config,
                        &principal.workspace_path,
                        binding_role,
                        in_group,
                    )
                },
                config.preferred_model_id.clone(),
                config.governance.max_running_agents,
            )
        };
        self.executor
            .tooling()
            .agent_runs()
            .for_principal(&self.principal_id)
            .set_limit(max_running_agents);
        let mut current = live.current.lock().await;
        match agent_config {
            Ok(mut agent_config) => {
                // The name keys sessions, the registry, and the agent
                // DID; the role (ADR-087 D5) is what the prompt reads.
                agent_config.name = self.agent_name.clone();
                current.agent_config = agent_config;
            }
            Err(e) => tracing::warn!(
                principal = %self.principal_id,
                "cannot read a conversation or root role; this turn keeps the one it had: {e:#}"
            ),
        }
        // A catalog lookup, no network: the provider is rebuilt when the
        // pinned model changes or its catalog entry was edited.
        let request = peko_providers::resolver::ResolveRequest {
            agent_model: model.as_deref(),
            ..Default::default()
        };
        let choice = live.llm_resolver.resolve(request).await;
        let entry = choice.as_ref().ok().and_then(|c| entry_print(&c.config));
        if model != current.model || entry != current.entry {
            let choice = choice?;
            current.provider = live.llm_resolver.build_provider(&choice.config).await?;
            current.model = model;
            current.entry = entry;
        }
        Ok(self
            .executor
            .clone()
            .with_provider(Arc::clone(&current.provider))
            .with_agent_config(current.agent_config.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    /// Run one turn, waiting for a free run slot first (see the comment
    /// inside).
    async fn run_turn_waiting_for_a_slot(
        &self,
        executor: &SubagentExecutor,
        message: &str,
        session_id: &str,
        config: &ExecutionConfig,
        on_event: &AgenticEventSink,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<StreamingResumeOutcome> {
        // A message that arrives while every run slot is taken waits for
        // one: a person who wrote to a busy peko is answered late, not
        // refused. This turn holds no slot while it waits (its session's
        // own permit keeps a second turn off the session), so it cannot
        // hold up the runs it waits for. `Agent` spawns stay fail-fast.
        let slots = executor
            .tooling()
            .agent_runs()
            .for_principal(&self.principal_id);
        let mut waited = false;
        let outcome = loop {
            match &cancel {
                Some(stop) => tokio::select! {
                    () = slots.room() => {}
                    () = stop.cancelled() => anyhow::bail!("stopped while waiting for a free run"),
                },
                None => slots.room().await,
            }
            match executor
                .resume_streaming(
                    message,
                    session_id,
                    &self.parent_session_key,
                    config.clone(),
                    Arc::clone(on_event),
                    cancel.clone(),
                )
                .await
            {
                Err(e)
                    if matches!(
                        e.downcast_ref::<crate::agents::SpawnError>(),
                        Some(crate::agents::SpawnError::ConcurrentLimitExceeded { .. })
                    ) =>
                {
                    if !waited {
                        waited = true;
                        tracing::info!(
                            principal = %self.principal_id,
                            session = %session_id,
                            "every run slot is taken; this turn waits for one: {e}"
                        );
                    }
                }
                other => break other?,
            }
        };
        Ok(outcome)
    }

    async fn drive_turn(
        &self,
        session_id: &str,
        message: &str,
        media: Vec<crate::agents::subagent_executor::MediaInput>,
        on_event: AgenticEventSink,
        cancel: Option<tokio_util::sync::CancellationToken>,
        override_model: Option<String>,
        acting_for: peko_tools_core::ActingFor,
    ) -> Result<StreamingResumeOutcome> {
        // ADR-151 D7: nothing runs while the folder's person is signed out.
        crate::principal::paused::check()?;
        let conversation_channel = self.conversation_channel(session_id).await;
        let reviewed_channel = conversation_channel
            .as_deref()
            .and_then(peko_channel::ChannelId::parse);
        // ADR-155 D4: a turn sitting in on a conversation is no reply to
        // anyone: its final text is posted nowhere, so there is nothing to
        // review, and it runs the role of a task handed over.
        let sits_in =
            crate::principal::sit_in::session_channel(&self.principal_id.0, session_id).is_some();
        let binding_role = if sits_in {
            None
        } else if session_id == super::routers::root::round_session_id() {
            // A round is root's work in a session of its own.
            Some("root".to_string())
        } else {
            self.binding_role(conversation_channel.as_deref()).await
        };
        let in_group = !sits_in && self.in_group(conversation_channel.as_deref()).await;
        // ADR-078 D7: when the policy reviews replies, a reply to anyone
        // but the owner is held back from live streaming until reviewed.
        let gate = self.executor.tooling().dispatcher().policy_gate();
        let review_reply = !sits_in
            && !acting_for.is_owner()
            && gate.is_some()
            && self
                .executor
                .principal_workspace()
                .as_deref()
                .and_then(crate::security::policy::load)
                .is_some_and(|policy| policy.review_replies);
        let reviewed_stamp = acting_for.clone();
        // ADR-140: while this turn runs, the conversation shows that this
        // peko is answering, and in a word what it is doing.
        // A peko sitting in is not a member: the conversation is not shown
        // that it works, so nothing about its turn leaves this computer.
        let answering = conversation_channel.as_deref().and_then(|channel| {
            if sits_in {
                return None;
            }
            let board = self.channel_port.as_ref()?.answering()?;
            Some(Arc::new(board.begin(channel, &self.principal_id.0)))
        });
        let on_event: AgenticEventSink = match &answering {
            Some(turn) => {
                let turn = Arc::clone(turn);
                let inner = on_event;
                // ADR-161 D1: text shows as writing only when this turn's
                // final text is posted here.
                let phases = std::sync::Mutex::new(TurnPhases::new(final_text_posted()));
                Arc::new(move |event| {
                    if let Some(phase) = phases.lock().unwrap().see(&event) {
                        turn.phase(phase);
                    }
                    inner(event);
                })
            }
            None => on_event,
        };
        let sink = on_event;
        let on_event: AgenticEventSink = if review_reply {
            let inner = Arc::clone(&sink);
            Arc::new(move |event| {
                if !matches!(
                    event,
                    peko_engine::AgenticEvent::AssistantDelta { .. }
                        | peko_engine::AgenticEvent::AssistantText { .. }
                ) {
                    inner(event);
                }
            })
        } else {
            Arc::clone(&sink)
        };
        let config = ExecutionConfig {
            timeout_seconds: 0,
            model_override: override_model,
            // Peer ingress is a CONVERSATION, not a delegated task:
            // no subagent framing, the session's prior history is
            // loaded, and the peer-facing agent may itself delegate
            // using the same principal-wide run admission.
            conversation: true,
            conversation_channel,
            acting_for: Some(acting_for),
            media,
            final_text_unposted: !final_text_posted(),
            ..ExecutionConfig::default()
        };
        let executor = self
            .turn_executor(binding_role.as_deref(), in_group, sits_in)
            .await?;
        // ADR-143 D2, D7: the turn begins; `BeforeTurn` runs once, however
        // many model calls the turn then makes.
        // A public community turn is text-only (ADR-159): no hook runs for it.
        let hook_stamp = config
            .acting_for
            .clone()
            .filter(|stamp| !stamp.compartment.is_community());
        let peko = crate::principal::turn_hooks::turn_begins(
            &self.principal_id.0,
            hook_stamp.as_ref(),
            session_id,
            message,
        )
        .await;
        let outcome = self
            .run_turn_waiting_for_a_slot(
                &executor,
                message,
                session_id,
                &config,
                &on_event,
                cancel.clone(),
            )
            .await;
        // ADR-143 D8: the turn ended; `AfterTurn` runs in the background,
        // with the reply as posted (after the policy review below).
        let stopped = cancel
            .as_ref()
            .is_some_and(tokio_util::sync::CancellationToken::is_cancelled);
        let ended = |final_text: String, usage: Option<(usize, usize, usize)>| {
            crate::principal::turn_hooks::Outcome::Done {
                final_text,
                iterations: None,
                usage: usage.map(|(input, output, total)| {
                    serde_json::json!({"input": input, "output": output, "total": total})
                }),
                interrupted: stopped,
            }
        };
        let mut outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                crate::principal::turn_hooks::turn_ends(
                    peko,
                    hook_stamp,
                    session_id,
                    if stopped {
                        ended(String::new(), None)
                    } else {
                        crate::principal::turn_hooks::Outcome::Failed(format!("{error:#}"))
                    },
                );
                return Err(error);
            }
        };
        if let (true, Some(gate)) = (review_reply, gate) {
            // What the reviewer reads is what would be posted. A turn that
            // already said what it had to say ends with the no-reply
            // marker: nothing is posted, so there is nothing to review,
            // and a refusal line must not be posted in its place.
            let to_post = crate::principal::quiet_reply::postable(&outcome.final_text, in_group)
                .map(str::to_string);
            let verdict = match &to_post {
                Some(text) => {
                    gate.review_reply(&reviewed_stamp, &self.principal_id.0, text)
                        .await
                }
                None => crate::security::judge::Verdict::Allow,
            };
            if let crate::security::judge::Verdict::Deny(reason) = verdict {
                tracing::info!(
                    actor = %reviewed_stamp.actor,
                    "reply withheld by the owner's policy: {reason}"
                );
                // The withheld reply's suggested replies go with it
                // (ADR-093).
                if let Some(channel) = reviewed_channel.as_ref() {
                    crate::principal::reply_options::clear(channel, &self.principal_id);
                }
                // The peko is told why and writes the reply once more: a
                // reply that broke a rule in passing (a detail it should
                // not have mentioned) usually has a good answer in it.
                // `on_event` still holds the text back until it is reviewed.
                let rewritten = match self
                    .run_turn_waiting_for_a_slot(
                        &executor,
                        &withheld_note(&reason),
                        session_id,
                        &config,
                        &on_event,
                        cancel.clone(),
                    )
                    .await
                {
                    Ok(second) => {
                        outcome.token_usage = match (outcome.token_usage, second.token_usage) {
                            (Some(a), Some(b)) => Some((a.0 + b.0, a.1 + b.1, a.2 + b.2)),
                            (a, b) => a.or(b),
                        };
                        crate::principal::quiet_reply::postable(&second.final_text, in_group)
                            .map(str::to_string)
                    }
                    Err(e) => {
                        tracing::warn!("the rewrite of a withheld reply failed: {e:#}");
                        None
                    }
                };
                let allowed = match &rewritten {
                    Some(text) => !matches!(
                        gate.review_reply(&reviewed_stamp, &self.principal_id.0, text)
                            .await,
                        crate::security::judge::Verdict::Deny(_)
                    ),
                    None => false,
                };
                outcome.final_text = match rewritten {
                    Some(text) if allowed => text,
                    _ => {
                        // Refused twice: the person gets the fixed line.
                        // Whether the owner hears of it was the peko's to
                        // decide in the rewrite, from what its owner asked.
                        tracing::info!(
                            actor = %reviewed_stamp.actor,
                            "the rewritten reply was withheld too"
                        );
                        WITHHELD_REPLY.to_string()
                    }
                };
            }
            sink(peko_engine::AgenticEvent::AssistantText {
                run_id: outcome.run_id.clone(),
                text: outcome.final_text.clone(),
                sequence: 0,
                is_interstitial: false,
            });
        }
        crate::principal::turn_hooks::turn_ends(
            peko,
            hook_stamp,
            session_id,
            ended(outcome.final_text.clone(), outcome.token_usage),
        );
        Ok(outcome)
    }
}

/// What a turn is told when a person wrote and it wrote them nothing.
const UNANSWERED_NOTE: &str = "[runtime] The person in this conversation is waiting: you wrote \
    them nothing this turn, in a message or with `ChannelSend`. Whatever else you did (a note \
    to your owner, your own notes) they have not seen. Your next message is your reply to them, \
    exactly as they should read it. If writing nothing here is what your \
    owner told you to do, answer NO_REPLY again.";

/// What a person is told when a reply to them was withheld twice: the
/// runtime's notice (ADR-148), in its own voice, marked `reply_withheld`.
pub(crate) const WITHHELD_REPLY: &str = "A reply was withheld: the owner's rules don't allow it.";

/// What the peko is told when the reviewer withheld its reply (ADR-078
/// D7), before it writes the reply once more.
fn withheld_note(reason: &str) -> String {
    format!(
        "[runtime] The person has not been answered yet: your reply to their last message was \
         not sent. The policy reviewer withheld it: {}\n\
         Your next message is posted as the reply, exactly as written, and is reviewed again; if \
         it is withheld too, they are shown only the runtime's notice that a reply was withheld. Unless your \
         owner or your role says otherwise, write the reply again without what the reviewer \
         objected to, and without mentioning this note, the reviewer or the policy.\n\
         If your owner told you how to handle what you cannot answer or what goes wrong (tell \
         them at once, keep it for a later brief, only certain kinds, not at all), that \
         applies now, before you write it.",
        peko_tools_core::neutralize_runtime_tags(reason)
    )
}

tokio::task_local! {
    /// ADR-161 D1: whether the turn driven in this task posts its final
    /// text in its conversation. Unset: it does.
    static FINAL_TEXT_POSTED: bool;
}

/// Run `turn` knowing whether its final text is posted (ADR-161 D1): the
/// caller that decides to post it says so.
pub(crate) async fn with_final_text_posted<F: std::future::Future>(
    posted: bool,
    turn: F,
) -> F::Output {
    FINAL_TEXT_POSTED.scope(posted, turn).await
}

/// What [`with_final_text_posted`] said, `true` when nothing did.
pub(crate) fn final_text_posted() -> bool {
    FINAL_TEXT_POSTED.try_with(|posted| *posted).unwrap_or(true)
}

/// What a turn's events say the peko is doing, minding whether its text
/// will be posted (ADR-161 D1): reply text shows as writing only on a
/// turn whose final text is posted, only before any tool call of the same
/// step, and only once it is more than the start of `NO_REPLY`. Anything
/// else streamed reads as thinking.
pub(crate) struct TurnPhases {
    posts: bool,
    /// A tool call began in this step: what streams now is not the reply.
    called: bool,
    text: String,
}

impl TurnPhases {
    pub(crate) fn new(posts: bool) -> Self {
        Self {
            posts,
            called: false,
            text: String::new(),
        }
    }

    /// The phase `event` moves the turn to; `None` when it changes nothing.
    pub(crate) fn see(
        &mut self,
        event: &peko_engine::AgenticEvent,
    ) -> Option<peko_channel::AnsweringPhase> {
        use peko_channel::AnsweringPhase;
        use peko_engine::AgenticEvent;
        match event {
            // A retried reply starts over, as a new step does.
            AgenticEvent::IterationBoundary { .. } | AgenticEvent::Retry { .. } => {
                self.called = false;
                self.text.clear();
            }
            AgenticEvent::ToolCallDelta { .. } => self.called = true,
            AgenticEvent::AssistantDelta {
                text,
                is_interstitial,
                ..
            } => {
                if !self.posts || self.called || *is_interstitial {
                    return Some(AnsweringPhase::Thinking);
                }
                self.text.push_str(text);
                let said = self.text.trim();
                if said.is_empty() || crate::principal::quiet_reply::NO_REPLY.starts_with(said) {
                    return Some(AnsweringPhase::Thinking);
                }
            }
            _ => {}
        }
        answering_phase(event)
    }
}

/// What an event of a turn says the peko is doing (ADR-140 D2); `None`
/// for events that change nothing.
fn answering_phase(event: &peko_engine::AgenticEvent) -> Option<peko_channel::AnsweringPhase> {
    use peko_channel::AnsweringPhase;
    use peko_engine::AgenticEvent;
    match event {
        AgenticEvent::IterationBoundary { .. }
        | AgenticEvent::Thinking { .. }
        | AgenticEvent::ToolCallDelta { .. }
        | AgenticEvent::ToolEnd { .. } => Some(AnsweringPhase::Thinking),
        AgenticEvent::ToolStart { .. } => Some(AnsweringPhase::Working),
        AgenticEvent::AssistantDelta { .. } => Some(AnsweringPhase::Writing),
        _ => None,
    }
}

/// [`PeerTurnSurface`] over the principal's session metadata + channel
/// port (2026-09-07).
///
/// Installed on executors that can reach a peer-bound session from a
/// NON-ingress path — the root agent's `SubagentExecutor` (so the Agent
/// tool can target `/local-user`-style peer sessions) and the cron
/// cold-start builder. The lookup mirrors
/// [`PeerChildTurns::conversation_channel`] but additionally requires
/// the session to be STANDING and to have a DM channel: plain spawned
/// subagent sessions carry `peer_type: "principal"` + a `spawn_*` peer
/// id and must not be mistaken for peer-bound sessions.
pub(crate) struct PeerTurnSurfaceImpl {
    session_manager: Arc<RwLock<SessionManager>>,
    channel_port: Arc<dyn peko_channel::ChannelPort>,
    principal_id: peko_subject::PrincipalId,
}

impl PeerTurnSurfaceImpl {
    pub(crate) fn new(
        session_manager: Arc<RwLock<SessionManager>>,
        channel_port: Arc<dyn peko_channel::ChannelPort>,
        principal_id: peko_subject::PrincipalId,
    ) -> Self {
        Self {
            session_manager,
            channel_port,
            principal_id,
        }
    }
}

#[async_trait::async_trait]
impl crate::agents::subagent_executor::PeerTurnSurface for PeerTurnSurfaceImpl {
    async fn conversation_channel(&self, session_id: &str) -> Option<String> {
        let metas = self
            .session_manager
            .write()
            .await
            .list_all_sessions(false)
            .await
            .ok()?;
        let meta = metas
            .iter()
            .find(|m| m.session_id.to_string() == session_id)?;
        let channel = meta.channel_id.as_ref()?;
        let id = peko_channel::ChannelId::parse(channel)?;
        if self
            .channel_port
            .list_members(&id)
            .await
            .ok()?
            .contains(&ActorRef::from(&self.principal_id))
        {
            Some(channel.clone())
        } else {
            None
        }
    }

    async fn post_reply(&self, channel_id: &str, text: &str) {
        match peko_channel::ChannelId::parse(channel_id) {
            Some(channel) => {
                post_peer_dm_reply(&self.channel_port, &self.principal_id, &channel, text).await;
            }
            None => {
                tracing::warn!("peer turn delivery: unparseable channel id '{channel_id}'");
            }
        }
    }

    async fn in_group(&self, channel_id: &str) -> bool {
        let Some(channel) = peko_channel::ChannelId::parse(channel_id) else {
            return false;
        };
        matches!(
            self.channel_port.conversation_kind(&channel).await,
            Ok(peko_channel::ConversationKind::Group)
        )
    }
}

/// Prompt-section handler rendering the principal's peer sessions and
/// their DM channels into the `{{session_context}}` section
/// (2026-09-08).
///
/// The model can then address any peer directly — `Agent` with
/// `path="/user-bob"` or `ChannelSend` to the listed channel — instead
/// of guessing the `user-<id>` slug convention. Registered once on the
/// daemon-global core (per-principal state is resolved per invoke from
/// the hook context's workspace + principal id, like the workspace
/// `{{roles}}` / `{{skills}}` catalog handlers). Renders nothing when
/// the principal has no peer sessions yet.
///
/// The agent's OWN position in the session tree is rendered by the
/// sibling [`SelfPositionSessionContextHandler`] (ADR-052 D5), whose
/// output is aggregated above this handler's peer list by the hook
/// registry (higher priority first).
#[derive(Debug)]
pub(crate) struct PeersSessionContextHandler;

/// Resolve the principal's sessions directory from the hook context's
/// workspace path (`<workspace>` → principal name →
/// `PathResolver::principal_layout`). Shared by the two
/// `SessionContextBuild` handlers in this module and by the
/// `ChannelSend` tool's `via` attribution
/// (`tools::builtin::channel::channel_send`).
pub(crate) fn sessions_dir_for_workspace(workspace: &str) -> Option<std::path::PathBuf> {
    let name = std::path::Path::new(workspace)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())?;
    let sessions_dir = crate::common::paths::PathResolver::new()
        .principal_layout(&name)
        .local
        .root
        .join("sessions");
    sessions_dir.exists().then_some(sessions_dir)
}

/// Render the agent's own position in the session tree (ADR-052 D5 —
/// T2 agent context): its slug path plus a role line derived from
/// the session metadata. `None` when the session has no metadata in
/// the store (e.g. a bare unit-test run).
///
/// Role lines:
/// - trunk (`parent_session_id == None`) → "root session"; the trunk
///   carries no slug and is addressable as `/` from inside its own
///   tree (`peko_session::path`).
/// - standing peer child → the peer it serves.
/// - anything else → "spawned child session".
fn render_self_position(
    metas: &[peko_session::metadata::SessionMetadata],
    session_id: peko_session::id::SessionId,
    sits_in: bool,
) -> Option<String> {
    let meta = metas.iter().find(|m| m.session_id == session_id)?;
    if meta.parent_session_id.is_none() {
        return Some("your position: `sess:/` — root session (the principal's trunk)".to_string());
    }
    let path = peko_session::path::compute_path(metas, session_id);
    match crate::principal::conversation::binding(meta) {
        // ADR-155 D4: a sit-in session posts nothing; each of its turns
        // is told what reaches whom.
        Some(crate::principal::conversation::Conversation::Channel(_)) if sits_in => Some(format!(
            "your position: `{path}` — a session sitting in on a conversation you are not a \
             member of"
        )),
        // The channel is the context's `conversation channel:` line.
        Some(crate::principal::conversation::Conversation::Channel(_)) => Some(format!(
            "your position: `{path}` — conversation session\n{DELIVERY_FACTS}"
        )),
        None => Some(format!("your position: `{path}` — spawned child session")),
    }
}

/// How a conversation turn's words reach the conversation. A fact about
/// the runtime, so the runtime states it to every such turn: a peko
/// rewrites its conversation role for the job its owner gives it, and
/// two of three rewritten roles no longer said this (16 kept front desk
/// runs, 2026-12-07). What to say, and whether to say anything before
/// working, stays the role's.
pub(crate) const DELIVERY_FACTS: &str = "what reaches this conversation: the last message of \
     your turn, the one you write without a tool call; and anything you post while you work \
     with `ChannelSend` and no `to`, at once. Nothing else does: text you write beside a tool \
     call is shown to no one. A last message of exactly `NO_REPLY` posts nothing. A turn \
     another peko's post started says so, and posts only through `ChannelSend`. In a group, a \
     post starts a turn of yours only when it addresses you (a mention, a reply to your post, a \
     board item for you), or when a person wrote and you are the only peko there; the rest you \
     see at your next turn. Turns other pekos start are limited per hour and day: past the \
     limit their posts are held and delivered together, and a person's post always arrives.";

/// Prompt-section handler rendering the agent's OWN position in the
/// session tree into the `{{session_context}}` section (ADR-052 D5 —
/// T2 agent context, 2026-09-11).
///
/// Until now the section only listed OTHER peers' `/slug` paths (see
/// [`PeersSessionContextHandler`]); the agent had no rendering of
/// where it sits itself. The hook registry aggregates multiple
/// `SessionContextBuild` handlers by concatenating their text outputs,
/// and this handler's priority (110) keeps the self-position line
/// above the peer list. Renders nothing when the session id isn't in
/// the store or the workspace doesn't resolve.
#[derive(Debug)]
pub(crate) struct SelfPositionSessionContextHandler;

#[async_trait::async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for SelfPositionSessionContextHandler {
    fn section(&self) -> &'static str {
        "session_context"
    }

    fn priority(&self) -> i32 {
        // Above `PeersSessionContextHandler` (100): the aggregator
        // renders higher-priority providers first, so the
        // self-position line lands above the peer list.
        110
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        let session_id = peko_session::id::SessionId::parse(&input.session_id)?;
        let workspace = input.workspace.to_string_lossy().to_string();
        if workspace.is_empty() {
            return None;
        }
        let sessions_dir = sessions_dir_for_workspace(&workspace)?;
        let metas = peko_session::manager::SessionManager::new()
            .with_sessions_dir_internal(sessions_dir)
            .list_all_sessions(false)
            .await
            .unwrap_or_default();

        let sits_in =
            crate::principal::sit_in::session_channel(&input.principal_id, &input.session_id)
                .is_some();
        render_self_position(&metas, session_id, sits_in)
    }
}

#[async_trait::async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for PeersSessionContextHandler {
    fn section(&self) -> &'static str {
        "session_context"
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        let workspace = input.workspace.to_string_lossy().to_string();
        let principal_id = input.principal_id.clone();
        if workspace.is_empty() || principal_id.is_empty() {
            return None;
        }
        let port = input.channel_port.clone()?;
        let principal_id = peko_subject::PrincipalId(principal_id);

        // One actor, shortly: its name and address, then only what is
        // there (a Hub address, a registration beyond local-only, a
        // mention token): absent fields cost tokens every turn.
        let actor_line = |p: &peko_channel::ActorInfo| {
            let mut extra = Vec::new();
            if let Some(hub) = p.hub_address() {
                extra.push(hub);
            }
            if p.registration != peko_channel::Registration::LocalOnly {
                extra.push(p.registration.to_string());
            }
            if let Some(mention) = &p.mention {
                extra.push(format!("mention {mention}"));
            }
            let name = p.name.as_deref().unwrap_or("unnamed");
            if extra.is_empty() {
                format!("{name} {}", p.address)
            } else {
                format!("{name} {} ({})", p.address, extra.join(", "))
            }
        };
        let me = port.actor_info(&ActorRef::from(&principal_id)).await;
        let mut lines = vec![format!("you: {}", actor_line(&me))];
        // ADR-078 D4: only owner runs see the principal's other
        // conversations; any other run (or an unattributed render) sees
        // its own conversation alone.
        let stamp = input
            .acting_for
            .clone()
            .unwrap_or_else(peko_tools_core::ActingFor::unattributed);
        for channel in port
            .list_for_principal(&principal_id)
            .await
            .unwrap_or_default()
        {
            if !stamp.is_owner() && stamp.compartment.channel() != Some(channel.as_str()) {
                continue;
            }
            let roster = port.participants(&channel).await.unwrap_or_default();
            let names = roster
                .iter()
                .filter(|p| p.identity_key != me.identity_key)
                .map(&actor_line)
                .collect::<Vec<_>>()
                .join("; ");
            lines.push(format!("- `{channel}`: {names}"));
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!("your conversations and who is in them (Contacts resolves actors; ChannelRead shows current participants):\n{}",
            crate::tools::prompt_sections::render_capped_lines(&lines, 8192, "More contacts: use Contacts with action=list.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::config::{
        PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
        PrincipalRoutingConfig,
    };
    use peko_channel::ChannelPort;

    /// ADR-078 D4: the "known contacts and conversations" section shows
    /// a non-owner run only its own conversation; the owner sees all.
    #[tokio::test]
    async fn roster_section_shows_non_owner_runs_only_their_conversation() {
        use crate::tools::prompt_sections::{PromptSectionInput, PromptSectionProvider};
        let tmp = tempfile::tempdir().unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().into(),
                shared_dir: None,
            },
        ));
        let id = peko_subject::PrincipalId("prin_a".into());
        let guest = ActorRef::User("hub:guest".into());
        let friend = ActorRef::User("hub:friend".into());
        let guest_dm = port.ensure_dm(&id, &guest, "/guest").await.unwrap();
        let friend_dm = port.ensure_dm(&id, &friend, "/friend").await.unwrap();
        let render = |acting_for| {
            let port = port.clone();
            let id = id.clone();
            async move {
                PeersSessionContextHandler
                    .render(&PromptSectionInput {
                        principal_id: id.0.clone(),
                        workspace: "/workspace/a".into(),
                        session_id: String::new(),
                        channel_port: Some(port),
                        acting_for,
                        project_file: None,
                    })
                    .await
                    .unwrap()
            }
        };

        let guest_stamp = peko_tools_core::ActingFor {
            origin_actor: None,
            actor: "user:hub:guest".into(),
            name: None,
            trust: peko_tools_core::Trust::Untrusted,
            compartment: peko_tools_core::Compartment::Conversation {
                channel: guest_dm.as_str().into(),
            },
            origin: peko_tools_core::Origin::Ingress { channel: None },
            owner_request: false,
        };
        let out = render(Some(guest_stamp)).await;
        assert!(out.contains(guest_dm.as_str()), "{out}");
        assert!(!out.contains(friend_dm.as_str()), "{out}");
        assert!(!out.contains("user:hub:friend"), "{out}");

        let out = render(None).await;
        assert!(!out.contains(guest_dm.as_str()), "{out}");
        assert!(!out.contains(friend_dm.as_str()), "{out}");

        let out = render(Some(peko_tools_core::ActingFor::runtime())).await;
        assert!(out.contains(guest_dm.as_str()), "{out}");
        assert!(out.contains(friend_dm.as_str()), "{out}");
    }

    #[tokio::test]
    async fn resumed_group_surface_has_a_channel_and_no_invented_user() {
        use crate::agents::subagent_executor::PeerTurnSurface;
        let tmp = tempfile::tempdir().unwrap();
        let manager = Arc::new(RwLock::new(
            peko_session::SessionManager::new()
                .with_sessions_dir_internal(tmp.path().join("sessions")),
        ));
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().into(),
                shared_dir: None,
            },
        ));
        let id = peko_subject::PrincipalId("principal-key".into());
        let channel = peko_channel::ChannelId::for_group("eng");
        port.create(
            &id,
            peko_channel::CreateOpts::runtime("eng").with_id(channel),
        )
        .await
        .unwrap();
        let session =
            crate::principal::peer_children::ensure_group_child("root", "group:eng", &manager)
                .await
                .unwrap();
        let surface = PeerTurnSurfaceImpl::new(manager.clone(), port.clone(), id);
        assert_eq!(
            surface.conversation_channel(&session).await,
            Some("group:eng".into())
        );
        let outsider =
            PeerTurnSurfaceImpl::new(manager, port, peko_subject::PrincipalId("other".into()));
        assert_eq!(outsider.conversation_channel(&session).await, None);
    }

    /// A turn a finished background task started (a worker's result
    /// coming back, `daemon::completion_wake`) posts its reply through
    /// this surface. In a group that reply goes to the group; a reply
    /// that is only the "nothing to say" marker posts nothing.
    #[tokio::test]
    async fn a_wake_turns_reply_is_posted_in_the_group() {
        use crate::agents::subagent_executor::PeerTurnSurface;
        let tmp = tempfile::tempdir().unwrap();
        let manager = Arc::new(RwLock::new(
            peko_session::SessionManager::new()
                .with_sessions_dir_internal(tmp.path().join("sessions")),
        ));
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().into(),
                shared_dir: None,
            },
        ));
        let port: Arc<dyn ChannelPort> = store.clone();
        let id = peko_subject::PrincipalId("principal-key".into());
        let channel = peko_channel::ChannelId::for_group("eng");
        port.create(
            &id,
            peko_channel::CreateOpts::runtime("eng").with_id(channel.clone()),
        )
        .await
        .unwrap();
        let session =
            crate::principal::peer_children::ensure_group_child("root", "group:eng", &manager)
                .await
                .unwrap();
        let surface = PeerTurnSurfaceImpl::new(manager, port, id);
        let bound = surface
            .conversation_channel(&session)
            .await
            .expect("the group session names its group");

        surface
            .post_reply(&bound, "The report is in reports/receipts.md.")
            .await;
        surface.post_reply(&bound, "NO_REPLY").await;

        let events = store
            .peek(&channel, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        let posted: Vec<(String, String)> = events
            .iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { author, text, .. } => {
                    Some((author.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            posted,
            vec![(
                "principal:local:principal-key".to_string(),
                "The report is in reports/receipts.md.".to_string()
            )]
        );
    }

    /// ADR-078 D2: a conversation's ceiling is its least-trusted member
    /// other than the principal. A driver built by `build` alone (the
    /// channel-binding wake, completion wakes, cron origin turns) must
    /// read the roster too. Before, it had no channel port, so an
    /// owner-only group stamped untrusted and its reads of the
    /// principal's own notes went to the policy reviewer (peko-benchmark
    /// `docs/RESPONSIBILITY_MASTER_RERUN2_MIMO_2026-10-20.md`, pairs 3, 5).
    #[tokio::test(flavor = "multi_thread")]
    async fn built_turns_read_conversation_rosters_for_stamps() {
        use peko_channel::CreateOpts;
        use peko_tools_core::{Compartment, Trust};
        let tmp = tempfile::tempdir().unwrap();
        let (llm, _adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config("roster", PrincipalRoutingConfig::default()))
            .await
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            None,
            tooling,
        )
        .await
        .unwrap();
        let stamps = turns.executor.stamps().expect("build installs stamps");
        let ceiling = |channel: &peko_channel::ChannelId| Compartment::Conversation {
            channel: channel.as_str().into(),
        };

        let owner = ActorRef::User("test-owner".into());
        let review = port
            .create(&principal.id, CreateOpts::runtime("review"))
            .await
            .unwrap();
        port.invite(&review, &principal.id, &owner).await.unwrap();
        assert_eq!(stamps.ceiling(&ceiling(&review)).await, Trust::Owner);

        let mixed = port
            .create(&principal.id, CreateOpts::runtime("mixed"))
            .await
            .unwrap();
        port.invite(&mixed, &principal.id, &owner).await.unwrap();
        port.invite(
            &mixed,
            &principal.id,
            &ActorRef::User("hub:stranger".into()),
        )
        .await
        .unwrap();
        assert_eq!(stamps.ceiling(&ceiling(&mixed)).await, Trust::Untrusted);

        // ADR-100: only the owner's own turn in a room others share is an
        // owner request; their DM-like room, a guest's turn, and the
        // conversation's own wake are not.
        let origin = peko_tools_core::Origin::Ingress { channel: None };
        let owner_driver = stamps.owner_driver().await;
        let capped = stamps
            .enter(&owner_driver, ceiling(&mixed), origin.clone())
            .await;
        assert!(capped.owner_request);
        assert_eq!(capped.trust, Trust::Untrusted);
        assert_eq!(capped.actor, owner_driver.actor);
        let kept = stamps.derive(&capped, ceiling(&mixed)).await;
        assert!(
            kept.owner_request,
            "a run it spawns in the room is the same request"
        );
        let alone = stamps
            .enter(&owner_driver, ceiling(&review), origin.clone())
            .await;
        assert!(alone.is_owner() && !alone.owner_request);
        let stranger = ActorRef::User("hub:stranger".into());
        let guest = stamps.driver(&stranger, &stranger).await;
        let guest = stamps.enter(&guest, ceiling(&mixed), origin.clone()).await;
        assert!(!guest.owner_request);
        let wake = stamps
            .natural(ceiling(&mixed), peko_tools_core::Origin::Wake)
            .await;
        assert!(!wake.owner_request);
        // Re-entered elsewhere (a cron fire, another conversation), the
        // capped trust is all that carries over.
        let moved = stamps
            .enter(
                &crate::security::Driver::from(&capped),
                ceiling(&review),
                origin,
            )
            .await;
        assert!(!moved.owner_request);
    }

    /// A conversation turn's reply goes to its caller, which already has
    /// it. Before, every such run also pushed a completion event into the
    /// trunk's inbox and fired a wake. The wake failed, because the
    /// trunk is the driver's own caller ("cannot re-attach to session"),
    /// so the trunk read every reply again at its next turn.
    ///
    /// The turn's run creates an agent identity in the default data dir,
    /// so this test points `PEKO_HOME` at its tempdir and runs serially
    /// with the other tests that set it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn conversation_turns_deliver_no_completion_to_the_trunk() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config(
                "quiet-trunk",
                PrincipalRoutingConfig::default(),
            ))
            .await
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let inboxes = manager.shared_inbox_registry();
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(Arc::clone(&inboxes)),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(Arc::clone(&port)));

        let child = turns
            .ensure_child_ingress(&ActorRef::User("test-owner".into()))
            .await
            .unwrap()
            .child_id;
        adapter.queue_text("hello back");
        let stamp = turns
            .root_stamp(
                None,
                &child,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        let outcome = turns
            .drive_turn_streaming(&child, "hello", Arc::new(|_| {}), None, None, stamp)
            .await
            .unwrap();
        assert_eq!(outcome.final_text, "hello back");

        // Delivery runs on the executor's task after the waiter wakes;
        // give it time to land if it is going to.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let trunk_key = peko_session::inbox_key(&principal.id.0, &trunk_session_id());
        let queued = match inboxes.peek_inbox(&trunk_key).await {
            Some(inbox) => inbox.drain_all().await.len(),
            None => 0,
        };
        assert_eq!(queued, 0, "the trunk's inbox got the conversation reply");
    }

    /// ADR-143 D2: a turn runs its `BeforeTurn` and `AfterTurn` hooks once
    /// each, however many model calls and tool calls it makes.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn turn_hooks_run_once_per_turn_not_per_model_call() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config(
                "hooked-turns",
                PrincipalRoutingConfig::default(),
            ))
            .await
            .unwrap();
        crate::principal::turn_hooks::register(&principal);
        let log = tmp.path().join("hooks.log");
        let dir = principal.workspace_path.join("hooks/count");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("hook.toml"),
            "command = \"run.sh\"\nbinds = [{ point = \"BeforeTurn\" }, { point = \"AfterTurn\" }]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("run.sh"),
            format!(
                "#!/bin/sh\ncat >/dev/null\necho \"$PEKO_HOOK_POINT\" >> {}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(Arc::clone(&port)));
        let child = turns
            .ensure_child_ingress(&ActorRef::User("test-owner".into()))
            .await
            .unwrap()
            .child_id;
        // Three model calls: two tool calls, then the answer.
        adapter.queue_tool_call("c1", "Read", serde_json::json!({"file_path": "a.txt"}));
        adapter.queue_tool_call("c2", "Read", serde_json::json!({"file_path": "b.txt"}));
        adapter.queue_text("done");
        let stamp = turns
            .root_stamp(
                None,
                &child,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        let outcome = turns
            .drive_turn_streaming(&child, "go", Arc::new(|_| {}), None, None, stamp)
            .await
            .unwrap();
        assert_eq!(outcome.final_text, "done");
        // `AfterTurn` runs in the background.
        for _ in 0..50 {
            if std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .count()
                >= 2
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let lines: Vec<String> = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines, vec!["BeforeTurn", "AfterTurn"], "{lines:?}");
    }

    /// While a turn runs whose final text is posted nowhere, its session
    /// says so to the tools it calls; and a turn starts with nothing staged
    /// by an earlier one.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_turn_says_whether_its_final_text_is_posted() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config(
                "unposted-turns",
                PrincipalRoutingConfig::default(),
            ))
            .await
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(Arc::clone(&port)));
        let ingress = turns
            .ensure_child_ingress(&ActorRef::User("test-owner".into()))
            .await
            .unwrap();
        let (child, channel) = (ingress.child_id, ingress.dm_channel.unwrap());
        for posted in [true, false] {
            crate::principal::reply_options::stage(
                port.as_ref(),
                &channel,
                &principal.id,
                vec!["A".into(), "B".into()],
            )
            .await;
            adapter.queue_text("done");
            let said = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (seen, session) = (Arc::clone(&said), child.clone());
            let stamp = turns
                .root_stamp(
                    None,
                    &child,
                    peko_tools_core::Origin::Ingress { channel: None },
                )
                .await;
            let turn = turns.drive_conversation_turn(
                Some((&port, &channel)),
                &child,
                "go",
                Vec::new(),
                Arc::new(move |_| {
                    seen.lock()
                        .unwrap()
                        .push(crate::agents::unposted_turns::is_unposted(&session));
                }),
                None,
                None,
                stamp,
            );
            with_final_text_posted(posted, turn).await.unwrap();
            let said = said.lock().unwrap().clone();
            assert!(!said.is_empty());
            assert!(said.iter().all(|unposted| *unposted != posted), "{said:?}");
            let staged =
                crate::principal::reply_options::take(port.as_ref(), &channel, &principal.id).await;
            assert!(staged.options.is_empty(), "{staged:?}");
        }
    }

    /// ADR-141 D8: a visitor whose budget is spent gets no model call.
    /// Their conversation parks until the period starts again, they are
    /// told so once in it, the owner is asked, and the owner's yes lets
    /// the conversation go on.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_visitor_with_a_spent_budget_waits_and_the_owner_is_asked() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = Arc::new(
            crate::principal::PrincipalManager::with_path_resolver(
                crate::common::paths::PathResolver::with_dirs(
                    tmp.path().join("config"),
                    tmp.path().join("data"),
                    tmp.path().join("cache"),
                ),
                Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm.clone()),
        );
        let principal = manager
            .create(test_config("shop", PrincipalRoutingConfig::default()))
            .await
            .unwrap();
        std::fs::write(
            principal.workspace_path.join("ACCESS.toml"),
            "version = 2\n[visitors]\nbudget = \"0.50/day\"\n",
        )
        .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(Arc::clone(&port)))
        .with_usage_log(Some(Arc::clone(manager.usage_log())));

        let ingress = turns
            .ensure_child_ingress(&ActorRef::Visitor("+15550100".into()))
            .await
            .unwrap();
        let child = ingress.child_id;
        let stamp = turns
            .root_stamp(
                None,
                &child,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        assert!(stamp.is_untrusted(), "{stamp:?}");
        // They already spent more than the budget today.
        manager.usage_log().append(&crate::usage::UsageLine {
            v: crate::usage::LINE_VERSION,
            at: chrono::Utc::now(),
            peko: principal.id.0.clone(),
            model: "mock".into(),
            usage: peko_message::TokenUsage::default(),
            cost: Some(0.75),
            acting_for: Some(serde_json::json!({"actor": stamp.actor, "trust": "untrusted"})),
        });
        adapter.queue_text("this answer must not be asked for");

        let outcome = turns
            .drive_turn_streaming(
                &child,
                "what are your hours?",
                Arc::new(|_| {}),
                None,
                None,
                stamp.clone(),
            )
            .await;
        let Err(err) = outcome else {
            panic!("the turn is refused before its model call");
        };
        assert!(err.to_string().contains("visitor budget spent"), "{err:#}");
        let run = principal
            .parking
            .get(&child)
            .expect("the conversation waits");
        assert_eq!(run.kind, crate::common::disruption::VISITOR_BUDGET);
        assert_eq!(run.actor.as_deref(), Some(stamp.actor.as_str()));
        assert!(run.next_attempt_at > chrono::Utc::now());

        // The visitor is told once, in their conversation.
        let channel = ingress.dm_channel.expect("a DM");
        let posts = serde_json::to_string(
            &port
                .peek(&channel, &peko_channel::Checkpoint::zero())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            posts
                .matches("has used what it may spend on this conversation")
                .count(),
            1
        );

        // The owner is asked; approving lets the conversation go on now.
        let requests =
            crate::principal::policy_gate::pending_requests_for_owner(&manager, &principal, None)
                .await;
        let request = requests
            .iter()
            .find(|r| {
                crate::principal::policy_gate::request_kind(r).as_deref() == Some("visitor_budget")
            })
            .expect("a visitor_budget request");
        assert!(crate::principal::policy_gate::request_summary(request).contains("$0.50 a day"));
        let reply = crate::principal::policy_gate::decide_request(
            &manager,
            &principal,
            &request.id,
            crate::principal::policy_gate::Decision::Approve { always: false },
        )
        .await
        .unwrap();
        assert!(reply.contains("may spend $0.50 more this day"), "{reply}");
        assert!(principal.parking.get(&child).unwrap().next_attempt_at <= chrono::Utc::now());
        let gate = turns
            .budget_gate(&stamp)
            .expect("a visitor's turn has a gate");
        assert!(gate.admit().is_ok(), "the owner's yes leaves room");
    }

    /// ADR-088 D4: attached media reach a model whose spec takes that
    /// kind as media blocks; for any other kind the turn says the model
    /// cannot take it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn attached_media_reach_only_models_that_take_them() {
        use peko_message::ContentBlock;
        use peko_providers::spec::ModelSpec;
        let kinds = |m: &peko_message::LlmMessage| -> Vec<&'static str> {
            m.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Image { .. } => Some("image"),
                    ContentBlock::Audio { .. } => Some("audio"),
                    ContentBlock::Video { .. } => Some("video"),
                    _ => None,
                })
                .collect()
        };

        let omni = ModelSpec {
            audio_input: true,
            video_input: true,
            ..ModelSpec::frontier_chat()
        };
        let all = media_turn_request(Some(omni)).await;
        assert_eq!(kinds(&all), vec!["image", "audio", "video"]);
        assert!(!text_of(&all).contains("cannot take"));

        let vision = media_turn_request(Some(ModelSpec::frontier_chat())).await;
        assert_eq!(kinds(&vision), vec!["image"]);
        assert!(text_of(&vision).contains("cannot take audio or video"));

        let unknown = media_turn_request(None).await;
        assert!(kinds(&unknown).is_empty());
        assert!(text_of(&unknown).starts_with("look"));
        assert!(text_of(&unknown).contains("cannot take images, audio or video"));
    }

    /// An edit to the peko's model entry (here its effort) reaches the
    /// conversation's next turn without a restart; before, only a
    /// switch to another model id rebuilt the provider.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_edited_model_entry_reaches_the_next_turn() {
        use peko_provider_api::ThinkingEffort;
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, _adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config("editor", PrincipalRoutingConfig::default()))
            .await
            .unwrap();
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            crate::tools::runtime::ToolingRuntime::standalone(),
        )
        .await
        .unwrap();
        let effort = |executor: &SubagentExecutor| {
            executor
                .provider_for_cost_estimate()
                .map(|p| p.thinking_effort())
        };
        let before = turns.turn_executor(None, false, false).await.unwrap();
        assert_eq!(effort(&before), Some(ThinkingEffort::None));

        let mut entry = llm.catalog().get("mock").await.unwrap();
        entry.effort = Some(ThinkingEffort::High);
        llm.catalog().upsert(entry).await.unwrap();
        let after = turns.turn_executor(None, false, false).await.unwrap();
        assert_eq!(effort(&after), Some(ThinkingEffort::High));
        // Unchanged, the provider is kept.
        let again = turns.turn_executor(None, false, false).await.unwrap();
        assert!(Arc::ptr_eq(
            again.provider_for_cost_estimate().unwrap(),
            after.provider_for_cost_estimate().unwrap()
        ));
    }

    /// A per-message model is a catalog id, resolved to that entry's own
    /// provider. Before, it was sent to the peko's provider as a wire
    /// model name (MiMo: "Unsupported model mimo-priced").
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_per_message_model_resolves_through_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, _adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config("picker", PrincipalRoutingConfig::default()))
            .await
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(port));
        let child = turns
            .ensure_child_ingress(&ActorRef::User("test-owner".into()))
            .await
            .unwrap()
            .child_id;
        let stamp = turns
            .root_stamp(
                None,
                &child,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        let err = turns
            .drive_turn_streaming(
                &child,
                "hi",
                Arc::new(|_| {}),
                None,
                Some("no-such-model".into()),
                stamp,
            )
            .await
            .expect_err("an unknown catalog id fails the turn");
        assert!(
            format!("{err:#}").contains("model 'no-such-model' is not available"),
            "got {err:#}"
        );
    }

    fn text_of(message: &peko_message::LlmMessage) -> String {
        message
            .content
            .iter()
            .filter_map(|b| match b {
                peko_message::ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Drive one conversation turn carrying an image, audio, and video
    /// on a model with `spec`; return the user message it was sent.
    async fn media_turn_request(
        spec: Option<peko_providers::spec::ModelSpec>,
    ) -> peko_message::LlmMessage {
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        if spec.is_some() {
            let mut model = llm.catalog().get("mock").await.unwrap();
            model.spec = spec;
            llm.catalog().upsert(model).await.unwrap();
        }
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        )
        .with_resolver(llm.clone());
        let principal = manager
            .create(test_config("seer", PrincipalRoutingConfig::default()))
            .await
            .unwrap();
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let turns = PeerChildTurns::build(
            &principal,
            &llm,
            Arc::new(Observability::new("test")),
            Some(manager.shared_inbox_registry()),
            tooling,
        )
        .await
        .unwrap()
        .with_channel_port(Some(port));
        let child = turns
            .ensure_child_ingress(&ActorRef::User("test-owner".into()))
            .await
            .unwrap()
            .child_id;
        use crate::agents::subagent_executor::{MediaInput, MediaKind};
        let file = |name: &str, bytes: &[u8]| {
            let path = tmp.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let media = vec![
            MediaInput {
                path: file("photo.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
                mime: "image/png".into(),
                kind: MediaKind::Image,
            },
            MediaInput {
                path: file("voice.wav", b"RIFF\x24\0\0\0WAVEfmt "),
                mime: "audio/wav".into(),
                kind: MediaKind::Audio,
            },
            MediaInput {
                path: file("clip.mp4", b"\0\0\0\x18ftypmp42"),
                mime: "video/mp4".into(),
                kind: MediaKind::Video,
            },
        ];
        adapter.queue_text("a photo");
        let stamp = turns
            .root_stamp(
                None,
                &child,
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        turns
            .drive_turn_streaming_with_media(
                &child,
                "look",
                media,
                Arc::new(|_| {}),
                None,
                None,
                stamp,
            )
            .await
            .unwrap();
        adapter
            .recorded_requests()
            .last()
            .unwrap()
            .messages
            .iter()
            .rev()
            // The turn's message, not the runtime-context tail.
            .find(|m| m.role == peko_message::MessageRole::User && text_of(m).starts_with("look"))
            .unwrap()
            .clone()
    }

    /// Minimal principal config for persona tests — everything
    /// defaulted except `name` and `routing`.
    fn test_config(name: &str, routing: PrincipalRoutingConfig) -> PrincipalConfig {
        PrincipalConfig {
            actor_key: None,
            name: name.to_string(),
            id: None,
            did: None,
            owner: ActorRef::User("test-owner".into()),
            identity: PrincipalIdentityConfig::default(),
            intent: PrincipalIntentConfig::default(),
            governance: PrincipalGovernanceConfig::default(),
            routing,
            exposure: peko_auth::Exposure::Private,
            status: None,
            boot_state: None,
            permissions: vec![],
            preferred_model_id: Some("mock".to_string()),
            quota: None,
            bootstrap: None,
        }
    }

    /// Persona: a workspace `roles/root.md` prompt body lands on the
    /// child agent config's `prompt`.
    #[test]
    fn persona_comes_from_workspace_root_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::create_dir_all(&roles_dir).unwrap();
        std::fs::write(
            roles_dir.join("root.md"),
            "---\ndescription: \"Persona fixture\"\n---\n\nYou are PERSONA_MARKER, the principal's voice.\n",
        )
        .unwrap();

        let config = test_config("persona-test", PrincipalRoutingConfig::default());
        let agent_config = peer_child_agent_config(&config, tmp.path());
        assert_eq!(agent_config.name, "root");
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("PERSONA_MARKER"),
            "child agent config must carry the principal's root prompt body; got: {prompt}"
        );
    }

    /// Persona: with no workspace `root.md` and no `root_prompt`
    /// override, resolution FAILS loudly (ADR-064 follow-up: authored
    /// prompts are a default start, not a hidden default value —
    /// `manager.create` and the boot pass stamp `roles/root.md`).
    #[test]
    #[should_panic(expected = "No root role prompt found")]
    fn persona_without_root_role_file_fails_loudly() {
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config("persona-test", PrincipalRoutingConfig::default());
        let _ = peer_child_agent_config(&config, tmp.path());
    }

    /// Persona: an explicit `routing.root_prompt` file wins over both
    /// the workspace file and the compiled-in default.
    #[test]
    fn persona_explicit_override_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let override_path = tmp.path().join("custom.md");
        std::fs::write(
            &override_path,
            "---\ndescription: \"Override\"\n---\n\nOVERRIDE_MARKER persona.\n",
        )
        .unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::create_dir_all(&roles_dir).unwrap();
        std::fs::write(roles_dir.join("root.md"), "workspace persona\n").unwrap();

        let config = test_config(
            "persona-test",
            PrincipalRoutingConfig {
                root_prompt: Some(override_path),
                ..Default::default()
            },
        );
        let agent_config = peer_child_agent_config(&config, tmp.path());
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("OVERRIDE_MARKER"),
            "explicit root_prompt override must win; got: {prompt}"
        );
    }

    // ─── ADR-052 D3: opt-in T1 role via `routing.peer_agent` ───

    /// `peer_agent` set + role file present → the child config's
    /// prompt is the role body and its `role` is that role (ADR-087
    /// D5); its `name` stays root's, the identity key.
    #[test]
    fn peer_agent_role_body_replaces_persona_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::create_dir_all(&roles_dir).unwrap();
        std::fs::write(
            roles_dir.join("channel-comm.md"),
            "---\ndescription: \"Channel voice\"\n---\n\nYou are CHANNEL_ROLE_MARKER, the peer-facing voice.\n",
        )
        .unwrap();
        std::fs::write(roles_dir.join("root.md"), "PERSONA_MARKER persona\n").unwrap();

        let config = test_config(
            "persona-test",
            PrincipalRoutingConfig {
                peer_agent: Some("channel-comm".to_string()),
                ..Default::default()
            },
        );
        let agent_config = peer_child_agent_config(&config, tmp.path());
        assert_eq!(agent_config.role.as_deref(), Some("channel-comm"));
        assert_eq!(agent_config.name, "root", "the identity key stays root");
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("CHANNEL_ROLE_MARKER"),
            "peer_agent role body must replace the persona prompt; got: {prompt}"
        );
        assert!(
            !prompt.contains("PERSONA_MARKER"),
            "root persona body must not leak into a role-bound turn; got: {prompt}"
        );
    }

    /// Directory layout (`roles/<name>/ROLE.md`) resolves too —
    /// same lookup order as the Agent tool.
    #[test]
    fn peer_agent_role_resolves_directory_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let roles_dir = tmp.path().join("roles");
        let role_dir = roles_dir.join("channel-comm");
        std::fs::create_dir_all(&role_dir).unwrap();
        std::fs::write(role_dir.join("ROLE.md"), "DIR_LAYOUT_ROLE_MARKER\n").unwrap();
        // The trunk's root role must exist (no render-time fallback).
        std::fs::write(roles_dir.join("root.md"), "ROOT_PERSONA\n").unwrap();

        let config = test_config(
            "persona-test",
            PrincipalRoutingConfig {
                peer_agent: Some("channel-comm".to_string()),
                ..Default::default()
            },
        );
        let agent_config = peer_child_agent_config(&config, tmp.path());
        assert_eq!(
            agent_config.role.as_deref(),
            Some("channel-comm"),
            "not the file stem `ROLE`"
        );
        assert_eq!(agent_config.name, "root");
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("DIR_LAYOUT_ROLE_MARKER"),
            "directory-layout role file must resolve; got: {prompt}"
        );
    }

    /// `peer_agent` set + role file MISSING → warn + fall back to the
    /// root persona; peer ingress must never break on a bad value.
    #[test]
    fn peer_agent_missing_role_falls_back_to_root_persona() {
        let tmp = tempfile::tempdir().unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::create_dir_all(&roles_dir).unwrap();
        std::fs::write(roles_dir.join("root.md"), "PERSONA_MARKER persona\n").unwrap();

        let config = test_config(
            "persona-test",
            PrincipalRoutingConfig {
                peer_agent: Some("does-not-exist".to_string()),
                ..Default::default()
            },
        );
        let agent_config = peer_child_agent_config(&config, tmp.path());
        assert_eq!(agent_config.name, "root");
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("PERSONA_MARKER"),
            "unresolvable peer_agent must fall back to the root persona; got: {prompt}"
        );
    }

    /// `peer_agent: None` → today's persona inheritance, unchanged.
    #[test]
    fn peer_agent_none_inherits_root_persona() {
        let tmp = tempfile::tempdir().unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::create_dir_all(&roles_dir).unwrap();
        std::fs::write(roles_dir.join("root.md"), "PERSONA_MARKER persona\n").unwrap();
        std::fs::write(roles_dir.join("channel-comm.md"), "role body\n").unwrap();

        let config = test_config(
            "persona-test",
            PrincipalRoutingConfig {
                peer_agent: None,
                ..Default::default()
            },
        );
        let agent_config = peer_child_agent_config(&config, tmp.path());
        let prompt = agent_config.prompt.expect("persona prompt must be set");
        assert!(
            prompt.contains("PERSONA_MARKER"),
            "peer_agent None must inherit the root persona; got: {prompt}"
        );
    }

    // ─── ADR-087: the conversation role, chosen per binding ───

    /// A workspace with the root role, the seeded conversation role, and
    /// two task roles.
    fn roles_fixture() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        crate::principal::genesis::seed_default_roles(tmp.path()).unwrap();
        let roles_dir = tmp.path().join("roles");
        std::fs::write(roles_dir.join("support.md"), "SUPPORT_ROLE_MARKER\n").unwrap();
        std::fs::write(roles_dir.join("comms.md"), "COMMS_ROLE_MARKER\n").unwrap();
        tmp
    }

    fn resolved(config: &PrincipalConfig, ws: &std::path::Path, role: Option<&str>) -> AgentConfig {
        try_peer_child_agent_config(config, ws, role, false).unwrap()
    }

    /// D3: with nothing named, conversations run the seeded
    /// `conversation` role, not the root role.
    #[test]
    fn conversations_default_to_the_conversation_role() {
        let tmp = roles_fixture();
        let config = test_config("role-test", PrincipalRoutingConfig::default());
        let agent_config = resolved(&config, tmp.path(), None);
        assert_eq!(agent_config.role.as_deref(), Some(CONVERSATION_ROLE));
        assert_eq!(agent_config.name, "root");
        let prompt = agent_config.prompt.unwrap();
        assert!(prompt.contains("talking in one conversation"), "{prompt}");
        assert!(!prompt.contains("trunk session"), "{prompt}");
    }

    /// D4: binding role → `routing.peer_agent` → `conversation`; a
    /// named role that does not resolve falls to the next step.
    #[test]
    fn a_binding_role_wins_and_bad_names_fall_through() {
        let tmp = roles_fixture();
        let with_peer_agent = test_config(
            "role-test",
            PrincipalRoutingConfig {
                peer_agent: Some("comms".to_string()),
                ..Default::default()
            },
        );
        let pick = |config: &PrincipalConfig, role| {
            resolved(config, tmp.path(), role)
                .role
                .expect("a named role resolved")
        };
        assert_eq!(pick(&with_peer_agent, Some("support")), "support");
        assert_eq!(pick(&with_peer_agent, None), "comms");
        assert_eq!(pick(&with_peer_agent, Some("missing")), "comms");
        let plain = test_config("role-test", PrincipalRoutingConfig::default());
        assert_eq!(pick(&plain, Some("missing")), CONVERSATION_ROLE);
        assert_eq!(pick(&plain, Some("  ")), CONVERSATION_ROLE);
        let support = resolved(&plain, tmp.path(), Some("support"));
        assert!(support.prompt.unwrap().contains("SUPPORT_ROLE_MARKER"));
    }

    /// In a group the default is the seeded `group` role; a named role
    /// still wins, and without the file the conversation role runs.
    #[test]
    fn group_turns_default_to_the_group_role() {
        let tmp = roles_fixture();
        let plain = test_config("role-test", PrincipalRoutingConfig::default());
        let pick = |config: &PrincipalConfig, role| {
            try_peer_child_agent_config(config, tmp.path(), role, true)
                .unwrap()
                .role
                .expect("a named role resolved")
        };
        assert_eq!(pick(&plain, None), crate::principal::genesis::GROUP_ROLE);
        assert_eq!(pick(&plain, Some("support")), "support");
        let with_peer_agent = test_config(
            "role-test",
            PrincipalRoutingConfig {
                peer_agent: Some("comms".to_string()),
                ..Default::default()
            },
        );
        assert_eq!(pick(&with_peer_agent, None), "comms");
        // A direct message never takes it.
        assert_eq!(
            resolved(&plain, tmp.path(), None).role.as_deref(),
            Some(CONVERSATION_ROLE)
        );
        std::fs::remove_file(tmp.path().join("roles").join("group.md")).unwrap();
        assert_eq!(pick(&plain, None), CONVERSATION_ROLE);
    }

    /// The bundle reads the role from the session's channel binding.
    #[tokio::test]
    async fn binding_role_is_read_from_the_conversation_channel() {
        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let turns = bare_turns(
            manager,
            Some(Arc::clone(&port)),
            None,
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        );
        let ingress = turns
            .ensure_child_ingress(&ActorRef::User("alice".into()))
            .await
            .unwrap();
        let dm = ingress.dm_channel.unwrap();
        let channel = turns.conversation_channel(&ingress.child_id).await;
        assert_eq!(turns.binding_role(channel.as_deref()).await, None);
        port.set_role(&dm, &turns.principal_id, Some("support".into()))
            .await
            .unwrap();
        assert_eq!(
            turns.binding_role(channel.as_deref()).await.as_deref(),
            Some("support")
        );
        assert_eq!(turns.binding_role(None).await, None);
    }

    // ─── Phase 10: DM channel provisioning on ensure_child_ingress ───

    /// Build a minimal `PeerChildTurns` directly (struct literal —
    /// `build` needs a full `Principal` + resolver, none of which the
    /// provisioning path touches). The executor is never driven here.
    fn bare_turns(
        session_manager: Arc<RwLock<SessionManager>>,
        channel_port: Option<Arc<dyn peko_channel::ChannelPort>>,
        hook: Option<PeerDmSubscriberHook>,
        dm_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    ) -> PeerChildTurns {
        let principal_id = peko_subject::PrincipalId("prin_self".to_string());
        let executor = SubagentExecutor::new(
            Arc::clone(&session_manager),
            "root",
            principal_id.clone(),
            crate::tools::runtime::ToolingRuntime::standalone(),
        );
        PeerChildTurns {
            executor,
            session_manager,
            parent_session_key: trunk_session_id(),
            agent_name: "root".to_string(),
            principal_id,
            channel_port,
            dm_subscriber_hook: hook,
            dm_lock,
            trust: None,
            idle_detector: None,
            live: None,
            usage_log: None,
        }
    }

    /// Only turns a person started mark the principal active: cron
    /// turns and completion wakes leave the idle window alone.
    /// ADR-161 D1: text shows as writing only when it will be posted
    /// here, before any tool call of its step, and once it is more than
    /// the start of `NO_REPLY`.
    #[test]
    fn only_text_that_will_be_posted_reads_as_writing() {
        use peko_channel::AnsweringPhase::{Thinking, Working, Writing};
        use peko_engine::AgenticEvent;
        let delta = |text: &str, is_interstitial: bool| AgenticEvent::AssistantDelta {
            run_id: "r".into(),
            text: text.into(),
            sequence: 0,
            is_interstitial,
        };
        let call = AgenticEvent::ToolCallDelta {
            run_id: "r".into(),
            tool_call_id: "index-1".into(),
            name: None,
            arguments_delta: None,
            is_final: false,
        };
        let step = AgenticEvent::IterationBoundary {
            run_id: "r".into(),
            iteration: 2,
        };

        let mut posted = TurnPhases::new(true);
        assert_eq!(posted.see(&delta("NO_", false)), Some(Thinking));
        assert_eq!(posted.see(&delta("REPLY", false)), Some(Thinking));
        assert_eq!(posted.see(&step), Some(Thinking));
        assert_eq!(posted.see(&delta("Sure, ", false)), Some(Writing));
        // A tool call after it: what streamed was not the reply.
        assert_eq!(posted.see(&call), Some(Thinking));
        assert_eq!(posted.see(&delta("more", false)), Some(Thinking));
        assert_eq!(
            posted.see(&AgenticEvent::ToolStart {
                run_id: "r".into(),
                tool_id: "t".into(),
                name: "ChannelSend".into(),
                params: serde_json::json!({}),
            }),
            Some(Working)
        );
        assert_eq!(posted.see(&delta("later", true)), Some(Thinking));
        assert_eq!(posted.see(&step), Some(Thinking));
        assert_eq!(posted.see(&delta("Done.", false)), Some(Writing));

        // A reply retried after its connection broke starts over: what it
        // had written, or called, says nothing about the new one.
        let retry = AgenticEvent::Retry {
            run_id: "r".into(),
            iteration: 2,
            attempt: 0,
            max_attempts: 3,
            retry_after: None,
            delay: std::time::Duration::ZERO,
            reason: "connection reset".into(),
        };
        assert_eq!(posted.see(&retry), None);
        assert_eq!(posted.see(&delta("NO_REPLY", false)), Some(Thinking));
        assert_eq!(posted.see(&call), Some(Thinking));
        assert_eq!(posted.see(&retry), None);
        assert_eq!(posted.see(&delta("Sure", false)), Some(Writing));

        // A turn whose final text is not posted never writes.
        let mut private = TurnPhases::new(false);
        assert_eq!(private.see(&delta("Thinking aloud", false)), Some(Thinking));
    }

    /// ADR-140 D2: a turn's events say thinking, working or writing, and
    /// nothing finer.
    #[test]
    fn a_turns_events_map_to_three_phases() {
        use peko_channel::AnsweringPhase;
        use peko_engine::AgenticEvent;
        let run_id = "run-1".to_string();
        assert_eq!(
            answering_phase(&AgenticEvent::AssistantDelta {
                run_id: run_id.clone(),
                text: "Hi".into(),
                sequence: 0,
                is_interstitial: false,
            }),
            Some(AnsweringPhase::Writing)
        );
        assert_eq!(
            answering_phase(&AgenticEvent::IterationBoundary {
                run_id: run_id.clone(),
                iteration: 2
            }),
            Some(AnsweringPhase::Thinking)
        );
        assert_eq!(
            answering_phase(&AgenticEvent::ToolStart {
                run_id: run_id.clone(),
                tool_id: "t1".into(),
                name: "Bash".into(),
                params: serde_json::json!({}),
            }),
            Some(AnsweringPhase::Working)
        );
        // The finished text changes nothing: the turn is ending.
        assert_eq!(
            answering_phase(&AgenticEvent::AssistantText {
                run_id,
                text: "Hi".into(),
                sequence: 0,
                is_interstitial: false,
            }),
            None
        );
    }

    #[tokio::test]
    async fn only_ingress_turns_count_as_activity() {
        let (_dir, session_manager, _store) = dm_fixture().await;
        let detector = Arc::new(peko_cron::IdleDetector::new());
        let turns = bare_turns(session_manager, None, None, None)
            .with_idle_detector(Some(Arc::clone(&detector)));
        let start = detector.last_activity("prin_self").await;
        let stamp = |origin| peko_tools_core::ActingFor {
            origin,
            ..peko_tools_core::ActingFor::runtime()
        };

        for origin in [
            peko_tools_core::Origin::Cron {
                job_id: "keepalive".into(),
            },
            peko_tools_core::Origin::Wake,
            peko_tools_core::Origin::Runtime,
        ] {
            turns.note_activity(&stamp(origin)).await;
        }
        assert_eq!(detector.last_activity("prin_self").await, start);

        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        turns
            .note_activity(&stamp(peko_tools_core::Origin::Ingress { channel: None }))
            .await;
        assert!(detector.last_activity("prin_self").await > start);
    }

    async fn dm_fixture() -> (
        tempfile::TempDir,
        Arc<RwLock<SessionManager>>,
        Arc<peko_channel::ChannelStore>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let manager = SessionManager::new().with_sessions_dir_internal(dir.path().join("sessions"));
        let store = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: dir.path().join("runtime"),
                shared_dir: None,
            },
        ));
        (dir, Arc::new(RwLock::new(manager)), store)
    }

    /// ADR-086: another peko opened the DM (which makes both pekos
    /// members); this peko's first ingress for it still starts its
    /// subscriber, or the other's posts never bring its keepalive forward.
    #[tokio::test]
    async fn the_second_peko_in_a_dm_the_first_opened_gets_its_subscriber() {
        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let hook_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook_calls2 = Arc::clone(&hook_calls);
        let hook: PeerDmSubscriberHook = Arc::new(move |principal, channel| {
            hook_calls2.lock().unwrap().push((principal, channel));
        });
        let turns = bare_turns(
            manager,
            Some(port),
            Some(hook),
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        );
        let other = peko_subject::PrincipalId("prin_lead".into());
        let opened = store
            .ensure_dm(
                &other,
                &ActorRef::from(&turns.principal_id),
                "/principal-me",
            )
            .await
            .unwrap();
        assert!(store
            .list_for_principal(&turns.principal_id)
            .await
            .unwrap()
            .contains(&opened));
        turns
            .ensure_child_ingress(&ActorRef::from(&other))
            .await
            .unwrap();
        let calls = hook_calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0], (turns.principal_id.clone(), opened));
    }

    #[tokio::test]
    async fn ensure_child_provisions_dm_channel_and_fires_hook_once() {
        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let hook_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook_calls2 = Arc::clone(&hook_calls);
        let hook: PeerDmSubscriberHook = Arc::new(move |principal, channel| {
            hook_calls2.lock().unwrap().push((principal, channel));
        });
        let turns = bare_turns(
            manager,
            Some(port),
            Some(hook),
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        );

        let peer = ActorRef::User("alice".into());
        let child_id = turns.ensure_child_ingress(&peer).await.unwrap().child_id;

        // The DM channel exists, named + bound to the peer child.
        let channels = store.list_for_principal(&turns.principal_id).await.unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(
            store
                .binding_for(&channels[0], &turns.principal_id)
                .await
                .unwrap()
                .map(|b| b.session)
                .as_deref(),
            Some("/user-alice")
        );
        assert_eq!(
            store.membership(&channels[0]).await.unwrap().name,
            "dm-user-alice"
        );

        // The kickoff hook fired exactly once with (principal, channel).
        {
            let calls = hook_calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "hook fires only on fresh create");
            assert_eq!(calls[0].0, turns.principal_id);
            assert_eq!(calls[0].1, channels[0]);
        }

        // Second ensure: same child, no new channel, no second hook.
        let again = turns.ensure_child_ingress(&peer).await.unwrap().child_id;
        assert_eq!(again, child_id);
        assert_eq!(
            store
                .list_for_principal(&turns.principal_id)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(hook_calls.lock().unwrap().len(), 1);
    }

    /// Without a channel port (standalone/test contexts) provisioning
    /// is skipped — session behavior is unchanged.
    #[tokio::test]
    async fn ensure_child_without_port_skips_provisioning() {
        let (_dir, manager, _store) = dm_fixture().await;
        let turns = bare_turns(manager, None, None, None);
        let error = turns
            .ensure_child_ingress(&ActorRef::User("alice".into()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requires a channel store"));
    }

    /// Concurrent first-contact ensures for the same peer converge on
    /// exactly one DM channel + one hook firing (the per-principal
    /// `dm_lock` serializes find-or-create).
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_ensure_child_provisions_one_channel() {
        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let hook_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_count2 = Arc::clone(&hook_count);
        let hook: PeerDmSubscriberHook = Arc::new(move |_p, _c| {
            hook_count2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let turns = Arc::new(bare_turns(
            manager,
            Some(port),
            Some(hook),
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        ));

        let peer = ActorRef::User("alice".into());
        let mut handles = Vec::new();
        for _ in 0..6 {
            let turns = Arc::clone(&turns);
            let peer = peer.clone();
            handles.push(tokio::spawn(async move {
                turns.ensure_child_ingress(&peer).await
            }));
        }
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(
            store
                .list_for_principal(&turns.principal_id)
                .await
                .unwrap()
                .len(),
            1,
            "concurrent first-contact must create exactly one DM channel"
        );
        assert_eq!(hook_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    // ─── Phase 11: ensure_child_ingress surfaces the DM channel ──────

    /// `ensure_child_ingress` returns both the child session id and
    /// the provisioned DM channel; a post pair through the Phase 11
    /// helpers lands with the peer / principal authors.
    #[tokio::test]
    async fn ensure_child_ingress_returns_child_and_dm_channel() {
        use crate::principal::peer_dm::{post_peer_dm_inbound, post_peer_dm_reply};

        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let turns = bare_turns(
            manager,
            Some(port.clone()),
            None,
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        );

        let peer = ActorRef::User("alice".into());
        let ingress = turns.ensure_child_ingress(&peer).await.unwrap();
        let dm = ingress.dm_channel.expect("port attached ⇒ DM channel");

        post_peer_dm_inbound(&port, &turns.principal_id, &dm, &peer.to_string(), "hello")
            .await
            .unwrap();
        post_peer_dm_reply(&port, &turns.principal_id, &dm, "hi alice").await;

        let events = store
            .peek(&dm, &peko_channel::Checkpoint::default())
            .await
            .unwrap();
        let posted: Vec<(String, String)> = events
            .iter()
            .filter_map(|ev| match ev {
                peko_channel::ChannelEvent::Posted { author, text, .. } => {
                    Some((author.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            posted,
            vec![
                ("user:local:alice".to_string(), "hello".to_string()),
                (
                    "principal:local:prin_self".to_string(),
                    "hi alice".to_string()
                ),
            ]
        );

        // Idempotent: a second ingress returns the same pair.
        let again = turns.ensure_child_ingress(&peer).await.unwrap();
        assert_eq!(again.child_id, ingress.child_id);
        assert_eq!(again.dm_channel, Some(dm));
    }

    /// Without a channel port, `ensure_child_ingress` reports
    /// `dm_channel: None` (the accepted Phase 11 degrade: the
    /// conversation is not projected anywhere).
    #[tokio::test]
    async fn ensure_child_ingress_without_port_reports_no_channel() {
        let (_dir, manager, _store) = dm_fixture().await;
        let turns = bare_turns(manager, None, None, None);
        let error = turns
            .ensure_child_ingress(&ActorRef::User("alice".into()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requires a channel store"));
    }

    /// Conversation-prompt context: the peer's subject + DM channel
    /// id resolve from the child session's metadata + the channel
    /// port's passive binding; a no-port context yields `None` for
    /// the channel (the section simply omits the line).
    #[tokio::test]
    async fn conversation_channel_resolves_the_dm_channel() {
        let (_dir, manager, store) = dm_fixture().await;
        let port: Arc<dyn peko_channel::ChannelPort> = store.clone();
        let turns = bare_turns(
            manager,
            Some(port),
            None,
            Some(Arc::new(tokio::sync::Mutex::new(()))),
        );

        let peer = ActorRef::User("alice".into());
        let ingress = turns.ensure_child_ingress(&peer).await.unwrap();
        let dm = ingress.dm_channel.expect("port attached ⇒ DM channel");

        let channel = turns.conversation_channel(&ingress.child_id).await;
        assert_eq!(channel.as_deref(), Some(dm.to_string().as_str()));

        // Unknown session id ⇒ no context.
        assert!(turns
            .conversation_channel("no-such-session")
            .await
            .is_none());
    }

    /// No channel port (standalone/test contexts): ingress needs a
    /// channel store to bind the conversation.
    #[tokio::test]
    async fn ingress_without_port_is_refused() {
        let (_dir, manager, _store) = dm_fixture().await;
        let turns = bare_turns(manager, None, None, None);
        let error = turns
            .ensure_child_ingress(&ActorRef::User("alice".into()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requires a channel store"));
    }

    // ─── ADR-052 D5: self-position rendering ───────────────────────

    fn position_meta(
        id: peko_session::id::SessionId,
        parent: Option<peko_session::id::SessionId>,
        slug: Option<&str>,
    ) -> peko_session::metadata::SessionMetadata {
        peko_session::metadata::SessionMetadata {
            community: None,
            session_id: id,
            agent_name: "root".to_string(),
            created_at: 0,
            updated_at: 0,
            message_count: 0,
            turn_count: 0,
            last_total_tokens: 0,
            total_input_tokens: 0,
            total_output_tokens: 0,
            model_context_limit: None,
            transcript_file: format!("{id}.jsonl"),
            title: None,
            parent_session_id: parent,
            trigger: "user".to_string(),
            channel_id: None,
            peer_type: None,
            peer_id: None,
            slug: slug.map(String::from),
            page_limit: None,
            pruned_pages: 0,
            compaction_count: 0,
            last_compaction_at: None,
            consecutive_useless_compactions: 0,
            consecutive_compaction_failures: 0,
            compartment: None,
        }
    }

    /// trunk (no slug, no parent) ── local-user (standing peer child)
    ///                             └─ memory ── task-b (spawned child)
    fn position_tree() -> (
        peko_session::id::SessionId,
        peko_session::id::SessionId,
        peko_session::id::SessionId,
        Vec<peko_session::metadata::SessionMetadata>,
    ) {
        let trunk =
            peko_session::id::SessionId::parse("00000000-0000-0000-0000-000000000001").unwrap();
        let local_user =
            peko_session::id::SessionId::parse("00000000-0000-0000-0000-000000000002").unwrap();
        let memory =
            peko_session::id::SessionId::parse("00000000-0000-0000-0000-000000000003").unwrap();
        let task =
            peko_session::id::SessionId::parse("00000000-0000-0000-0000-000000000004").unwrap();
        let mut peer_child = position_meta(local_user, Some(trunk), Some("local-user"));
        peer_child.trigger = "spawn".into();
        peer_child.peer_type = Some("user".to_string());
        peer_child.peer_id = Some("local".to_string());
        let metas = vec![
            position_meta(trunk, None, None),
            peer_child,
            position_meta(memory, Some(trunk), Some("memory")),
            position_meta(task, Some(memory), Some("task-b")),
        ];
        (trunk, local_user, task, metas)
    }

    /// A conversation turn is told how its words reach the person,
    /// whatever its role says; a session bound to no conversation is not.
    #[test]
    fn a_conversation_session_is_told_what_reaches_the_conversation() {
        let (_, local_user, _, mut metas) = position_tree();
        metas[1].channel_id = Some("dm_x".into());
        let rendered = render_self_position(&metas, local_user, false).expect("has a position");
        assert!(
            rendered.starts_with("your position: `sess:/local-user` — conversation session\n"),
            "{rendered}"
        );
        for fact in [
            "the last message of your turn",
            "`ChannelSend` and no `to`",
            "text you write beside a tool call is shown to no one",
            "`NO_REPLY` posts nothing",
        ] {
            assert!(rendered.contains(fact), "{fact}: {rendered}");
        }
    }

    #[test]
    fn self_position_trunk_renders_root_session() {
        let (trunk, _, _, metas) = position_tree();
        let rendered = render_self_position(&metas, trunk, false).expect("trunk has a position");
        assert_eq!(
            rendered, "your position: `sess:/` — root session (the principal's trunk)",
            "got: {rendered}"
        );
    }

    #[test]
    fn self_position_peer_child_renders_path_and_peer() {
        let (_, local_user, _, metas) = position_tree();
        let rendered =
            render_self_position(&metas, local_user, false).expect("peer child has a position");
        assert_eq!(
            rendered, "your position: `sess:/local-user` — spawned child session",
            "got: {rendered}"
        );
    }

    #[test]
    fn self_position_spawned_child_renders_nested_path() {
        let (_, _, task, metas) = position_tree();
        let rendered =
            render_self_position(&metas, task, false).expect("spawned child has a position");
        assert!(
            !rendered.contains("what reaches this conversation"),
            "{rendered}"
        );
        assert_eq!(
            rendered, "your position: `sess:/memory/task-b` — spawned child session",
            "got: {rendered}"
        );
    }

    #[test]
    fn self_position_unknown_session_renders_nothing() {
        let (_, _, _, metas) = position_tree();
        let ghost = peko_session::id::SessionId::new();
        assert_eq!(render_self_position(&metas, ghost, false), None);
    }
}
