//! Compaction driver for the agentic loop.
//!
//! Coordinates the background compactor and records session changes.
//! `SessionView` supplies persistence; `CompactorBackend` supplies the
//! summarization worker. ADR-066 P4 removes the inert extension
//! compaction hook path, so the driver always calls the built-in backend.
//!
//! The driver no longer owns a "model context registry". The
//! single source of truth for the model's max context length is
//! `ModelInfo::context_length` in the `ProviderCatalog`. The caller
//! resolves that value once before constructing the driver and
//! passes it as a concrete `usize` — see `AgenticLoop::run_inner`
//! where the driver is built.

use crate::events::AgenticEvent;
use crate::SessionView;
use anyhow::Result;
use peko_message::LlmMessage;
use peko_session::compaction::{
    room_for_messages, CompactionConfig, CompactionPhase, CompactionRequest, CompactionResponse,
    CompactionResult, Compactor, CompactorBackend,
};
use std::time::Duration;
use tracing::{debug, info, warn};

/// The least room for the messages, in tokens, that a summary and the recent
/// messages beside it fit in; less on a very small window.
const LEAST_ROOM: usize = 4_000;

/// The longest a run waits for a summary: in the middle of a turn, and
/// after its final answer.
const SUMMARY_WAIT: Duration = Duration::from_secs(30);

/// Drives one compaction cycle within the agentic loop.
///
/// The loop just calls `check_and_compact()` at the start of each iteration.
/// Background tasks and session updates are encapsulated here.
pub struct CompactionDriver {
    /// Trait object over the root-owned `BackgroundCompactor`. The
    /// driver calls `should_request` to gate the trigger and
    /// `request` to submit. The trait port (Phase 9b.N.4) lets the
    /// driver move into `peko-engine` without dragging the
    /// concrete `BackgroundCompactor` + `Provider` + `QuotaScope`
    /// root-only couplings with it.
    backend: Box<dyn CompactorBackend>,
    config: CompactionConfig,
    context_window: usize,
    /// Receiver for pending background compaction result
    pending_compaction: Option<tokio::sync::oneshot::Receiver<CompactionResponse>>,
    /// How many messages the pending request was sent
    messages_sent: usize,
    /// The last stored event each of those messages holds, to record how
    /// far the summary goes
    sent_events: Vec<Option<String>>,
    /// Whether compaction was performed this iteration
    compaction_performed: bool,
    /// Last completed result, used to detect an applied mid-turn summary.
    last_compaction_result: Option<CompactionResult>,
    /// Usage consumed by the most recent compaction's summarization
    /// LLM call(s). The engine loop reads this via
    /// [`Self::last_compaction_usage`] and folds it into the run's
    /// `total_usage` so the cost of compaction is not silently
    /// dropped on the floor.
    last_compaction_usage: Option<peko_message::TokenUsage>,
    /// Compaction audit fix #4: whether the backend's quota state has
    /// been hydrated from the session-persisted snapshot yet this
    /// run. Hydration happens once, lazily, before the first gate
    /// check (`CompactionDriver::new` is sync, so it can't happen at
    /// construction).
    limits_state_hydrated: bool,
    /// Run-scoped forced-compaction flag (Agent tool
    /// `action = "compact"`, 2026-09-05). Set at run start via
    /// [`Self::with_force_compact`]; consumed on the first
    /// `check_and_compact` call so the forced compaction fires exactly
    /// once, at iteration 1, with `CompactionPhase::StandaloneTurn`.
    /// Replaces the retired persisted `compact_requested` session-index
    /// flag (plan D2) — the continuation run IS the "next run", so no
    /// persisted state is needed.
    force_compact_once: bool,
}

impl CompactionDriver {
    /// Create a new compaction driver.
    ///
    /// `context_window` is the **resolved** model max context — the
    /// caller consults `ProviderCatalog::model_context_length` (the
    /// single source of truth) before invoking this. The driver
    /// does not perform catalog resolution itself; doing so would
    /// require threading `Arc<ProviderCatalog>` through every call
    /// site. The value is concrete (a `usize`), not an `Option`, so
    /// the caller picks a fallback policy at the boundary — typically
    /// the catalog value or a sane default when the model has no
    /// declared limit.
    ///
    /// `backend` is the trait-object view of root's
    /// `BackgroundCompactor`. The driver owns a `Box<dyn
    /// CompactorBackend>` and never holds the concrete type.
    pub fn new(
        backend: Box<dyn CompactorBackend>,
        config: CompactionConfig,
        context_window: usize,
    ) -> Self {
        Self {
            backend,
            config,
            context_window,
            pending_compaction: None,
            messages_sent: 0,
            sent_events: Vec::new(),
            compaction_performed: false,
            last_compaction_result: None,
            last_compaction_usage: None,
            limits_state_hydrated: false,
            force_compact_once: false,
        }
    }

    /// Arm the run-scoped forced compaction (Agent tool
    /// `action = "compact"`). The first `check_and_compact` of this run
    /// fires a `CompactionPhase::StandaloneTurn` compaction regardless
    /// of the threshold / cooldown / useless-summary gates, then the
    /// flag is consumed — later iterations gate normally.
    #[must_use]
    pub fn with_force_compact(mut self, force: bool) -> Self {
        self.force_compact_once = force;
        self
    }

    /// Check if compaction is needed and perform it.
    ///
    /// This method handles:
    /// 1. Token estimation and threshold checking
    /// 2. Run-scoped forced compaction (the `force_compact_once` flag
    ///    armed by the Agent tool's `compact` action — consumed on
    ///    first use, fires with `CompactionPhase::StandaloneTurn`)
    /// 3. Pre-compaction hook invocation
    /// 4. Background compaction initiation
    /// 5. Polling for background compaction completion
    /// 6. Session recording
    ///
    /// Returns `Ok(true)` if messages were modified by compaction.
    pub async fn check_and_compact<S>(
        &mut self,
        messages: &mut Vec<LlmMessage>,
        session: &S,
        on_event: &(dyn Fn(AgenticEvent) + Send + Sync),
        run_id: &str,
    ) -> Result<bool>
    where
        S: SessionView + ?Sized,
    {
        // F21: hybrid estimator. Anchors on the last assistant message
        // with provider-reported usage and char/4-estimates only the
        // trailing slice since that anchor. Falls back to chars/4 across
        // the full conversation when no usage data is available (e.g.
        // pre-F21 JSONL reloads with `usage: None` everywhere).
        let estimated = Compactor::estimate_context_tokens(messages);
        let estimated_tokens = estimated.tokens;

        // WS1 (implicit session management): also read the persisted
        // token counter (`Session::last_total_tokens`) so the
        // threshold decision survives restarts and JSONL reloads
        // where the in-memory `messages` slice is empty. Use the
        // more conservative of the two — `estimated_tokens` can
        // drift low after a long pause / cold load, while
        // `last_total_tokens` is anchored by every persisted
        // assistant message's `usage.total_tokens`.
        let (_, _, last_total) = session.token_usage().await;
        let effective_tokens = estimated_tokens.max(last_total);

        // Compaction audit fix #4: hydrate the backend's quota state
        // from the session-persisted snapshot before the first gate
        // check, so the cooldown and the stop after useless summaries are
        // per-session rather than per-run.
        self.ensure_limits_state_hydrated(session).await;

        // Run-scoped forced compaction (Agent tool `action =
        // "compact"`): the continuation run was launched with the
        // force flag armed. Consume it on first use so it fires
        // exactly once; the forced path bypasses the threshold /
        // cooldown / useless-summary gates in `should_request`
        // (explicit intent) but still respects an already-pending
        // compaction (`pending_compaction.is_none()` below) and
        // records into the persisted limits state like any
        // compaction.
        let forced = std::mem::take(&mut self.force_compact_once);

        // Start background compaction if needed and not already running
        if self.pending_compaction.is_none()
            && (forced
                || (self.a_summary_can_help(messages)
                    && self
                        .backend
                        .should_request(effective_tokens, self.context_window, &self.config)
                        .await))
        {
            info!(
                "Context window approaching limit ({} tokens, last_total={}), checking compaction...",
                effective_tokens, last_total
            );
            let phase = if forced {
                CompactionPhase::StandaloneTurn
            } else {
                CompactionPhase::PreTurn
            };
            if forced {
                on_event(AgenticEvent::Thinking {
                    run_id: run_id.to_string(),
                    text: "Compacting this session as requested. Summarizing older messages..."
                        .to_string(),
                    is_delta: false,
                    is_final: false,
                    signature: None,
                });
            } else {
                on_event(AgenticEvent::Thinking {
                    run_id: run_id.to_string(),
                    text: "Session is getting long. Summarizing older messages...".to_string(),
                    is_delta: false,
                    is_final: false,
                    signature: None,
                });
            }

            self.start_compaction(messages, session, phase).await;
        }

        // Check if background compaction has completed
        self.poll_background_compaction(messages, session).await;

        // Post-compaction hook and cleanup
        let applied = self.compaction_performed;
        if applied {
            self.compaction_performed = false;
            self.last_compaction_result = None;
            // `last_compaction_usage` is intentionally NOT cleared
            // here — the engine loop drains it via `last_compaction_usage()`
            // after `check_and_compact` returns, so the usage reaches
            // `total_usage` for this iteration.
        }

        Ok(applied)
    }

