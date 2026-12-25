//! Pure-data types for the compaction subsystem.
//!
//! Phase 7 promotes these into the `peko-session` crate. The
//! persistence layer owns the data layout (`CompactionEntry`,
//! `CompactionState`, `ContextUsageEstimate`, `CompactionResult`,
//! `CompactionRequest`, `CompactionResponse`,
//! `CompactionConfig`), so they live alongside the persistence impl
//! that produces and consumes them. `peko-engine` re-exports them
//! at its crate root (`peko_engine::{CompactionConfig, ...}`).
//!
//! Phase 9b.N.4 lifted these out of `src/session/compaction.rs` and
//! `src/session/compaction/background.rs` so the `CompactionDriver`
//! could build them without a root dependency. Phase 7 moves them one
//! step further — into the crate that owns the persistence impl
//! itself.

use peko_message::{LlmMessage, TokenUsage};
use serde::{Deserialize, Serialize};
use std::time::{Duration, UNIX_EPOCH};

/// Identifies which point in the agentic loop fired a compaction.
///
/// Distinct phases let downstream consumers (hooks, audit logs,
/// observability) reason about *why* a compaction happened — pre-turn
/// compactions happen at the top of an iteration against the full
/// conversation, while mid-turn compactions happen after tool
/// execution and preserve the current tool-call / tool-result pair
/// intact. Pre-PR-3 JSONL that has no `phase` field reads as
/// [`CompactionPhase::PreTurn`] (the serde default), which matches the
/// pre-PR-3 behaviour exactly (compaction was always top-of-iteration).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    /// Compaction fired at the top of an iteration (before any LLM
    /// call). The pre-PR-3 trigger; still the common case. The
    /// resulting summary message is injected at the top of
    /// `messages` (after the initial system prompt).
    PreTurn,
    /// Compaction fired mid-iteration, after tool execution and
    /// before the next LLM call. Used when the post-tool-result
    /// context window approaches the limit. The resulting summary
    /// message is injected **above the last real user message** so
    /// the current tool-call / tool-result pair stays intact.
    MidTurn,
    /// Compaction fired by an explicit, out-of-band request (the
    /// `Agent` tool's `compact` action, a `/compact` slash command,
    /// etc.). Same injection position as pre-turn. Wired 2026-09-05:
    /// the compact action starts a continuation run with a run-scoped
    /// force-compact flag; the driver consumes it on the first
    /// iteration and fires with this phase (bypassing the threshold /
    /// cooldown / useless-summary gates — the request is explicit).
    StandaloneTurn,
}

impl Default for CompactionPhase {
    /// Defaults to `PreTurn` so pre-PR-3 JSONL entries (no `phase`
    /// field) read back as the phase they were created under.
    fn default() -> Self {
        Self::PreTurn
    }
}

impl CompactionPhase {
    /// Human-readable label for logs / audit events.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PreTurn => "pre_turn",
            Self::MidTurn => "mid_turn",
            Self::StandaloneTurn => "standalone_turn",
        }
    }
}

/// Compaction configuration
///
/// User-tunable settings read from `~/.peko/config.toml` under the
/// `[compaction]` block. See `load_compaction_config()` in this crate
/// for the loader.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionConfig {
    /// Enable auto-compaction
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Auto-compaction trigger threshold as percent of context window (0-100)
    #[serde(default = "default_auto_threshold_percent")]
    pub auto_threshold_percent: u8,
    /// Tokens to reserve for LLM response headroom
    #[serde(default = "default_reserve_tokens")]
    pub reserve_tokens: usize,
    /// Minimum recent conversation to preserve during compaction
    #[serde(default = "default_keep_recent_tokens")]
    pub keep_recent_tokens: usize,
    /// Cooldown between compactions in seconds
    #[serde(default = "default_cooldown_seconds")]
    pub cooldown_seconds: u64,
}

fn default_enabled() -> bool {
    true
}

fn default_auto_threshold_percent() -> u8 {
    85
}