    /// PR 3: fire a mid-turn compaction.
    ///
    /// Structurally parallel to `check_and_compact` but with two
    /// important differences:
    ///
    /// 1. **Phase tag** — the resulting `CompactionEntry.phase` and
    ///    `CompactionDetails.phase` are tagged `MidTurn` so consumers
    ///    can tell a post-tool-result summary from a top-of-iteration
    ///    one.
    /// 2. **Snapshot splice** — the worker's compacted list
    ///    (`[initial system?, summary, kept tail]`) is installed
    ///    wholesale by the result poll, exactly like pre-turn. The
    ///    mid-turn-specific step is splicing the `snapshot` system
    ///    message *above the last real user message* so the model
    ///    sees the runtime environment + the capability list before
    ///    re-engaging with the current turn's tool-call /
    ///    tool-result pair, which the kept tail preserves verbatim.
    ///
    /// `snapshot` is the environment snapshot the engine loop built
    /// for this turn; the driver doesn't know how to construct one
    /// (it doesn't have access to the agent / principal fields).
    ///
    /// Returns `Ok(true)` if `messages` was mutated (compaction
    /// completed and the snapshot was spliced in); `Ok(false)` if the
    /// backend returned `NotNeeded` / `Skipped` / `Failed` and
    /// `messages` is unchanged.
    pub async fn compact_mid_turn<S>(
        &mut self,
        messages: &mut Vec<LlmMessage>,
        session: &S,
        on_event: &(dyn Fn(AgenticEvent) + Send + Sync),
        run_id: &str,
        snapshot: peko_session::EnvironmentSnapshot,
    ) -> Result<bool>
    where
        S: SessionView + ?Sized,
    {
        // Mid-turn has its own gating logic — the caller has already
        // decided we should fire (the agentic loop checked estimated
        // tokens after tool execution). We submit the request
        // unconditionally and let the backend decide whether the
        // summarization can actually help (it may return
        // `NotNeeded` if there's nothing to compact, or `Skipped` if
        // the cooldown is active). If either happens, we leave
        // `messages` alone and the loop continues; the next iteration
        // will hit `check_and_compact` (pre-turn) and may evict
        // instead.
        if self.pending_compaction.is_some() {
            // Already running one — don't double-stack.
            return Ok(false);
        }

        // Compaction audit fix #4: same per-session hydration as
        // `check_and_compact` — a mid-turn fire may precede the first
        // pre-turn gate on a fresh run.
        self.ensure_limits_state_hydrated(session).await;

        // The caller checked only the size. A chat that summaries do not
        // make smaller would otherwise pay for one after every tool round.
        // Neither is a provider that fails asked again after each of them.
        let limits = self.backend.limits_state().await;
        if !self.a_summary_can_help(messages)
            || limits.gave_up()
            || (limits.consecutive_failures > 0
                && !self
                    .backend
                    .should_request(
                        Compactor::estimate_context_tokens(messages).tokens,
                        self.context_window,
                        &self.config,
                    )
                    .await)
        {
            debug!("Mid-turn compaction skipped: a summary would not help, or recent ones failed");
            return Ok(false);
        }

        info!(
            "Mid-turn compaction fired ({} messages, runtime snapshot)",
            messages.len(),
        );
        on_event(AgenticEvent::Thinking {
            run_id: run_id.to_string(),
            text: "Compacting mid-turn after tool execution; preserving current tool result."
                .to_string(),
            is_delta: false,
            is_final: false,
            signature: None,
        });

        // Start the built-in backend with the current mid-turn messages.
        self.start_compaction(messages, session, CompactionPhase::MidTurn)
            .await;

        // Wait for the background worker. `compact_mid_turn` is
        // synchronous from the agentic loop's perspective — the
        // engine can't proceed without knowing whether the summary
        // has been spliced. We poll until the result lands, with
        // the same 100ms timeout as `check_and_compact`'s implicit
        // poll, but loop here until the receiver resolves. A
        // realistic summarization LLM call takes 1–3s; a few
        // hundred 100ms polls is fine.
        let deadline = std::time::Instant::now() + SUMMARY_WAIT;
        loop {
            self.poll_background_compaction(messages, session).await;
            if self.compaction_performed || self.pending_compaction.is_none() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                warn!("Mid-turn compaction deadline (30s) exceeded; leaving messages unchanged");
                return Ok(false);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        if !self.compaction_performed {
            // Backend returned NotNeeded / Skipped / Failed.
            return Ok(false);
        }

        // The poll above already installed the worker's compacted
        // message list (`[initial system?, summary, kept tail]`), so
        // the summary is in place exactly once. The mid-turn-specific
        // step is splicing the environment snapshot above the last
        // real user message in the compacted list, so the model
        // re-orients right before the preserved tool-call /
        // tool-result tail.
        if self.last_compaction_result.take().is_some() {
            let snapshot_msg = snapshot.to_system_message();

            match messages
                .iter()
                .rposition(|m| m.role == peko_message::MessageRole::User)
            {
                Some(idx) => {
                    messages.insert(idx, snapshot_msg);
                    info!(
                        "Mid-turn compaction spliced snapshot above last user message (idx {})",
                        idx
                    );
                }
                None => {
                    // The kept tail holds no user message (one large
                    // tool result can fill it). Below the system
                    // prompt, not above: a model takes the first
                    // system message as its prompt.
                    let at = usize::from(
                        messages
                            .first()
                            .is_some_and(|m| m.role == peko_message::MessageRole::System),
                    );
                    messages.insert(at, snapshot_msg);
                }
            }
        }

        self.compaction_performed = false;

        Ok(true)
    }

    /// Wait for a summary that is still being made, and record it.
    ///
    /// For the end of a turn: one that makes a single model call never
    /// gets back to [`Self::check_and_compact`], and its summary, made
    /// beside the answer, would be paid for and lost. `stopped` ends the
    /// wait; recording a finished summary is not interrupted.
    pub async fn finish_pending<S>(
        &mut self,
        messages: &mut Vec<LlmMessage>,
        session: &S,
        stopped: impl std::future::Future<Output = ()>,
    ) where
        S: SessionView + ?Sized,
    {
        let Some(receiver) = self.pending_compaction.take() else {
            return;
        };
        let answer = tokio::select! {
            biased;
            () = stopped => return,
            answer = tokio::time::timeout(SUMMARY_WAIT, receiver) => answer,
        };
        match answer {
            Ok(Ok(response)) => self.apply_response(response, messages, session).await,
            Ok(Err(_)) => warn!("Background compaction channel closed"),
            Err(_) => {
                warn!("Summary not ready {SUMMARY_WAIT:?} after the answer; dropped");
                // Counted as a failed try and a useless one, or a slow
                // model would be asked again and again for a summary
                // nobody gets, each holding up an answer.
                let mut state = self.backend.limits_state().await;
                state.last_compaction_at_ms =
                    u64::try_from(chrono::Utc::now().timestamp_millis()).ok();
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                state.consecutive_useless = state.consecutive_useless.saturating_add(1);
                if let Err(e) = session.store_compaction_limits_state(state).await {
                    warn!("Failed to persist compaction state: {}", e);
                }
            }
        }
    }

    /// Reset the driver state (e.g., when starting a new run).
    pub fn reset(&mut self) {
        self.pending_compaction = None;
        self.compaction_performed = false;
        self.last_compaction_result = None;
        self.last_compaction_usage = None;
        self.limits_state_hydrated = false;
    }

    /// Token usage consumed by the most recent compaction's
    /// summarization LLM call(s). Returns `None` if no compaction has
    /// completed yet (or since the last reset). The engine loop
    /// drains this after `check_and_compact` returns and folds the
    /// value into its run-level `total_usage`.
    pub fn last_compaction_usage(&mut self) -> Option<peko_message::TokenUsage> {
        self.last_compaction_usage.take()
    }

    /// Get the context window size.
    #[must_use]
    pub fn context_window(&self) -> usize {
        self.context_window
    }

    /// Get the compaction config.
    #[must_use]
    pub fn config(&self) -> &CompactionConfig {
        &self.config
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    /// Compaction audit fix #4: hydrate the backend's quota state
    /// from the session-persisted snapshot exactly once per run (the
    /// driver is rebuilt per `run_inner`), so `cooldown_seconds` and
    /// the stop after useless summaries are per-session limits rather
    /// than per-run.
    async fn ensure_limits_state_hydrated<S>(&mut self, session: &S)
    where
        S: SessionView + ?Sized,
    {
        if self.limits_state_hydrated {
            return;
        }
        self.limits_state_hydrated = true;
        let persisted = session.compaction_limits_state().await;
        self.backend.hydrate_limits_state(persisted).await;
    }

    /// Compaction audit fix #4: persist the backend's quota state
    /// after a worker mutation (success or failure) so the next run
    /// of this session hydrates from it. The worker updates its
    /// state *before* answering the oneshot, so the snapshot read
    /// here already reflects the mutation.
    async fn sync_limits_state_to_session<S>(&self, session: &S)
    where
        S: SessionView + ?Sized,
    {
        let state = self.backend.limits_state().await;
        if let Err(e) = session.store_compaction_limits_state(state).await {
            warn!("Failed to persist compaction state: {}", e);
        }
    }

    /// Whether the messages are what makes the conversation too long. On a
    /// model with a small window the prompt and the tools alone can be over
    /// the limit, and no summary changes that. Nor does one help when they
    /// leave less than it takes itself.
    fn a_summary_can_help(&self, messages: &[LlmMessage]) -> bool {
        room_for_messages(messages, self.context_window, &self.config)
            >= LEAST_ROOM.min(self.context_window / 10)
    }

    async fn start_compaction<S>(
        &mut self,
        messages: &[LlmMessage],
        session: &S,
        phase: CompactionPhase,
    ) where
        S: SessionView + ?Sized,
    {
        let room = room_for_messages(messages, self.context_window, &self.config);
        let previous_summary = session
            .load_previous_compaction_summary()
            .await
            .ok()
            .flatten();
        // Asked now, while the session ends where these messages do. Without
        // it the messages the compactor keeps would be lost to the next run.
        self.sent_events = match session.locate_messages(messages).await {
            Ok(events) => events,
            Err(error) => {
                warn!(%error, "No summary: the session could not be read");
                return;
            }
        };
        // The first place is the prompt's, which the compactor does not
        // count. A list can go out before it has one.
        if messages
            .first()
            .is_some_and(|m| m.role != peko_message::MessageRole::System)
        {
            self.sent_events.insert(0, None);
        }
        let request = CompactionRequest {
            messages: messages.to_vec(),
            previous_summary,
            phase,
            // The recent messages and the user's own words, which get as
            // much again, leave a third of the room to the summary, so
            // the conversation is under its limit afterwards.
            keep_recent_tokens: self.config.keep_recent_tokens.min(room / 3),
            room,
        };
        match self.backend.request(request).await {
            Ok(receiver) => {
                self.pending_compaction = Some(receiver);
                self.messages_sent = messages.len();
            }
            Err(error) => warn!(%error, "Failed to start background compaction"),
        }
    }

    async fn poll_background_compaction<S>(&mut self, messages: &mut Vec<LlmMessage>, session: &S)
    where
        S: SessionView + ?Sized,
    {
        if let Some(ref mut receiver) = self.pending_compaction {
            match tokio::time::timeout(Duration::from_millis(100), receiver).await {
                Ok(Ok(response)) => {
                    self.apply_response(response, messages, session).await;
                    self.pending_compaction = None;
                }
                Ok(Err(_)) => {
                    warn!("Background compaction channel closed");
                    self.pending_compaction = None;
                }
                Err(_) => {
                    // Timeout - compaction still in progress, continue with LLM call
                }
            }
        }
    }

    /// Record what the worker answered, and put a summary in the place of
    /// the messages it covers.
    async fn apply_response<S>(
        &mut self,
        response: CompactionResponse,
        messages: &mut Vec<LlmMessage>,
        session: &S,
    ) where
        S: SessionView + ?Sized,
    {
        match response {
            CompactionResponse::Completed(mut result) => {
                // What the compactor kept is saved nowhere else, so the
                // boundary says where it begins.
                let covered = 1 + result.entry.messages_compacted;
                let through = self.sent_events.iter().take(covered).rev().flatten().next();
                if let (Some(through), Some(details)) = (
                    through,
                    result
                        .entry
                        .details
                        .as_mut()
                        .and_then(|d| d.as_object_mut()),
                ) {
                    details.insert("summarized_through".to_string(), through.clone().into());
                }
                // ADR-051 D4: persist the boundary FIRST so
                // the page catalog enumerated below includes
                // the page this compaction just closed.
                // Record compaction entry in session
                if let Err(e) = session
                    .record_compaction(
                        &result.entry.summary,
                        result.entry.messages_compacted,
                        result.entry.tokens_before,
                        result.entry.tokens_after,
                        result.entry.compaction_number,
                        result.entry.details.as_ref(),
                    )
                    .await
                {
                    warn!("Failed to record compaction entry: {}", e);
                }
                // Audit fix #4: persist the worker's quota
                // state so the next run hydrates from it.
                self.sync_limits_state_to_session(session).await;

                // ADR-051 D4: append the derived
                // `<archived-pages>` catalog footer to the
                // summary message before installing it. The
                // footer is never stored — the resume path
                // (`peko_session::compaction_summary_message`)
                // regenerates the identical text from the
                // stored events.
                if let Some(footer) = session.archived_pages_footer().await {
                    append_archived_pages_footer(&mut result.messages, &footer);
                }

                // The loop may have gone on while the summary
                // was made: keep what it added since, and the
                // system prompt as it is now (a run's first
                // request goes out before the prompt is rendered).
                let mut installed = result.messages.clone();
                if let (Some(now), Some(first)) = (messages.first(), installed.first_mut()) {
                    if now.role == peko_message::MessageRole::System {
                        *first = now.clone();
                    }
                }
                let sent = self.messages_sent.min(messages.len());
                installed.extend(messages.drain(sent..));
                // What the replies so far used measures the conversation
                // before the summary.
                for message in &mut installed {
                    message.usage = None;
                }
                *messages = installed;
                self.compaction_performed = true;
                self.last_compaction_result = Some(result.clone());
                // Stash the summarization LLM call usage
                // so the engine loop can fold it into
                // `total_usage` after `check_and_compact`
                // returns. Previously this cost was
                // silently dropped because the compactor
                // returned only the summary text.
                self.last_compaction_usage = Some(result.usage);
                info!(
                    "Background compaction #{} complete: {} messages → summary, saved {} tokens ({} → {})",
                    result.entry.compaction_number,
                    result.entry.messages_compacted,
                    result.entry.tokens_before.saturating_sub(result.entry.tokens_after),
                    result.entry.tokens_before,
                    result.entry.tokens_after
                );
            }
            CompactionResponse::NotNeeded => {
                debug!("Background compaction: not needed");
            }
            CompactionResponse::Skipped(reason) => {
                debug!("Background compaction skipped: {}", reason);
            }
            CompactionResponse::Failed(err) => {
                warn!("Background compaction failed: {}", err);
                // Audit fix #4: a failed attempt mutates
                // the cooldown stamp + consecutive-failure
                // counter — persist those too.
                self.sync_limits_state_to_session(session).await;
            }
        }
    }
}

/// ADR-051 D4: append the archived-pages catalog footer to the
/// compaction summary message inside a compacted list. The summary is
/// the System-role message the compactor installed near the top (after
/// an optional pinned system prompt), identified by the shared
/// `peko_session::COMPACTION_SUMMARY_PREFIX`. No-op when the list has
/// no summary message (defensive — the worker always produces one).
fn append_archived_pages_footer(messages: &mut [LlmMessage], footer: &str) {
    for msg in messages.iter_mut() {
        if msg.role != peko_message::MessageRole::System {
            continue;
        }
        for block in msg.content.iter_mut() {
            if let peko_message::ContentBlock::Text { text } = block {
                if text.starts_with(peko_session::COMPACTION_SUMMARY_PREFIX) {
                    text.push_str("\n\n");
                    text.push_str(footer);
                    return;
                }
            }
        }
    }
}

// Phase 9b.N.4: `load_compaction_config` lives in root
// (`src/session/compaction.rs`) because it depends on the `dirs` +
// `toml` crates, which aren't in `peko-engine`'s dep graph. Root is
// the right home — it already owns the `Config` struct that calls
// into this loader. The lifted `CompactionDriver` accepts the
// loaded `CompactionConfig` as a constructor argument.

// ----------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::sync::oneshot;

    /// Stub `SessionView`. Everything unrelated to token usage and the
    /// persisted compaction quota state is inert.
    struct StubSession {
        last_total: AtomicUsize,
        /// Fix #4: the persisted compaction quota state this session
        /// would return, plus a log of every state the driver stored.
        limits: Mutex<peko_session::compaction::CompactionLimitsState>,
        stored_states: Mutex<Vec<peko_session::compaction::CompactionLimitsState>>,
        /// ADR-051 D4: the archived-pages catalog footer this session
        /// would render from its stored events (`None` = boundary-less).
        footer: Mutex<Option<String>>,
        /// `summarized_through` of each summary recorded.
        recorded: Mutex<Vec<Option<String>>>,
    }

    impl StubSession {
        fn new() -> Self {
            Self {
                last_total: AtomicUsize::new(0),
                limits: Mutex::new(peko_session::compaction::CompactionLimitsState::default()),
                stored_states: Mutex::new(vec![]),
                footer: Mutex::new(None),
                recorded: Mutex::default(),
            }
        }
    }

    #[async_trait]
    impl SessionView for StubSession {
        async fn add_tool_result(
            &self,
            _tool_call_id: &str,
            _tool_name: &str,
            _result: &str,
            _is_error: bool,
        ) -> Result<()> {
            Ok(())
        }
        async fn record_compaction(
            &self,
            _summary: &str,
            _messages_compacted: usize,
            _tokens_before: usize,
            _tokens_after: usize,
            _compaction_number: usize,
            details: Option<&serde_json::Value>,
        ) -> Result<()> {
            let through = details
                .and_then(|d| d["summarized_through"].as_str())
                .map(String::from);
            self.recorded.lock().unwrap().push(through);
            Ok(())
        }
        async fn load_previous_compaction_summary(&self) -> Result<Option<String>> {
            Ok(None)
        }
        async fn id(&self) -> String {
            "stub-session".to_string()
        }
        async fn token_usage(&self) -> (usize, usize, usize) {
            (0, 0, self.last_total.load(Ordering::SeqCst))
        }
        async fn add_user(&self, _content: String) -> Result<()> {
            Ok(())
        }
        async fn add_user_with_source(
            &self,
            _content: String,
            _source: peko_session::events::MessageSource,
        ) -> Result<()> {
            Ok(())
        }
        async fn set_model(&self, _provider: &str, _model: &str) {}
        async fn record_model_change(&self, _provider: &str, _model_id: &str) -> Result<()> {
            Ok(())
        }
        async fn set_model_context_limit(&self, _limit: usize) {}
        async fn add_assistant(
            &self,
            _content: String,
            _tool_calls: Option<Vec<peko_message::ToolCallInfo>>,
            _usage: Option<peko_message::TokenUsage>,
        ) -> Result<()> {
            Ok(())
        }
        async fn add_assistant_with_blocks(
            &self,
            _content_blocks: Vec<peko_message::ContentBlock>,
            _tool_calls: Option<Vec<peko_message::ToolCallBlock>>,
            _thinking: Option<peko_message::ThinkingBlock>,
            _usage: Option<peko_message::TokenUsage>,
        ) -> Result<()> {
            Ok(())
        }
        async fn load_history(&self) -> Result<Vec<LlmMessage>> {
            Ok(vec![])
        }
        async fn compaction_limits_state(&self) -> peko_session::compaction::CompactionLimitsState {
            *self.limits.lock().expect("limits mutex poisoned")
        }
        async fn store_compaction_limits_state(
            &self,
            state: peko_session::compaction::CompactionLimitsState,
        ) -> Result<()> {
            self.stored_states
                .lock()
                .expect("stored_states mutex poisoned")
                .push(state);
            Ok(())
        }
        async fn archived_pages_footer(&self) -> Option<String> {
            self.footer.lock().expect("footer mutex poisoned").clone()
        }
        async fn locate_messages(&self, messages: &[LlmMessage]) -> Result<Vec<Option<String>>> {
            Ok((0..messages.len()).map(|i| Some(format!("e{i}"))).collect())
        }
    }

    /// Stub `CompactorBackend`: `should_request` returns a fixed gate
    /// value; `request` records the call (and the request's phase) and
    /// returns a receiver that stays pending (the sender is stashed so
    /// the channel neither resolves nor closes during the driver's
    /// 100ms poll).
    struct StubBackend {
        /// Token estimate handed to each `should_request` call.
        estimates: Mutex<Vec<usize>>,
        gate: bool,
        request_calls: AtomicUsize,
        /// Phase of every `CompactionRequest` received, in order.
        phases: Mutex<Vec<CompactionPhase>>,
        senders: Mutex<Vec<oneshot::Sender<CompactionResponse>>>,
        /// Fix #4: states the driver hydrated us with, plus the worker
        /// state `limits_state` reports.
        hydrated: Mutex<Vec<peko_session::compaction::CompactionLimitsState>>,
        worker_state: Mutex<peko_session::compaction::CompactionLimitsState>,
    }

    impl StubBackend {
        fn new(gate: bool) -> Self {
            Self {
                gate,
                request_calls: AtomicUsize::new(0),
                phases: Mutex::new(vec![]),
                estimates: Mutex::new(vec![]),
                senders: Mutex::new(vec![]),
                hydrated: Mutex::new(vec![]),
                worker_state: Mutex::new(peko_session::compaction::CompactionLimitsState::default()),
            }
        }
    }

    #[async_trait]
    impl CompactorBackend for StubBackend {
        async fn should_request(
            &self,
            estimated_tokens: usize,
            _context_window: usize,
            _config: &CompactionConfig,
        ) -> bool {
            self.estimates
                .lock()
                .expect("estimates mutex poisoned")
                .push(estimated_tokens);
            self.gate
        }
        async fn request(
            &self,
            request: CompactionRequest,
        ) -> Result<oneshot::Receiver<CompactionResponse>> {
            self.request_calls.fetch_add(1, Ordering::SeqCst);
            self.phases
                .lock()
                .expect("phases mutex poisoned")
                .push(request.phase);
            let (tx, rx) = oneshot::channel();
            self.senders
                .lock()
                .expect("senders mutex poisoned")
                .push(tx);
            Ok(rx)
        }
        async fn hydrate_limits_state(
            &self,
            state: peko_session::compaction::CompactionLimitsState,
        ) {
            self.hydrated
                .lock()
                .expect("hydrated mutex poisoned")
                .push(state);
        }
        async fn limits_state(&self) -> peko_session::compaction::CompactionLimitsState {
            *self
                .worker_state
                .lock()
                .expect("worker_state mutex poisoned")
        }
    }

    struct Fixture {
        driver: CompactionDriver,
        backend: Arc<StubBackend>,
        session: StubSession,
        events: Arc<Mutex<Vec<String>>>,
    }

    fn fixture(force_compact: bool, gate: bool) -> Fixture {
        let backend = Arc::new(StubBackend::new(gate));
        let driver = CompactionDriver::new(
            Box::new(ArcBackend(Arc::clone(&backend))),
            CompactionConfig::default(),
            200_000,
        )
        .with_force_compact(force_compact);
        Fixture {
            driver,
            backend,
            session: StubSession::new(),
            events: Arc::new(Mutex::new(vec![])),
        }
    }

    /// The driver owns a `Box<dyn CompactorBackend>`; wrap the
    /// shared `Arc<StubBackend>` so tests can inspect the calls.
    struct ArcBackend(Arc<StubBackend>);

    #[async_trait]
    impl CompactorBackend for ArcBackend {
        async fn should_request(
            &self,
            estimated_tokens: usize,
            context_window: usize,
            config: &CompactionConfig,
        ) -> bool {
            self.0
                .should_request(estimated_tokens, context_window, config)
                .await
        }
        async fn request(
            &self,
            request: CompactionRequest,
        ) -> Result<oneshot::Receiver<CompactionResponse>> {
            self.0.request(request).await
        }
        async fn hydrate_limits_state(
            &self,
            state: peko_session::compaction::CompactionLimitsState,
        ) {
            self.0.hydrate_limits_state(state).await;
        }
        async fn limits_state(&self) -> peko_session::compaction::CompactionLimitsState {
            self.0.limits_state().await
        }
    }

    fn small_messages() -> Vec<LlmMessage> {
        // A couple of tiny messages — far below any threshold.
        vec![LlmMessage::user("hello"), LlmMessage::assistant("hi")]
    }

    fn event_sink(events: &Arc<Mutex<Vec<String>>>) -> impl Fn(AgenticEvent) + Send + Sync + '_ {
        move |event| {
            if let AgenticEvent::Thinking { text, .. } = event {
                events.lock().expect("events mutex poisoned").push(text);
            }
        }
    }

    #[tokio::test]
    async fn forced_compaction_fires_once_below_threshold_with_standalone_phase() {
        let mut f = fixture(true, false); // force flag armed, token gate closed
        let mut messages = small_messages();
        let on_event = event_sink(&f.events);

        // Iteration 1: the armed flag fires compaction even below
        // threshold, tagged StandaloneTurn.
        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();

        assert_eq!(
            f.backend.request_calls.load(Ordering::SeqCst),
            1,
            "forced flag must start compaction even below threshold"
        );
        assert!(
            f.driver.pending_compaction.is_some(),
            "background compaction should be pending"
        );
        assert_eq!(
            *f.backend.phases.lock().expect("phases mutex poisoned"),
            vec![CompactionPhase::StandaloneTurn],
            "forced compaction must fire with the StandaloneTurn phase"
        );
        {
            let events = f.events.lock().expect("events mutex poisoned");
            assert_eq!(events.len(), 1);
            assert!(
                events[0].contains("as requested"),
                "forced wording expected, got: {}",
                events[0]
            );
        }

        // Iteration 2 while still pending: the pending gate holds — no
        // second compaction.
        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();
        assert_eq!(
            f.backend.request_calls.load(Ordering::SeqCst),
            1,
            "no second compaction while one is pending"
        );

        // The worker completes; the next check consumes the result.
        let tx = f
            .backend
            .senders
            .lock()
            .expect("senders mutex poisoned")
            .pop()
            .expect("a compaction request is pending");
        tx.send(completed_response(small_messages(), 2))
            .expect("driver receiver alive");
        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();
        assert!(
            f.driver.pending_compaction.is_none(),
            "completed compaction should clear the pending slot"
        );

        // Iteration 4: the flag is consumed — with the token gate
        // closed, no further compaction fires.
        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();
        assert_eq!(
            f.backend.request_calls.load(Ordering::SeqCst),
            1,
            "the run-scoped force flag fires exactly once"
        );
    }