fn default_reserve_tokens() -> usize {
    16_384
}

fn default_keep_recent_tokens() -> usize {
    20_000
}

fn default_cooldown_seconds() -> u64 {
    60
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            auto_threshold_percent: default_auto_threshold_percent(),
            reserve_tokens: default_reserve_tokens(),
            keep_recent_tokens: default_keep_recent_tokens(),
            cooldown_seconds: default_cooldown_seconds(),
        }
    }
}

/// A compaction entry in the conversation history
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEntry {
    /// When compaction occurred
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Summary text (structured format)
    pub summary: String,
    /// Entry ID of first kept message (for reference)
    pub first_kept_entry_id: String,
    /// Number of messages that were compacted
    pub messages_compacted: usize,
    /// Roughly what the model was sent before, tool results included
    pub tokens_before: usize,
    /// The same for the messages that replaced them: the system prompt,
    /// the summary and the recent messages kept
    pub tokens_after: usize,
    /// Compaction number (1st, 2nd, etc.)
    pub compaction_number: usize,
    /// Which point in the agentic loop fired this compaction. PR 3
    /// distinguishes [`CompactionPhase::PreTurn`] (top-of-iteration,
    /// pre-PR-3 default) from [`CompactionPhase::MidTurn`] (after
    /// tool execution, before the next LLM call).
    /// `#[serde(default)]` keeps pre-PR-3 JSONL entries compatible
    /// (missing field reads as `PreTurn`).
    #[serde(default)]
    pub phase: CompactionPhase,
    /// Tracked file operations from compacted messages.
    ///
    /// Phase 9b.N.4 widened this from
    /// `summary_format::CompactionDetails` to
    /// `serde_json::Value` so the orchestrator can store/persist
    /// the value without depending on the root-owned summary
    /// helper. Hooks see `serde_json::Value` blobs and degrade
    /// gracefully if the structure changes. The `summary_format`
    /// module (still in this crate) owns the strongly-typed
    /// `CompactionDetails` and is consumed only inside
    /// `Compactor::compact`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Tracks compaction state for a session
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompactionState {
    /// Number of compactions performed
    pub compaction_count: usize,
    /// Total tokens saved through compaction
    pub total_tokens_saved: usize,
    /// Last compaction timestamp
    pub last_compaction_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Detailed token usage estimate with breakdown (F21 hybrid estimator).
#[derive(Debug, Clone)]
pub struct ContextUsageEstimate {
    /// Total estimated tokens
    pub tokens: usize,
    /// Tokens from the last assistant usage record
    pub usage_tokens: usize,
    /// Tokens estimated for trailing messages after last usage
    pub trailing_tokens: usize,
    /// Index of the last assistant message with usage data
    pub last_usage_index: Option<usize>,
}

/// Result of a compaction operation.
///
/// `details` is `serde_json::Value` to avoid a hard dep on the
/// `summary_format::CompactionDetails` type from the orchestrator's
/// hot path (the orchestrator just forwards the value into the
/// session log). Strongly-typed access goes through
/// `serde_json::from_value::<summary_format::CompactionDetails>(v)`.
#[derive(Debug, Clone)]
pub struct CompactionResult {
    /// Messages after compaction (summary + kept messages)
    pub messages: Vec<LlmMessage>,
    /// Compaction entry for persistence
    pub entry: CompactionEntry,
    /// State update
    pub state: CompactionState,
    /// Token usage consumed by the summarization LLM call(s).
    /// Previously dropped on the floor; tracked here so the engine
    /// loop can add it to `total_usage` for accurate downstream
    /// quota / billing accounting.
    pub usage: TokenUsage,
}

/// Persisted per-session compaction quota state (compaction audit
/// fix #4).
///
/// Lives on the session index entry (`SessionEntry`) so the per-run
/// `BackgroundCompactor` hydrates from it at run start and syncs back
/// on every mutation — making `cooldown_seconds` and the stop after
/// useless summaries per-session rather than per-run, and making the JSONL boundary
/// event's `compaction_number` a per-session sequence.
///
/// All fields default to zero / `None`, so a session without
/// persisted state (or an old index entry) reads as "never
/// compacted".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionLimitsState {
    /// Successful compactions recorded for this session. Also the
    /// source of the per-session `compaction_number` sequence.
    pub compaction_count: u32,
    /// Last compaction attempt (success or failure) as epoch
    /// milliseconds; drives the cross-run cooldown / failure backoff.
    pub last_compaction_at_ms: Option<u64>,
    /// Summaries in a row that did not make the conversation smaller.
    pub consecutive_useless: u32,
    /// Consecutive failed attempts; drives the escalating failure
    /// backoff (`failure_backoff_seconds` in `background.rs`).
    pub consecutive_failures: u32,
}

/// Useless summaries in a row after which a session is left alone.
const MAX_CONSECUTIVE_USELESS: u32 = 5;

/// How long it is left alone. The chat may have grown since, so it is
/// tried again after this.
const USELESS_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

impl CompactionLimitsState {
    /// Whether summarizing this session is not worth a model call for
    /// now: the last few tries did not make it smaller, and the latest
    /// was less than a day ago.
    #[must_use]
    pub fn gave_up(&self) -> bool {
        self.consecutive_useless >= MAX_CONSECUTIVE_USELESS
            && self.last_compaction_at_ms.is_some_and(|ms| {
                let last = UNIX_EPOCH + Duration::from_millis(ms);
                last.elapsed().unwrap_or(Duration::ZERO) < USELESS_RETRY_AFTER
            })
    }
}

/// Request envelope passed to the [`super::CompactorBackend`].
///
/// This is the **public** shape — the orchestrator constructs one of
/// these per call and hands it to the backend. The internal
/// `background::CompactionRequest` (which carries the
/// `response_tx: oneshot::Sender<CompactionResponse>`) is the
/// worker-channel plumbing and stays inside `background.rs`. The
/// backend wrapper attaches the `response_tx` before forwarding, so
/// it stays internal to `background.rs`. Phase 7 deliberately does
/// not lift the internal type to keep the trait port minimal.
#[derive(Debug, Clone)]
pub struct CompactionRequest {
    /// Messages to potentially compact
    pub messages: Vec<LlmMessage>,
    /// Previous summary for cumulative updates (None for initial)
    pub previous_summary: Option<String>,
    /// Which phase triggered this compaction (PR 3). The
    /// `BackgroundCompactor` worker stamps this onto the resulting
    /// `CompactionEntry.phase` and `CompactionDetails.phase` so
    /// downstream consumers can tell pre-turn summaries from
    /// mid-turn ones. Defaults to [`CompactionPhase::PreTurn`] to
    /// match pre-PR-3 call sites that construct a request without
    /// specifying a phase.
    pub phase: CompactionPhase,
    /// How much of the recent conversation to keep as it is, in tokens.
    pub keep_recent_tokens: usize,
    /// What the messages may take for the summary to have helped
    /// ([`super::room_for_messages`]).
    pub room: usize,
}

/// Completion outcome from the `BackgroundCompactor` worker.
///
/// The orchestrator polls the oneshot receiver and pattern-matches
/// on this enum. Variants:
///
/// - `Completed(CompactionResult)` — compactor produced a summary;
///   the orchestrator folds the result into `messages`, records the
///   entry into the session, and emits the post-compaction hook.
/// - `NotNeeded` — compactor decided no compaction was required.
/// - `Skipped(reason)` — compactor skipped (e.g. cooldown active,
///   quota reached). Reason is a free-form debug string.
/// - `Failed(err)` — compactor errored; surfaced as a warn log.
///   `err` is the formatted error message (the orchestrator treats
///   it as opaque display text).
#[derive(Debug, Clone)]
pub enum CompactionResponse {
    Completed(CompactionResult),
    NotNeeded,
    Skipped(String),
    Failed(String),
}