    #[tokio::test]
    async fn no_flag_below_threshold_does_nothing() {
        let mut f = fixture(false, false); // no flag, gate closed
        let mut messages = small_messages();
        let on_event = event_sink(&f.events);

        let applied = f
            .driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();

        assert!(
            !applied,
            "no compaction must not invalidate runtime context"
        );
        assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), 0);
        assert!(f.driver.pending_compaction.is_none());
        assert!(f.events.lock().expect("events mutex poisoned").is_empty());
    }

    #[tokio::test]
    async fn threshold_triggered_compaction_unchanged_without_flag() {
        let mut f = fixture(false, true); // no flag, gate open (over threshold)
        let mut messages = small_messages();
        let on_event = event_sink(&f.events);

        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();

        assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), 1);
        assert!(
            f.driver.pending_compaction.is_some(),
            "background compaction should be pending"
        );
        assert_eq!(
            *f.backend.phases.lock().expect("phases mutex poisoned"),
            vec![CompactionPhase::PreTurn],
            "threshold-triggered compaction keeps the PreTurn phase"
        );
        let events = f.events.lock().expect("events mutex poisoned");
        assert_eq!(events.len(), 1);
        assert!(
            events[0].contains("Session is getting long"),
            "threshold wording preserved, got: {}",
            events[0]
        );
    }

    /// WS1 regression: when the in-memory `messages` slice is empty
    /// (cold reload from JSONL) but the persisted
    /// `Session::last_total_tokens` is over the threshold, the
    /// driver must still fire compaction. Before WS1 the
    /// estimator only saw the empty slice and let the session keep
    /// growing until `ContextWindowExceeded` recovery fired.
    #[tokio::test]
    async fn persisted_last_total_triggers_compaction_with_empty_messages() {
        let mut f = fixture(false, true); // gate open (would fire if effective_tokens > threshold)
                                          // Empty messages — simulates a cold reload where the
                                          // estimator has nothing to anchor on.
        let mut messages: Vec<LlmMessage> = vec![];
        let on_event = event_sink(&f.events);

        // Pretend the previous run had accumulated 90k tokens.
        f.session.last_total.store(90_000, Ordering::SeqCst);

        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();

        // The driver should call into the backend — proving
        // `effective_tokens = max(0, 90_000) = 90_000` reached the
        // gate. Without the WS1 max() this would have been 0 and the
        // gate would have stayed closed.
        assert_eq!(
            f.backend.request_calls.load(Ordering::SeqCst),
            1,
            "persisted last_total_tokens must trigger compaction even with empty messages"
        );
    }

    /// WS1 symmetry: when the estimator sees a larger number than
    /// the persisted counter, use the estimator's value (don't
    /// regress existing behavior). This is the existing happy path
    /// covered by `threshold_triggered_compaction_unchanged_without_flag`
    /// but with an explicit zero on `last_total` to lock in the max()
    /// semantic.
    #[tokio::test]
    async fn estimator_wins_when_larger_than_persisted_counter() {
        let mut f = fixture(false, true);
        let mut messages = small_messages();
        let on_event = event_sink(&f.events);

        // last_total is zero; the in-memory messages drive the gate.
        f.session.last_total.store(0, Ordering::SeqCst);

        f.driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();

        assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), 1);
    }

    /// The size the gate is given for each kind of content: text by
    /// length, an image by its image cost, anything else at a flat cost,
    /// and everything up to the last reply that reports usage by that
    /// report.
    #[tokio::test]
    async fn gate_sees_the_same_size_for_every_kind_of_content() {
        use peko_message::{ContentBlock, ImageSource};

        fn message(role: peko_message::MessageRole, content: Vec<ContentBlock>) -> LlmMessage {
            LlmMessage {
                role,
                content,
                ..Default::default()
            }
        }
        use peko_message::MessageRole::{Assistant, User};

        let text = message(
            User,
            vec![ContentBlock::Text {
                text: "x".repeat(4_000),
            }],
        );
        let tool_call = message(
            Assistant,
            vec![ContentBlock::ToolCall {
                id: "tc-1".to_string(),
                name: "Write".to_string(),
                arguments: serde_json::json!({ "content": "y".repeat(4_000) }),
            }],
        );
        let thinking = message(
            Assistant,
            vec![ContentBlock::Thinking {
                text: "z".repeat(4_000),
                signature: None,
            }],
        );
        // Without dimensions, base64 data costs length / 0.75.
        let image = message(
            User,
            vec![ContentBlock::Image {
                source: ImageSource::Base64 {
                    data: "x".repeat(7_500),
                    dimensions: None,
                },
                mime_type: "image/png".to_string(),
            }],
        );
        let mut reported = LlmMessage::assistant("w".repeat(4_000));
        reported.usage = Some(peko_message::TokenUsage {
            input: 30_000,
            output: 500,
            total: 99_999,
            ..Default::default()
        });

        let cases = [
            (vec![text.clone()], 1_009),
            (vec![tool_call.clone()], 21),
            (vec![thinking.clone()], 21),
            (vec![tool_result_message()], 21),
            (vec![image.clone()], 10_009),
            (
                vec![
                    text.clone(),
                    thinking.clone(),
                    tool_call.clone(),
                    tool_result_message(),
                    image.clone(),
                ],
                1_009 + 21 * 3 + 10_009,
            ),
            (
                vec![text.clone(), reported, thinking, text],
                30_500 + 21 + 1_009,
            ),
        ];
        for (mut messages, expected) in cases {
            let mut f = fixture(false, false);
            let on_event = event_sink(&f.events);
            f.driver
                .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
                .await
                .unwrap();
            assert_eq!(
                *f.backend
                    .estimates
                    .lock()
                    .expect("estimates mutex poisoned"),
                vec![expected],
                "{messages:?}"
            );
        }
    }

    /// Build the `Completed` response the worker would send, with a
    /// compacted list of the real shape `[system, summary, kept...]`.
    fn completed_response(
        compacted: Vec<LlmMessage>,
        compacted_count: usize,
    ) -> CompactionResponse {
        CompactionResponse::Completed(CompactionResult {
            messages: compacted,
            entry: peko_session::compaction::CompactionEntry {
                timestamp: chrono::Utc::now(),
                summary: "summary text".to_string(),
                first_kept_entry_id: "kept_1".to_string(),
                messages_compacted: compacted_count,
                tokens_before: 1_000,
                tokens_after: 100,
                compaction_number: 1,
                phase: CompactionPhase::MidTurn,
                details: Some(serde_json::json!({})),
            },
            state: peko_session::compaction::CompactionState::default(),
            usage: peko_message::TokenUsage::default(),
        })
    }

    #[tokio::test]
    async fn check_reports_only_installed_compaction() {
        let mut f = fixture(true, false);
        let mut messages = small_messages();
        let on_event = event_sink(&f.events);
        assert!(
            !f.driver
                .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
                .await
                .unwrap(),
            "pending work has not replaced context"
        );
        let tx = f.backend.senders.lock().unwrap().pop().unwrap();
        tx.send(completed_response(
            vec![
                LlmMessage::system("[Conversation Summary]: summary"),
                LlmMessage::user("continue"),
            ],
            1,
        ))
        .unwrap();
        assert!(f
            .driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap());
        assert!(
            !f.driver
                .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
                .await
                .unwrap(),
            "report the replacement once"
        );
    }

    async fn with_a_pending_summary(messages: &mut Vec<LlmMessage>) -> Fixture {
        let mut f = fixture(true, false);
        let on_event = event_sink(&f.events);
        f.driver
            .check_and_compact(messages, &f.session, &on_event, "run-1")
            .await
            .unwrap();
        drop(on_event);
        f
    }

    fn answer_with_a_summary(f: &Fixture, compacted: usize) {
        let tx = f.backend.senders.lock().unwrap().pop().unwrap();
        let summary = LlmMessage::system("[Conversation Summary]: summary");
        assert!(tx
            .send(completed_response(vec![summary], compacted))
            .is_ok());
    }

    /// The summary says how far it goes, whether or not the list had its
    /// prompt when it was sent: a public community's gets one afterwards.
    #[tokio::test]
    async fn a_summary_finished_after_the_answer_is_recorded() {
        for (prompt, through) in [(true, "e2"), (false, "e1")] {
            let mut messages = small_messages();
            if prompt {
                messages.insert(0, LlmMessage::system("prompt"));
            }
            let mut f = with_a_pending_summary(&mut messages).await;
            if !prompt {
                messages.insert(0, LlmMessage::system("prompt"));
            }
            messages.push(LlmMessage::assistant("the answer"));
            answer_with_a_summary(&f, 2);
            f.driver
                .finish_pending(&mut messages, &f.session, std::future::pending())
                .await;
            assert_eq!(
                *f.session.recorded.lock().unwrap(),
                [Some(through.to_string())]
            );
            assert_eq!(f.session.stored_states.lock().unwrap().len(), 1);
            assert!(f.driver.last_compaction_usage().is_some(), "counted");
        }
    }

    #[tokio::test]
    async fn a_stop_ends_the_wait_for_a_summary() {
        let mut messages = small_messages();
        let mut f = with_a_pending_summary(&mut messages).await;
        answer_with_a_summary(&f, 1);
        f.driver
            .finish_pending(&mut messages, &f.session, std::future::ready(()))
            .await;
        assert!(f.session.recorded.lock().unwrap().is_empty());
        assert!(f.session.stored_states.lock().unwrap().is_empty());
    }

    /// A model too slow for the wait is not asked again on every turn.
    #[tokio::test(start_paused = true)]
    async fn a_summary_that_takes_too_long_counts_as_a_failed_try() {
        let mut messages = small_messages();
        let mut f = with_a_pending_summary(&mut messages).await;
        let started = tokio::time::Instant::now();
        f.driver
            .finish_pending(&mut messages, &f.session, std::future::pending())
            .await;
        assert_eq!(started.elapsed().as_secs(), 30);
        assert!(f.session.recorded.lock().unwrap().is_empty());
        let stored = f.session.stored_states.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].consecutive_failures, 1);
        assert!(stored[0].last_compaction_at_ms.is_some());
    }

    /// The loop goes on while a summary is made. What it added since, and
    /// the prompt it rendered since, are not in the list that was sent.
    #[tokio::test]
    async fn a_late_summary_keeps_what_the_loop_added_since() {
        let mut f = fixture(true, false);
        let on_event = event_sink(&f.events);
        let mut messages = vec![
            LlmMessage::system("placeholder"),
            LlmMessage::user("old"),
            LlmMessage::user("question"),
        ];
        assert!(!f
            .driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap());

        messages[0] = LlmMessage::system("the real prompt");
        messages.push(LlmMessage::assistant("calling a tool"));
        messages.push(tool_result_message());
        let tx = f.backend.senders.lock().unwrap().pop().unwrap();
        tx.send(completed_response(
            vec![
                LlmMessage::system("placeholder"),
                LlmMessage::system("[Conversation Summary - 1 messages]:\nsummary"),
                LlmMessage::user("question"),
            ],
            1,
        ))
        .unwrap();
        assert!(f
            .driver
            .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
            .await
            .unwrap());

        assert_eq!(messages.len(), 5, "{messages:?}");
        assert_eq!(text_contains(&messages[..1], "the real prompt"), 1);
        assert_eq!(text_contains(&messages[3..4], "calling a tool"), 1);
        assert_eq!(messages[4].role, peko_message::MessageRole::Tool);
    }

    fn tool_result_message() -> LlmMessage {
        LlmMessage {
            role: peko_message::MessageRole::Tool,
            content: vec![peko_message::ContentBlock::ToolResult {
                tool_call_id: "tc-1".to_string(),
                name: "Read".to_string(),
                content: vec![peko_message::ContentBlock::Text {
                    text: "file body".to_string(),
                }],
                is_error: false,
            }],
            ..Default::default()
        }
    }

    /// Drive `compact_mid_turn` while a responder task answers the
    /// backend's stashed sender with `response`. Returns the driver's
    /// return value.
    async fn drive_mid_turn(
        f: &mut Fixture,
        messages: &mut Vec<LlmMessage>,
        response: CompactionResponse,
    ) -> Result<bool> {
        let backend = Arc::clone(&f.backend);
        let responder = async move {
            let tx = loop {
                if let Some(tx) = backend
                    .senders
                    .lock()
                    .expect("senders mutex poisoned")
                    .pop()
                {
                    break tx;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            };
            tx.send(response).expect("driver receiver alive");
        };
        let on_event = event_sink(&f.events);
        let snapshot = peko_session::EnvironmentSnapshot {
            runtime_environment: "test-os".to_string(),
        };
        let (driven, ()) = tokio::join!(
            f.driver
                .compact_mid_turn(messages, &f.session, &on_event, "run-1", snapshot,),
            responder
        );
        driven
    }

    fn text_contains(messages: &[LlmMessage], needle: &str) -> usize {
        messages
            .iter()
            .filter(|m| {
                m.content.iter().any(|b| {
                    matches!(b, peko_message::ContentBlock::Text { text } if text.contains(needle))
                })
            })
            .count()
    }

    /// Fix 2 regression: mid-turn compaction must not duplicate the
    /// summary. The result poll installs the worker's compacted list
    /// (summary included); the driver then splices ONLY the
    /// environment snapshot above the last user message.
    #[tokio::test]
    async fn mid_turn_compaction_installs_summary_once_and_splices_snapshot() {
        let mut f = fixture(false, false);
        let mut messages = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::user("older question"),
            LlmMessage::assistant("older answer"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];
        let original_len = messages.len();

        // The worker's compacted list: older turns collapsed into the
        // summary; the current turn (user + assistant + tool result)
        // survives in the kept tail.
        let compacted = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::system("[Conversation Summary - 3 messages]:\nsummary text"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];
        let compacted_len = compacted.len();

        let mutated = drive_mid_turn(&mut f, &mut messages, completed_response(compacted, 3))
            .await
            .unwrap();

        assert!(mutated, "mid-turn compaction should report a mutation");
        assert_eq!(
            text_contains(&messages, "[Conversation Summary - 3 messages]:"),
            1,
            "summary must appear exactly once: {messages:?}"
        );
        assert_eq!(text_contains(&messages, "## Environment Snapshot"), 1);
        // Compacted list + one spliced snapshot message.
        assert_eq!(messages.len(), compacted_len + 1);
        assert!(
            messages.len() < original_len + 2,
            "older turns must be collapsed, not retained"
        );
        // Snapshot sits directly above the last user message; the
        // in-flight tool-call / tool-result pair stays at the tail.
        let snapshot_idx = messages
            .iter()
            .position(|m| {
                m.content.iter().any(|b| {
                    matches!(b, peko_message::ContentBlock::Text { text } if text.contains("## Environment Snapshot"))
                })
            })
            .expect("snapshot present");
        assert_eq!(
            messages[snapshot_idx + 1].role,
            peko_message::MessageRole::User
        );
        assert_eq!(
            messages.last().expect("tail").role,
            peko_message::MessageRole::Tool
        );
    }

    /// Fix 2 fallback: no user message in the compacted list. The
    /// snapshot goes right below the system prompt, which must stay first,
    /// and the summary still appears once.
    #[tokio::test]
    async fn mid_turn_compaction_without_user_message_keeps_the_prompt_first() {
        let mut f = fixture(false, false);
        let mut messages = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::assistant("orphaned answer"),
        ];

        let compacted = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::system("[Conversation Summary - 2 messages]:\nsummary text"),
            LlmMessage::assistant("orphaned answer"),
        ];

        let mutated = drive_mid_turn(&mut f, &mut messages, completed_response(compacted, 2))
            .await
            .unwrap();

        assert!(mutated);
        assert_eq!(text_contains(&messages, "[Conversation Summary"), 1);
        assert_eq!(text_contains(&messages, "## Environment Snapshot"), 1);
        assert!(
            messages[1].content.iter().any(|b| {
                matches!(b, peko_message::ContentBlock::Text { text } if text.contains("## Environment Snapshot"))
            }),
            "snapshot must follow the prompt when there is no user message: {messages:?}"
        );
    }

    /// Fix #4: the driver hydrates the backend from the
    /// session-persisted quota state exactly once per run, before the
    /// first gate check.
    #[tokio::test]
    async fn driver_hydrates_backend_from_session_state_once_per_run() {
        let mut f = fixture(false, false);
        let persisted = peko_session::compaction::CompactionLimitsState {
            compaction_count: 7,
            last_compaction_at_ms: Some(123),
            consecutive_useless: 2,
            consecutive_failures: 1,
        };
        *f.session.limits.lock().expect("limits mutex poisoned") = persisted;

        let mut messages = small_messages();
        let on_event = event_sink(&f.events);
        for _ in 0..2 {
            f.driver
                .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
                .await
                .unwrap();
        }

        let hydrated = f.backend.hydrated.lock().expect("hydrated mutex poisoned");
        assert_eq!(
            hydrated.as_slice(),
            &[persisted],
            "backend must be hydrated exactly once, with the persisted state"
        );
    }

    /// Fix #4: after a Completed compaction the driver persists the
    /// worker's quota state back onto the session.
    #[tokio::test]
    async fn driver_persists_worker_state_after_completed_compaction() {
        let mut f = fixture(false, false);
        let worker_state = peko_session::compaction::CompactionLimitsState {
            compaction_count: 3,
            last_compaction_at_ms: Some(42),
            consecutive_useless: 3,
            consecutive_failures: 0,
        };
        *f.backend
            .worker_state
            .lock()
            .expect("worker_state mutex poisoned") = worker_state;

        let mut messages = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::user("older question"),
            LlmMessage::assistant("older answer"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];
        let compacted = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::system("[Conversation Summary - 3 messages]:\nsummary text"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];

        let mutated = drive_mid_turn(&mut f, &mut messages, completed_response(compacted, 3))
            .await
            .unwrap();
        assert!(mutated);

        let stored = f
            .session
            .stored_states
            .lock()
            .expect("stored_states mutex poisoned");
        assert_eq!(
            stored.as_slice(),
            &[worker_state],
            "worker quota state must be persisted after Completed"
        );
    }

    /// ADR-051 D4 (live path): when the session renders an
    /// archived-pages catalog after the boundary is recorded, the
    /// driver appends it to the installed summary message — the same
    /// text the resume path
    /// (`peko_session::compaction_summary_message`) reconstructs from
    /// the stored events.
    #[tokio::test]
    async fn completed_compaction_appends_archived_pages_footer() {
        let mut f = fixture(false, false);
        *f.session.footer.lock().expect("footer mutex poisoned") = Some(
            "<archived-pages>\nThis session has 1 archived page(s) from earlier compactions:\n- page 1 (compaction #1, ~1k tokens): \"older question\"\nUse the session tool's read_page / search_pages actions to retrieve archived content.\n</archived-pages>"
                .to_string(),
        );

        let mut messages = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::user("older question"),
            LlmMessage::assistant("older answer"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];
        let compacted = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::system("[Conversation Summary - 3 messages]:\nsummary text"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];

        let mutated = drive_mid_turn(&mut f, &mut messages, completed_response(compacted, 3))
            .await
            .unwrap();
        assert!(mutated);

        // Exactly one summary message, and the footer rides it.
        assert_eq!(text_contains(&messages, "<archived-pages>"), 1);
        let summary = messages
            .iter()
            .find_map(|m| {
                m.content.iter().find_map(|b| match b {
                    peko_message::ContentBlock::Text { text }
                        if text.starts_with(peko_session::COMPACTION_SUMMARY_PREFIX) =>
                    {
                        Some(text.as_str())
                    }
                    _ => None,
                })
            })
            .expect("summary message present");
        assert!(
            summary.ends_with("</archived-pages>"),
            "footer must be appended to the summary text: {summary}"
        );
        // The pinned system prompt is untouched.
        assert!(
            !messages[0].content.iter().any(|b| matches!(
                b,
                peko_message::ContentBlock::Text { text } if text.contains("<archived-pages>")
            )),
            "system prompt must not gain the footer"
        );
    }

    /// ADR-051 D4: without archived pages (`footer = None`, the
    /// trait default for boundary-less sessions) the installed summary
    /// text is byte-identical to what the worker produced.
    #[tokio::test]
    async fn completed_compaction_without_archived_pages_has_no_footer() {
        let mut f = fixture(false, false);

        let mut messages = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::user("older question"),
            LlmMessage::assistant("older answer"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];
        let compacted = vec![
            LlmMessage::system("system prompt"),
            LlmMessage::system("[Conversation Summary - 3 messages]:\nsummary text"),
            LlmMessage::user("current question"),
            LlmMessage::assistant("calling a tool"),
            tool_result_message(),
        ];

        let mutated = drive_mid_turn(&mut f, &mut messages, completed_response(compacted, 3))
            .await
            .unwrap();
        assert!(mutated);
        assert_eq!(text_contains(&messages, "<archived-pages>"), 0);
        assert_eq!(
            text_contains(
                &messages,
                "[Conversation Summary - 3 messages]:\nsummary text"
            ),
            1,
            "summary text unchanged when there is nothing to catalog"
        );
    }

    /// A chat that summaries do not make smaller is left alone after a
    /// tool round too, not only at the start of one.
    #[tokio::test]
    async fn mid_turn_stops_after_useless_summaries() {
        let mut f = fixture(false, false);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        *f.backend
            .worker_state
            .lock()
            .expect("worker_state mutex poisoned") =
            peko_session::compaction::CompactionLimitsState {
                compaction_count: 5,
                last_compaction_at_ms: Some(u64::try_from(now.as_millis()).unwrap()),
                consecutive_useless: 5,
                consecutive_failures: 0,
            };
        let on_event = event_sink(&f.events);
        let mut messages = small_messages();
        let snapshot = peko_session::EnvironmentSnapshot {
            runtime_environment: "test-os".to_string(),
        };
        assert!(!f
            .driver
            .compact_mid_turn(&mut messages, &f.session, &on_event, "run-1", snapshot)
            .await
            .unwrap());
        assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), 0);
    }

    /// Nor is a provider that just failed asked again after every tool
    /// round. The stub's gate stands for the back-off.
    #[tokio::test]
    async fn mid_turn_waits_out_the_back_off_after_a_failure() {
        for (gate, failures, asked) in [(false, 1, 0), (true, 1, 1), (false, 0, 1)] {
            let mut f = fixture(false, gate);
            f.backend.worker_state.lock().unwrap().consecutive_failures = failures;
            let on_event = event_sink(&f.events);
            let mut messages = small_messages();
            let snapshot = peko_session::EnvironmentSnapshot {
                runtime_environment: "test-os".to_string(),
            };
            let turn =
                f.driver
                    .compact_mid_turn(&mut messages, &f.session, &on_event, "run-1", snapshot);
            // The stub never answers one that was asked for.
            let _ = tokio::time::timeout(Duration::from_millis(300), turn).await;
            assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), asked);
        }
    }

    /// The prompt and the tools take what the provider counted beyond the
    /// messages. When that alone is over the limit nothing is asked for,
    /// and nothing is said, unless the peko asked for the summary.
    #[tokio::test]
    async fn no_summary_when_the_messages_are_not_what_is_too_long() {
        for (window, percent, counted, forced, asked) in [
            (48_000, 80, 34_000, false, 0),
            (48_000, 80, 34_000, true, 1),
            (32_000, 80, 15_000, false, 0),
            (64_000, 80, 34_000, false, 1),
            // An owner who wants summaries early still gets them.
            (200_000, 25, 34_000, false, 1),
        ] {
            let mut f = fixture(forced, true);
            f.driver.config.auto_threshold_percent = percent;
            f.driver.context_window = window;
            let on_event = event_sink(&f.events);
            let mut messages = small_messages();
            messages[1].usage = Some(peko_message::TokenUsage {
                input: counted,
                ..Default::default()
            });
            f.driver
                .check_and_compact(&mut messages, &f.session, &on_event, "run-1")
                .await
                .unwrap();
            assert_eq!(f.backend.request_calls.load(Ordering::SeqCst), asked);
            assert_eq!(f.events.lock().unwrap().len(), asked);
        }
    }

    /// Fix #4: a Failed response also syncs the worker state (the
    /// failure stamps the cooldown + bumps consecutive failures).
    #[tokio::test]
    async fn driver_persists_worker_state_after_failed_compaction() {
        let mut f = fixture(false, true);
        let worker_state = peko_session::compaction::CompactionLimitsState {
            compaction_count: 1,
            last_compaction_at_ms: Some(42),
            consecutive_useless: 1,
            consecutive_failures: 2,
        };
        *f.backend
            .worker_state
            .lock()
            .expect("worker_state mutex poisoned") = worker_state;

        let mut messages = small_messages();
        let mutated = drive_mid_turn(
            &mut f,
            &mut messages,
            CompactionResponse::Failed("provider down".to_string()),
        )
        .await
        .unwrap();
        assert!(!mutated, "failed compaction must not mutate messages");

        let stored = f
            .session
            .stored_states
            .lock()
            .expect("stored_states mutex poisoned");
        assert_eq!(
            stored.as_slice(),
            &[worker_state],
            "worker quota state must be persisted after Failed"
        );
    }
}
