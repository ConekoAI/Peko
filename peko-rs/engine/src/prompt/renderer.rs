//! Per-turn system prompt renderer.
//!
//! [`PromptRenderer`] is the single source of truth for the system prompt.
//! The loop renders [`PromptRenderer::render_cache_stable`] once per run
//! and freezes the result as `messages[0]`; per-iteration volatile
//! context (clock, memory, session context, workspace catalogs,
//! iteration budget, one-shot banners) is rendered by
//! [`PromptRenderer::render_runtime_context`] and appended by the loop
//! as a user-role `<runtime-context>` message at the TAIL of the
//! conversation. The renderer reaches tools through `Arc<dyn ToolFunnel>`,
//! not core's `ToolingRuntime`.
//!
//! ## Design
//!
//! - **Frozen system prompt + tail injection.** Both Anthropic explicit
//!   `cache_control` breakpoints and OpenAI/DeepSeek automatic prefix
//!   caching match from the front of the payload, so the head must be
//!   byte-stable across iterations. The old scheme concatenated a
//!   volatile suffix (`{{current_time}}`, `{{iteration_budget}}`, ...)
//!   into `messages[0]` every iteration, which mutated the head and
//!   destroyed prefix caching for the ENTIRE history. The 2026-09-10
//!   fix freezes `messages[0]` and moves volatile context to an
//!   append-only tail message with per-section change detection
//!   ([`RuntimeContextState`]) so large rarely-changing sections are
//!   not re-injected. Matches the codex / kimi-code / deepseek-harness
//!   layout.
//! - **Stateless renderer.** The renderer carries no per-iteration
//!   state. The capability-diff tracker and the runtime-context
//!   change-detection state live on the loop and are passed in.
//! - **Parallel hook dispatch.** The per-turn `SessionContextBuild` /
//!   `skills` / `agents` hooks all fire concurrently. Each handler is wrapped
//!   in a 2-second timeout; a slow or stuck handler soft-fails to empty so
//!   a single misbehaving extension can't stall the loop. The `tools`
//!   section is intentionally not dispatched — tool catalogs travel on
//!   the wire as the `tools[]` JSON-schema array (see
//!   `crate::tooling::ToolingSeam::list_tool_definitions` and
//!   `list_tool_definitions_for` in
//!   `peko_core::extensions::framework::core::registry`).
//! - **`skills` / `roles` / `workflows` ride the tail.** These sections render
//!   in the runtime-context message ([`PromptRenderer::render_runtime_context`]),
//!   not the frozen system prompt, so agents/skills/workflows added to the
//!   workspace appear on the very next iteration while `messages[0]`
//!   stays byte-identical for the provider prefix cache. Per-section
//!   change detection means the catalogs are only re-injected when the
//!   scan result actually changes.
//! - **`mcp_context` rides the tail.** The principal's MCP service status
//!   and server instructions arrive as the catalog-bound `mcp_context`
//!   section of
//!   [`ToolFunnel::render_prompt_sections`](crate::tooling::ToolFunnel::render_prompt_sections)
//!   and render through the custom-section path of
//!   [`PromptRenderer::render_runtime_context`]. Server state changes
//!   mid-run, so it never enters the frozen prefix; the retired
//!   `{{mcp_context}}` marker is stripped like any unknown token.
//! - **`remove_missing=true` for placeholders.** Templates that omit
//!   any of the four control-surface placeholders get no section.
//!
//! ## Backward compatibility
//!
//! JSONL sessions written before this refactor may still contain
//! `MessageV2{role:"system"}` events. The loop overwrites `messages[0]`
//! on iteration 1, so a stale system message from disk is harmlessly
//! replaced. The renderer is also the right place to add a "stale
//! persisted system" warning later if telemetry warrants it.

use super::context::{render_quota_tripped_section, IterationBudgetState, TurnPromptContext};
use super::memory::{HotKb, KB_SCOPE_UNRESTRICTED};
use super::placeholder::{replace_placeholders, Placeholder};
use crate::tooling::{PromptSectionRequest, PromptSections, ToolingSeam};
use chrono::{Local, Utc};
use std::collections::HashMap;
use std::sync::Arc;

/// Renders the system prompt for one iteration.
///
/// Constructed once per agentic loop and shared across iterations. Cheap
/// to construct — just an `Arc` clone of the tooling seam (ADR-066 P3:
/// `crate::tooling::ToolingSeam`, implemented by root's
/// `ToolingRuntime`).
#[derive(Clone)]
pub struct PromptRenderer {
    tooling: Arc<dyn ToolingSeam>,
}

impl PromptRenderer {
    /// Create a new renderer bound to the tooling seam.
    #[must_use]
    pub fn new(tooling: Arc<dyn ToolingSeam>) -> Self {
        Self { tooling }
    }

    /// Render the system prompt for one iteration.
    ///
    /// Dispatches the hook-driven sections plus `SessionContextBuild`
    /// in parallel (each with a 2s timeout) and assembles the final body
    /// via [`replace_placeholders`] with `remove_missing=true`.
    #[tracing::instrument(skip(self, ctx), fields(agent = %ctx.role_name, iteration = ?ctx.iteration_budget.map(|i| i.iteration)))]
    pub async fn render_for_iteration(&self, ctx: &TurnPromptContext) -> String {
        // Empty body short-circuits to the one-line identity fallback so
        // callers that author agents without a body still get a
        // well-formed message.
        if ctx.body.trim().is_empty() {
            return format!("You are {}.", ctx.role_name);
        }

        // ADR-066 P3: one aggregated call renders the sections
        // (providers + workspace-hook binds; 2s soft-fail per leg inside
        // the impl).
        let section_request = PromptSectionRequest {
            catalog_binding: None,
            principal_id: ctx.principal_id.clone(),
            workspace: ctx.workspace.to_string_lossy().to_string(),
            session_id: ctx.session_id.clone(),
            acting_for: ctx.acting_for.clone(),
            project_file: None,
        };
        let rendered = self.tooling.render_prompt_sections(&section_request).await;
        let skills = rendered.get("skills").unwrap_or("").to_string();
        let agents = rendered.get("roles").unwrap_or("").to_string();
        let session_ctx = rendered.get("session_context").unwrap_or("").to_string();

        let hot = load_hot_kb(ctx, &rendered);

        let values = build_placeholder_values(ctx, &skills, &agents, &session_ctx, &hot);
        replace_placeholders(&ctx.body, &values, true)
    }

    /// F23: render the cache-stable system prompt.
    ///
    /// Includes the agent body and the inline identity / runtime /
    /// sandbox fields — i.e. everything that is
    /// byte-stable across iterations within a session unless the profile
    /// mutates. Excludes per-iteration fields like `{{iteration_budget}}`,
    /// `{{quota_tripped}}`, `{{session_context}}`, `{{memory}}`,
    /// `{{current_time}}`, `{{soft_cancel}}`, and
    /// control banners (those go in the tail runtime-context
    /// message — see [`render_runtime_context`]).
    /// `{{timezone}}` is retired from the per-turn context (redundant
    /// with `{{current_time}}`); it still resolves in
    /// [`render_for_iteration`] for legacy templates.
    /// `{{skills}}`, `{{agents}}`, and the MCP service context also go
    /// in [`render_runtime_context`]: they are live catalogs,
    /// so rendering them in the tail message lets new workspace files
    /// appear on the next iteration while the frozen system prompt
    /// stays byte-identical for the provider prefix cache. Tool
    /// catalogs are not part of the system prompt; they reach the model
    /// on the wire as the `tools[]` JSON-schema array.
    ///
    /// The engine loop renders this once per run, caches the string in
    /// an `Arc<String>`, and freezes it as `messages[0]` — it is never
    /// rebuilt mid-run. Adapter cache markers on this fully-static
    /// prompt give the provider byte-identical prefix matching
    /// turn-over-turn.
    #[tracing::instrument(skip(self, ctx), fields(agent = %ctx.role_name))]
    pub async fn render_cache_stable(&self, ctx: &TurnPromptContext) -> String {
        let values = build_stable_placeholder_values(ctx);
        let rendered = replace_placeholders(&ctx.body, &values, true);
        append_missing_stable_sections(&ctx.body, rendered, &values)
    }

    /// Render the per-iteration runtime-context message body.
    ///
    /// Complements [`render_cache_stable`]: produces the volatile
    /// context that used to ride in the system prompt's per-turn
    /// suffix (`{{current_time}}`, `{{memory}}`,
    /// `{{session_context}}`, `{{agents}}`, `{{skills}}`,
    /// `{{iteration_budget}}`, `{{quota_tripped}}`, `{{soft_cancel}}`,
    /// runtime sections). The engine loop appends the returned
    /// string as a user-role message at the TAIL of the conversation,
    /// so `messages[0]` stays byte-identical across iterations and the
    /// provider's front-anchored prefix cache (Anthropic explicit
    /// breakpoints, OpenAI/DeepSeek automatic) keeps hitting.
    ///
    /// Section injection policy:
    ///
    /// - **Always** (tiny): the iteration-budget line.
    /// - **On change**: principal identity, current time (minute
    ///   granularity, so it changes at most once a minute), memory,
    ///   session context, and the agents/skills workspace catalogs.
    ///   Each section's rendered text is value-compared against the
    ///   last injected value carried in `state`; only changed sections
    ///   are re-injected, so large rarely-changing sections (memory,
    ///   catalogs) don't bloat every iteration. ADR-052 D2: a
    ///   re-injection carries an "_Updated — replaces…_" notice and a
    ///   section that turns empty is retracted once with a "_… no
    ///   longer applies._" notice (`CurrentTime` exempt — it changes
    ///   every minute). Workspace-hook prompt sections (ADR-052 D6,
    ///   `PromptSection` binds) follow the same on-change policy under
    ///   their own names.
    /// - **Event-edged**: `quota_tripped`, `soft_cancel`,
    ///   banners — included only when the corresponding
    ///   `TurnPromptContext` field fires (the loop computes the rising
    ///   edges upstream).
    ///
    /// Returns `None` when no section is due this iteration (in
    /// practice only possible when `iteration_budget` is unset, since
    /// that line is always included when present). The body is wrapped
    /// in a `<runtime-context>...</runtime-context>` envelope.
    ///
    /// `{{quota_state}}` was retired 2026-09-09 — the principal's live
    /// quota snapshot now lives on the `Session` tool's `status` action
    /// (`QuotaSnapshot`). `{{quota_tripped}}` stays as a single-shot
    /// rising-edge banner (mirrors `{{soft_cancel}}`) so the agent
    /// still sees an advisory the moment the principal trips.
    #[tracing::instrument(skip(self, ctx, state), fields(agent = %ctx.role_name, iteration = ?ctx.iteration_budget.map(|i| i.iteration)))]
    pub async fn render_runtime_context(
        &self,
        ctx: &TurnPromptContext,
        state: &mut RuntimeContextState,
    ) -> Option<String> {
        // ADR-066 P3: one aggregated call renders every section —
        // built-in providers plus workspace-hook `PromptSection` binds
        // (custom sections included). Each leg keeps its own 2s
        // soft-fail inside the impl. The providers cache their scans
        // (keyed on file-level `(mtime, len)` stats), so rendering every
        // iteration purely for the change compare is cheap. `identity`
        // soft-fails to empty when no provider is registered — the
        // section then simply doesn't ride.
        let rendered = self
            .tooling
            .render_prompt_sections(&PromptSectionRequest {
                catalog_binding: None,
                principal_id: ctx.principal_id.clone(),
                workspace: ctx.workspace.to_string_lossy().to_string(),
                session_id: ctx.session_id.clone(),
                acting_for: ctx.acting_for.clone(),
                project_file: ctx
                    .project_instructions
                    .as_ref()
                    .map(|(path, _)| path.into()),
            })
            .await;
        let identity = rendered.get("identity").unwrap_or("").to_string();
        let agents = rendered.get("roles").unwrap_or("").to_string();
        let skills = rendered.get("skills").unwrap_or("").to_string();
        let workflows = rendered.get("workflows").unwrap_or("").to_string();
        let session_ctx = rendered.get("session_context").unwrap_or("").to_string();
        let plans = rendered.get("plans").unwrap_or("").to_string();
        let conversation_notes = rendered.get(CONVERSATION_NOTES_SECTION).unwrap_or("");
        let conversation_files = rendered.get(CONVERSATION_FILES_SECTION).unwrap_or("");

        // ADR-055 D2: the hot kb set loads once per render under its
        // shared byte budget.
        let hot = load_hot_kb(ctx, &rendered);

        let mut sections: Vec<String> = Vec::new();

        // On-change sections. A changed section is re-injected with an
        // "Updated — replaces…" notice; a section that turns empty is
        // retracted once with a "no longer applies" notice instead of
        // vanishing silently (ADR-052 D2, codex-style diff semantics).
        // `CurrentTime` is exempt (it changes every minute; notices
        // would be noise).
        if let Some(section) =
            state.take_changed(SectionSlot::Identity, format_identity_section(&identity))
        {
            sections.push(section);
        }
        // ADR-147 D4: the conversation's own folder. Its two shown files
        // and the list of its others are sections of their own, so a
        // changed note re-sends the note and not the identity block.
        if let Some(section) = state.take_changed(
            SectionSlot::ConversationNotes,
            format_conversation_notes_section(conversation_notes),
        ) {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(
            SectionSlot::ConversationFiles,
            format_conversation_files_section(conversation_files),
        ) {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(SectionSlot::CurrentTime, render_current_time()) {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(SectionSlot::Memory, format_memory_section(&hot))
        {
            sections.push(section);
        }
        // ADR-052 T0 prose-conventions layer: the principal's shared
        // behavioral rulebook (`kb/CONVENTIONS.md`) — rides to EVERY
        // agent in the tree, on-change like memory. Absence renders
        // empty (presence = visibility); genesis seeds it for new
        // principals.
        if let Some(section) =
            state.take_changed(SectionSlot::Conventions, format_conventions_section(&hot))
        {
            sections.push(section);
        }
        // ADR-055 D2/D8: the kb map plus the role note for the named
        // role (the group note left the prompt with ADR-147 D6). On-change tail sections like memory;
        // absence renders empty, which the tracker retracts.
        if let Some(section) =
            state.take_changed(SectionSlot::KbIndex, format_kb_index_section(&hot))
        {
            sections.push(section);
        }
        // ADR-129 D2: one line per memory file. After its first copy
        // in a run, a change sends only the changed lines.
        if let Some(section) = state.take_changed_memory_list(format_memory_list_section(&hot)) {
            sections.push(section);
        }
        if let Some(section) =
            state.take_changed(SectionSlot::RoleNote, format_role_note_section(ctx, &hot))
        {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(
            SectionSlot::ProjectContext,
            if may_show_project_file(ctx, rendered.get(PROJECT_SCOPE_SECTION)) {
                format_project_context_section(ctx)
            } else {
                String::new()
            },
        ) {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(
            SectionSlot::SessionContext,
            format_session_context_section(ctx, &session_ctx),
        ) {
            sections.push(section);
        }
        // The principal's open plans (owner runs only — the provider
        // renders nothing otherwise). On change, so a step marked done
        // mid-run re-injects the updated plan.
        if let Some(section) = state.take_changed(SectionSlot::Plans, format_plans_section(&plans))
        {
            sections.push(section);
        }
        if let Some(section) = state.take_changed(SectionSlot::Roles, format_roles_section(&agents))
        {
            sections.push(section);
        }
        if let Some(section) =
            state.take_changed(SectionSlot::Skills, format_skills_section(&skills))
        {
            sections.push(section);
        }
        if let Some(section) =
            state.take_changed(SectionSlot::Workflows, format_workflows_section(&workflows))
        {
            sections.push(section);
        }

        // ADR-052 D6: custom prompt sections contributed by workspace
        // hooks (`PromptSection` binds in `<workspace>/hooks/<id>/hook.toml`).
        // They arrive pre-rendered in the aggregated `rendered` set
        // (a hook augmenting a built-in name rides the built-in section
        // — no double dispatch). Each result rides the custom-section
        // change tracker, so unchanged custom sections cost zero tokens
        // after first injection, edits re-inject with the update notice,
        // and a hook that stops producing output retracts once.
        for (name, text) in rendered
            .sections
            .iter()
            .filter(|(name, _)| !BUILTIN_PROMPT_SECTIONS.contains(&name.as_str()))
        {
            let rendered = format_custom_section(name, text);
            if let Some(section) = state.take_changed_custom(name, rendered) {
                sections.push(section);
            }
        }

        // Always-on section: the iteration budget is one line, so it
        // rides every iteration and doubles as the turn heartbeat.
        if let Some(budget) = ctx.iteration_budget.as_ref() {
            sections.push(budget.render().trim_end().to_string());
        }

        // Event-edged sections: the loop sets these fields only on the
        // iteration the event fires.
        if ctx.quota_tripped {
            sections.push(render_quota_tripped_section().trim_end().to_string());
        }
        if ctx.soft_cancel_pending {
            sections.push(render_soft_cancel_section().trim_end().to_string());
        }
        if sections.is_empty() {
            return None;
        }
        Some(format!(
            "{RUNTIME_CONTEXT_OPEN}{}{RUNTIME_CONTEXT_CLOSE}",
            sections.join(SECTION_JOINER)
        ))
    }
}

/// The envelope around every tail runtime-context message. A run
/// recognizes the earlier copies in its history by it
/// ([`RuntimeContextState::from_history`]); steering and ingress text
/// cannot carry it (`neutralize_runtime_tags`).
const RUNTIME_CONTEXT_OPEN: &str = "<runtime-context>\n";
const RUNTIME_CONTEXT_CLOSE: &str = "\n</runtime-context>";
/// What joins the sections inside the envelope.
const SECTION_JOINER: &str = "\n\n";

/// The on-change sections tracked by [`RuntimeContextState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionSlot {
    Identity,
    ConversationNotes,
    ConversationFiles,
    CurrentTime,
    Memory,
    Conventions,
    KbIndex,
    MemoryList,
    RoleNote,
    ProjectContext,
    SessionContext,
    Plans,
    Roles,
    Skills,
    Workflows,
}

/// ADR-052 D6: prompt-section names the renderer dispatches as
/// built-ins. `registered_prompt_sections` names matching one of these
/// are deduped away — a workspace hook binding e.g. "roles" augments
/// the built-in catalog via registry aggregation and must not cause a
/// second dispatch under the custom-section path. The tooling runtime
/// dispatches exactly these names to its providers, plus any custom
/// workspace-hook names.
pub const BUILTIN_PROMPT_SECTIONS: [&str; 10] = [
    "identity",
    CONVERSATION_NOTES_SECTION,
    CONVERSATION_FILES_SECTION,
    "roles",
    "skills",
    "workflows",
    "session_context",
    "plans",
    KB_SCOPE_SECTION,
    PROJECT_SCOPE_SECTION,
];

/// The section holding a conversation's newest briefs and `NOTES.md`
/// (ADR-147 D2), for the turns of that conversation.
pub const CONVERSATION_NOTES_SECTION: &str = "conversation_notes";

/// The section listing the other files of a conversation's folder that
/// have a `description` (ADR-147 D3).
pub const CONVERSATION_FILES_SECTION: &str = "conversation_files";

/// The section that says which hot kb files the run may see (ADR-113
/// D6). It is never shown to the model: the renderer reads it to narrow
/// the hot set ([`HotKb::restricted_to`]). Its provider answers for every
/// run, the owner's included, so an empty one is a filter that failed.
pub const KB_SCOPE_SECTION: &str = "kb_scope";

/// The section that says whether the run may read the `AGENTS.md` found
/// for it: [`PROJECT_FILE_READABLE`] or [`PROJECT_FILE_WITHHELD`]. Never
/// shown to the model, like [`KB_SCOPE_SECTION`].
pub const PROJECT_SCOPE_SECTION: &str = "project_scope";
pub const PROJECT_FILE_READABLE: &str = "readable";
pub const PROJECT_FILE_WITHHELD: &str = "withheld";

impl SectionSlot {
    /// Human-readable section name used in the update/retraction
    /// notice lines (ADR-052 D2).
    fn label(self) -> &'static str {
        match self {
            SectionSlot::Identity => "principal identity",
            SectionSlot::ConversationNotes => "conversation notes",
            SectionSlot::ConversationFiles => "conversation files",
            SectionSlot::CurrentTime => "current time",
            SectionSlot::Memory => "memory",
            SectionSlot::Conventions => "conventions",
            SectionSlot::KbIndex => "kb index",
            SectionSlot::MemoryList => "memories",
            SectionSlot::RoleNote => "role note",
            SectionSlot::ProjectContext => "project instructions",
            SectionSlot::SessionContext => "session context",
            SectionSlot::Plans => "open plans",
            SectionSlot::Roles => "roles",
            SectionSlot::Skills => "skills",
            SectionSlot::Workflows => "workflows",
        }
    }

    /// Whether a text change re-injects with an "Updated — replaces…"
    /// notice. `CurrentTime` is exempt: it changes every minute, so
    /// notices would be pure noise.
    fn notice_on_update(self) -> bool {
        !matches!(self, SectionSlot::CurrentTime)
    }

    /// The fixed text every non-empty render of this section starts
    /// with. [`RuntimeContextState::from_history`] finds a section's
    /// earlier copies in the history by it; a test holds each
    /// `format_*` function to its head.
    fn head(self) -> &'static str {
        match self {
            SectionSlot::Identity => "## Principal identity\n",
            SectionSlot::ConversationNotes => "## This conversation's notes\n",
            SectionSlot::ConversationFiles => "## This conversation's other files\n",
            SectionSlot::CurrentTime => "Current time: ",
            SectionSlot::Memory => "## Your long-term memory (MEMORY.md)\n",
            SectionSlot::Conventions => "## Conventions (kb/CONVENTIONS.md)\n",
            SectionSlot::KbIndex => "## Knowledge base index (kb/index.md)\n",
            // No newline: the changed-lines form shares this head, so a
            // later run finds it as the newest copy and sends the list
            // whole ([`RuntimeContextState::take_changed_memory_list`]).
            SectionSlot::MemoryList => MEMORY_LIST_HEAD,
            SectionSlot::RoleNote => "## Your standing notes (",
            SectionSlot::ProjectContext => "## Project instructions (",
            SectionSlot::SessionContext => "## Session context\n",
            SectionSlot::Plans => "## Open plans\n",
            SectionSlot::Roles => "## Available Roles\n",
            SectionSlot::Skills => "## Skills\n",
            SectionSlot::Workflows => "## Workflows\n",
        }
    }
}

/// Per-section last-injected values for the tail runtime-context
/// message.
///
/// Lives on the agentic loop, one per run, and is passed to
/// [`PromptRenderer::render_runtime_context`] every iteration. A
/// section is re-injected only when its rendered text differs from the
/// value recorded here, so large rarely-changing sections (memory,
/// agents/skills catalogs) ride the tail once and are not re-injected
/// until they actually change.
///
/// The state describes the history the run sends, not just this run.
/// A run starts from [`RuntimeContextState::from_history`], which keeps
/// the `<runtime-context>` messages already in that history, so a
/// section an earlier turn of the session sent is not sent again while
/// its text is the same. A section with no copy there (a new session,
/// one compacted since, or a fresh subagent history) is sent as on a
/// first render. The loop replaces the state with
/// [`RuntimeContextState::default`] when compaction rewrites the
/// history, so the next render sends everything again.
///
/// ADR-052 D2 (codex-style diff semantics): a re-injection after a
/// text change carries an "_Updated — replaces the previous …_"
/// notice (except `CurrentTime`), and a section that turns empty after
/// being non-empty is retracted exactly once with a "_… no longer
/// applies._" notice instead of vanishing silently.
#[derive(Debug, Default)]
pub struct RuntimeContextState {
    identity: Option<String>,
    conversation_notes: Option<String>,
    conversation_files: Option<String>,
    current_time: Option<String>,
    memory: Option<String>,
    conventions: Option<String>,
    kb_index: Option<String>,
    memory_list: Option<String>,
    role_note: Option<String>,
    project_context: Option<String>,
    session_context: Option<String>,
    plans: Option<String>,
    roles: Option<String>,
    skills: Option<String>,
    workflows: Option<String>,
    /// ADR-052 D6: last injected raw render per custom (workspace-hook)
    /// prompt-section name. A missing key means "never injected this
    /// run" — the same `None` case as the fixed slots above.
    custom_sections: HashMap<String, String>,
    /// The bodies of the `<runtime-context>` messages already in the
    /// run's history, oldest first. A section's first render in this
    /// run is compared with its latest copy here
    /// ([`latest_carried_copy`]) instead of being treated as never
    /// sent. Empty for a fresh state.
    carried: Vec<String>,
}

/// A cell value meaning "the history carries a non-empty copy of this
/// section, and it is not the current render". No render equals it
/// (every non-empty render starts with its section's head), so the
/// next compare re-injects with the update notice, or retracts when
/// the section is now empty.
const CARRIED_OTHER: &str = "\u{0}";

impl RuntimeContextState {
    /// The state for a run whose history is `messages`: every
    /// `<runtime-context>` message there counts as sent. A history with
    /// none behaves like [`RuntimeContextState::default`].
    ///
    /// The source is the message list the run sends to the provider,
    /// so the state cannot describe a copy the provider no longer
    /// sees: a compacted, cleared, or repaired history is whatever
    /// `messages` holds. Each tail message is one user-role text block
    /// (consecutive user messages merged by `repair_history` keep
    /// their blocks).
    #[must_use]
    pub fn from_history(messages: &[peko_message::LlmMessage]) -> Self {
        let carried = messages
            .iter()
            .filter(|message| message.role == peko_message::MessageRole::User)
            .flat_map(|message| message.content.iter())
            .filter_map(|block| match block {
                peko_message::ContentBlock::Text { text } => text
                    .strip_prefix(RUNTIME_CONTEXT_OPEN)
                    .and_then(|body| body.strip_suffix(RUNTIME_CONTEXT_CLOSE))
                    .map(str::to_string),
                _ => None,
            })
            .collect();
        Self {
            carried,
            ..Self::default()
        }
    }

    fn cell_mut(&mut self, slot: SectionSlot) -> &mut Option<String> {
        match slot {
            SectionSlot::Identity => &mut self.identity,
            SectionSlot::ConversationNotes => &mut self.conversation_notes,
            SectionSlot::ConversationFiles => &mut self.conversation_files,
            SectionSlot::CurrentTime => &mut self.current_time,
            SectionSlot::Memory => &mut self.memory,
            SectionSlot::Conventions => &mut self.conventions,
            SectionSlot::KbIndex => &mut self.kb_index,
            SectionSlot::MemoryList => &mut self.memory_list,
            SectionSlot::RoleNote => &mut self.role_note,
            SectionSlot::ProjectContext => &mut self.project_context,
            SectionSlot::SessionContext => &mut self.session_context,
            SectionSlot::Plans => &mut self.plans,
            SectionSlot::Roles => &mut self.roles,
            SectionSlot::Skills => &mut self.skills,
            SectionSlot::Workflows => &mut self.workflows,
        }
    }

    /// Compare-and-record one fixed-slot section. Returns the text to
    /// inject, or `None` when unchanged. The recorded value is always
    /// the raw render (never the notice-decorated text), so the next
    /// compare is against content, not notices.
    ///
    /// Injection policy:
    ///
    /// - First render of a section this run: plain injection when
    ///   non-empty; empty renders are recorded but not injected.
    /// - Changed text after a non-empty injection: re-injected with a
    ///   trailing "_Updated — replaces…_" notice (except
    ///   `CurrentTime`, which re-injects plain).
    /// - Empty text after a non-empty injection: a one-line "_… no
    ///   longer applies._" retraction, injected exactly once (the
    ///   recorded value becomes empty, so the next empty render
    ///   dedupes away).
    /// - Non-empty text after an empty/absent record: plain injection
    ///   (a retraction already told the model the section was gone).
    ///
    /// A section's first render in a run whose history already carries
    /// it starts from that copy: unchanged injects nothing, changed
    /// carries the update notice (the earlier copy is still in front of
    /// the model), and empty retracts once.
    fn take_changed(&mut self, slot: SectionSlot, rendered: String) -> Option<String> {
        if self.cell_mut(slot).is_none() && !self.carried.is_empty() {
            let seeded = latest_carried_copy(&self.carried, slot.head(), slot.label(), &rendered);
            *self.cell_mut(slot) = seeded;
        }
        let cell = self.cell_mut(slot);
        take_changed_cell(cell, rendered, slot.label(), slot.notice_on_update())
    }

    /// Compare-and-record the memory list (ADR-129 D2). As
    /// [`Self::take_changed`], except that once this run's history holds
    /// the whole list, a change sends only the lines that changed: the
    /// nightly pass writes several memories in one run, and resending
    /// the list after each would fill its history with copies. The
    /// whole list is sent when that is no longer than the changes.
    fn take_changed_memory_list(&mut self, rendered: String) -> Option<String> {
        let slot = SectionSlot::MemoryList;
        if self.memory_list.is_none() && !self.carried.is_empty() {
            self.memory_list =
                latest_carried_copy(&self.carried, slot.head(), slot.label(), &rendered);
        }
        let changes = match self.memory_list.as_deref() {
            Some(previous)
                if !previous.is_empty()
                    && previous != CARRIED_OTHER
                    && !rendered.is_empty()
                    && previous != rendered =>
            {
                memory_list_changes(previous, &rendered)
            }
            _ => None,
        };
        match changes {
            Some(changes) if changes.len() < rendered.len() => {
                self.memory_list = Some(rendered);
                Some(changes)
            }
            _ => take_changed_cell(&mut self.memory_list, rendered, slot.label(), true),
        }
    }

    /// ADR-052 D6: compare-and-record one custom (workspace-hook)
    /// prompt section. Same injection policy as [`Self::take_changed`]
    /// with notices always on and the section name as the label.
    fn take_changed_custom(&mut self, section: &str, rendered: String) -> Option<String> {
        // Lift the stored raw render into the `Option<String>` shape
        // the shared helper expects, decide, then write it back. A
        // missing key maps to `None` (never injected).
        let mut cell = self.custom_sections.get(section).cloned();
        if cell.is_none() && !self.carried.is_empty() {
            let head = format!("## {section}\n\n");
            cell = latest_carried_copy(&self.carried, &head, section, &rendered);
        }
        let decision = take_changed_cell(&mut cell, rendered, section, true);
        match cell {
            Some(value) => {
                self.custom_sections.insert(section.to_string(), value);
            }
            None => {
                self.custom_sections.remove(section);
            }
        }
        decision
    }
}

/// Takes the `<runtime-context>` messages that carry an `AGENTS.md` out of
/// `messages`, the history a run that is not the owner's starts from. An
/// earlier turn put them there: the owner's own, one whose access has
/// changed since, or one from before the file was checked. The whole message
/// goes, since the file's text may hold anything that looks like the next
/// section. [`RuntimeContextState::from_history`], called after this, sends
/// again what else it held, and the file too if the run may read it.
pub fn drop_carried_project_instructions(messages: &mut Vec<peko_message::LlmMessage>) {
    let carries = |block: &peko_message::ContentBlock| match block {
        peko_message::ContentBlock::Text { text } => {
            text.strip_prefix(RUNTIME_CONTEXT_OPEN).is_some_and(|body| {
                section_starts(body)
                    .any(|start| body[start..].starts_with(SectionSlot::ProjectContext.head()))
            })
        }
        _ => false,
    };
    messages.retain_mut(|message| {
        if message.role != peko_message::MessageRole::User || !message.content.iter().any(carries) {
            return true;
        }
        message.content.retain(|block| !carries(block));
        !message.content.is_empty()
    });
}

/// The cell value a section starts from when the run's history already
/// carries copies of it: the newest carried message that holds the
/// section decides. `Some(rendered)` when that copy is the current
/// render, `Some("")` when it is the section's retraction,
/// `Some(CARRIED_OTHER)` for any other text, and `None` when no carried
/// message holds the section.
///
/// A copy is found where a section starts: at the start of the body or
/// right after a section joiner. A match needs the whole render there,
/// followed by the end of the body or a joiner (the update notice
/// follows a joiner too). A section body that itself contains another
/// section's head on its own paragraph can at worst make a section look
/// changed, which sends it again.
fn latest_carried_copy(
    carried: &[String],
    head: &str,
    label: &str,
    rendered: &str,
) -> Option<String> {
    let retraction = format!("_The \"{label}\" section no longer applies._");
    fn ends_here(rest: &str) -> bool {
        rest.is_empty() || rest.starts_with(SECTION_JOINER)
    }
    for body in carried.iter().rev() {
        let mut found: Option<String> = None;
        for start in section_starts(body) {
            let segment = &body[start..];
            if !rendered.is_empty() && segment.strip_prefix(rendered).is_some_and(ends_here) {
                return Some(rendered.to_string());
            }
            if found.is_some() {
                continue;
            }
            if segment
                .strip_prefix(retraction.as_str())
                .is_some_and(ends_here)
            {
                found = Some(String::new());
            } else if segment.starts_with(head) {
                found = Some(CARRIED_OTHER.to_string());
            }
        }
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Byte offsets in `body` where a section may start: 0 and every
/// offset right after two newlines. A section ending in a newline is
/// followed by three, so both offsets after it count.
fn section_starts(body: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = body.as_bytes();
    std::iter::once(0)
        .chain((2..=bytes.len()).filter(move |&i| bytes[i - 2] == b'\n' && bytes[i - 1] == b'\n'))
}

/// Shared compare-and-decide for one change-tracked section — the fixed
/// [`SectionSlot`] path and the ADR-052 D6 custom-section path both
/// funnel through here so their notice semantics stay identical.
///
/// `cell` holds the last injected raw render (`None` = never injected
/// this run); on a change it is replaced with `rendered` and the text
/// to inject is returned (`None` = unchanged, inject nothing). The
/// recorded value is always the raw render, never the notice-decorated
/// text, so the next compare is against content, not notices.
fn take_changed_cell(
    cell: &mut Option<String>,
    rendered: String,
    label: &str,
    notice_on_update: bool,
) -> Option<String> {
    if cell.as_deref() == Some(rendered.as_str()) {
        return None;
    }
    let previous = cell.replace(rendered.clone()).unwrap_or_default();
    if rendered.is_empty() {
        // Retraction fires only when a previously non-empty section
        // turns empty; `CurrentTime` never renders empty.
        return (!previous.is_empty() && notice_on_update)
            .then(|| format!("_The \"{label}\" section no longer applies._"));
    }
    if !previous.is_empty() && notice_on_update {
        return Some(format!(
            "{rendered}\n\n_Updated — replaces the previous \"{label}\" section._"
        ));
    }
    Some(rendered)
}

/// Render the `{{current_time}}` line at MINUTE granularity. The clock
/// rides the runtime-context tail message, not the frozen system
/// prompt; truncating to whole minutes means the section changes at
/// most once a minute, so back-to-back iterations within the same
/// minute don't re-inject it (change detection in
/// [`RuntimeContextState`]).
///
/// The RFC3339 local timestamp already carries the offset, so no
/// separate timezone line is emitted.
fn render_current_time() -> String {
    format!(
        "Current time: {} (local) / {} (UTC)",
        Local::now().format("%Y-%m-%dT%H:%M%:z"),
        Utc::now().format("%Y-%m-%dT%H:%MZ")
    )
}

/// The hot kb files this run may see, by the [`KB_SCOPE_SECTION`] of
/// `rendered`.
///
/// The filter answers for every run, so no answer means it is missing or
/// ran out of time. A run that is not the owner's then sees none of those
/// files: they are the owner's memory. The owner's run still sees them,
/// since a peko that forgets everything on one slow read serves its owner
/// worse than one that shows them a file they keep back.
fn load_hot_kb(ctx: &TurnPromptContext, rendered: &PromptSections) -> HotKb {
    let scope = rendered.get(KB_SCOPE_SECTION).unwrap_or("").trim();
    let owner = ctx
        .acting_for
        .as_ref()
        .is_some_and(peko_tools_core::ActingFor::is_owner);
    if scope.is_empty() {
        tracing::warn!(
            principal_id = %ctx.principal_id,
            session_id = %ctx.session_id,
            owner,
            "the memory filter did not answer; {}",
            if owner {
                "the owner's run sees all of its memory"
            } else {
                "this run sees none of the owner's memory"
            }
        );
    }
    HotKb::load(&ctx.workspace, &ctx.role_name).restricted_to(if scope.is_empty() && owner {
        KB_SCOPE_UNRESTRICTED
    } else {
        scope
    })
}

/// Build the placeholder → value map for one iteration.
fn build_placeholder_values(
    ctx: &TurnPromptContext,
    skills: &str,
    agents: &str,
    session_ctx: &str,
    hot: &HotKb,
) -> HashMap<Placeholder, String> {
    let mut values = HashMap::new();

    // Inline placeholders
    values.insert(Placeholder::RoleName, ctx.role_name.clone());
    // Deprecated legacy alias — same value, {{agent_name}} marker.
    values.insert(Placeholder::AgentName, ctx.role_name.clone());
    values.insert(Placeholder::Workspace, ctx.workspace.display().to_string());
    values.insert(Placeholder::Channel, ctx.channel.clone());
    values.insert(Placeholder::ThinkingLevel, ctx.thinking_level.clone());
    values.insert(
        Placeholder::Timezone,
        Local::now().format("%:z").to_string(),
    );

    // Section placeholders (hook-driven). Tools are wire-only — see
    // `crate::tooling::ToolingSeam::list_tool_definitions`.
    values.insert(Placeholder::Skills, format_skills_section(skills));
    values.insert(Placeholder::Roles, format_roles_section(agents));
    values.insert(Placeholder::Runtime, format_runtime_section(ctx));
    values.insert(Placeholder::Sandbox, format_sandbox_section(ctx));
    values.insert(Placeholder::ModelAliases, format_model_aliases_section(ctx));
    values.insert(Placeholder::Memory, format_memory_section(hot));
    values.insert(
        Placeholder::SessionContext,
        format_session_context_section(ctx, session_ctx),
    );

    // Control surfaces
    values.insert(
        Placeholder::IterationBudget,
        ctx.iteration_budget
            .as_ref()
            .map(IterationBudgetState::render)
            .unwrap_or_default(),
    );
    values.insert(
        Placeholder::QuotaTripped,
        if ctx.quota_tripped {
            render_quota_tripped_section()
        } else {
            String::new()
        },
    );
    values.insert(
        Placeholder::SoftCancel,
        if ctx.soft_cancel_pending {
            render_soft_cancel_section()
        } else {
            String::new()
        },
    );
    values
}

/// F23: build the placeholder → value map for the cache-stable prefix.
///
/// Same shape as `build_placeholder_values`, but only fills the
/// placeholders that are byte-stable across iterations: inline
/// identity, runtime, sandbox, and model aliases.
/// `skills` and `agents` moved to the tail
/// runtime-context message ([`PromptRenderer::render_runtime_context`])
/// so new workspace files appear on the next iteration; the other
/// volatile placeholders (`timezone`, `memory`, `session_context`,
/// `iteration_budget`, `quota_tripped`, `soft_cancel`,
/// control banners) are omitted as before — `remove_missing=true`
/// strips them on render.
fn build_stable_placeholder_values(ctx: &TurnPromptContext) -> HashMap<Placeholder, String> {
    let mut values = HashMap::new();

    // Inline identity / runtime (no volatile clock).
    values.insert(Placeholder::RoleName, ctx.role_name.clone());
    // Deprecated legacy alias — same value, {{agent_name}} marker.
    values.insert(Placeholder::AgentName, ctx.role_name.clone());
    values.insert(Placeholder::Workspace, ctx.workspace.display().to_string());
    values.insert(Placeholder::Channel, ctx.channel.clone());
    values.insert(Placeholder::ThinkingLevel, ctx.thinking_level.clone());
    // Placeholder::Timezone intentionally omitted — volatile.

    // Hook-driven sections. Tools are wire-only. Skills / Agents
    // intentionally omitted — they moved to the tail runtime-context
    // message.
    values.insert(Placeholder::Runtime, format_runtime_section(ctx));
    values.insert(Placeholder::Sandbox, format_sandbox_section(ctx));
    values.insert(Placeholder::ModelAliases, format_model_aliases_section(ctx));
    // Memory, SessionContext, IterationBudget, QuotaTripped, SoftCancel,

    values
}

/// The generated sections that every frozen prefix must carry, in
/// append order. These are run-stable (host, OS, model, workspace,
/// sandbox, aliases), so appending them keeps the prefix byte-identical
/// across iterations.
const GENERATED_STABLE_SECTIONS: [Placeholder; 3] = [
    Placeholder::Runtime,
    Placeholder::Sandbox,
    Placeholder::ModelAliases,
];

/// Append the generated stable sections the template didn't place
/// itself (ADR-052 D2: the frozen prefix is "role body + generated
/// runtime sections"). Role files and custom personas typically carry
/// no `{{...}}` tokens at all — without this, their system prompt was
/// the raw body and nothing else: no workspace, no model, no runtime
/// context (found by the `tiered-prompt-explore` e2e experiment,
/// 2026-09-11). A template that places a section via its placeholder
/// keeps full control — nothing is appended twice. Empty sections
/// (e.g. no model aliases configured) are skipped.
fn append_missing_stable_sections(
    template: &str,
    rendered: String,
    values: &HashMap<Placeholder, String>,
) -> String {
    let mut out = rendered;
    for ph in GENERATED_STABLE_SECTIONS {
        if template.contains(ph.marker()) {
            continue;
        }
        let Some(section) = values.get(&ph) else {
            continue;
        };
        let section = section.trim();
        if section.is_empty() {
            continue;
        }
        out.push_str("\n\n");
        out.push_str(section);
    }
    out
}

fn format_skills_section(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!(
        r"## Skills
`Skill` with `name` returns a skill's body. Each <description> says when the skill applies.

<available_skills>
{text}
</available_skills>"
    )
}

fn format_roles_section(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!(
        r"## Available Roles
Pass a role's id as `Agent` `role`.

<available_roles>
{text}
</available_roles>"
    )
}

/// ADR-061 D1/D7: workspace workflows catalog. Rides the tail
/// `<runtime-context>` message like the agents/skills catalogs.
/// The principal's open plans, rendered by the core-side plans
/// provider (most recently active first). Empty text → no section.
fn format_plans_section(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    format!(
        r"## Open plans
The principal's unfinished plans, most recently active first. The `Plan` tool changes them.

<open_plans>
{text}
</open_plans>"
    )
}

fn format_workflows_section(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!(
        r"## Workflows
Procedural scripts this principal has saved under `workflows/`. The `Workflow` tool runs one (`path` = the listed file); a workflow can call tools back through the runtime with this principal's attribution.

<available_workflows>
{text}
</available_workflows>"
    )
}

/// ADR-052 D6: a workspace-hook prompt section renders as a plain
/// `## <section-name>` header plus the hook's stdout. Unlike the
/// built-in sections there is no canned guidance wrapper — the hook
/// authors its own content. Empty or whitespace-only output renders
/// empty so the change tracker retracts the section when the hook
/// stops producing output.
fn format_custom_section(name: &str, text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## {name}\n\n{trimmed}")
}

/// ADR-052 D4 (T0): the principal's `[identity]` + `[intent]` from
/// `peko.toml`, rendered by the core-side
/// `WorkspaceIdentityPromptHandler` into the `identity` prompt section.
/// Empty text (no handler, missing file, all fields empty) → no
/// section (presence = visibility).
fn format_identity_section(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!(
        r"## Principal identity
<principal_identity>
{text}
</principal_identity>"
    )
}

fn format_runtime_section(ctx: &TurnPromptContext) -> String {
    let hostname = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_string());
    format!(
        "## Runtime\nAgent: {}\nHost: {hostname}\nOS: {}\nModel: {}\nChannel: {}\n\
         Principal workspace: {}\nPrincipal knowledge base: {}\n\
         Shared memory, including MEMORY.md and index.md, is under the principal knowledge \
         base and is named by absolute path. Relative paths in the file tools \
         and Bash's working directory are the principal workspace.",
        ctx.role_name,
        std::env::consts::OS,
        ctx.resolved_model,
        ctx.channel,
        ctx.workspace.display(),
        ctx.workspace.join(crate::prompt::memory::KB_DIR).display(),
    )
}

fn format_sandbox_section(ctx: &TurnPromptContext) -> String {
    if ctx.sandbox_enabled {
        "## Sandbox\nSandbox: enabled\nTools run in isolated environment with restricted access."
            .to_string()
    } else {
        String::new()
    }
}

fn format_model_aliases_section(ctx: &TurnPromptContext) -> String {
    if ctx.model_aliases.is_empty() {
        return String::new();
    }
    let mut lines = vec!["## Model Aliases".to_string()];
    lines.push("A model override takes an alias or a full provider/model id.".to_string());
    for alias in &ctx.model_aliases {
        lines.push(format!("- {alias}"));
    }
    lines.join("\n")
}

fn format_memory_section(hot: &HotKb) -> String {
    let Some(memory) = hot.memory.as_deref() else {
        return String::new();
    };
    let trimmed = memory.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## Your long-term memory (MEMORY.md)\n\n{trimmed}\n")
}

/// ADR-052 T0 prose-conventions layer: the principal's shared
/// behavioral rulebook (`kb/CONVENTIONS.md`) — journaling habits,
/// external-project conventions, memory discipline. Rendered to every
/// agent in the tree; empty when the file is absent.
fn format_conventions_section(hot: &HotKb) -> String {
    let Some(conventions) = hot.conventions.as_deref() else {
        return String::new();
    };
    let trimmed = conventions.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## Conventions (kb/CONVENTIONS.md)\n\n{trimmed}\n")
}

/// ADR-055 D2: the second hot file — the map of the principal's `kb/`
/// tree, pointing the agent at the cold areas (people/, groups/,
/// refs/, …) it should look up via Read/Glob instead of having them
/// cataloged into every prompt.
fn format_kb_index_section(hot: &HotKb) -> String {
    let Some(index) = hot.index.as_deref() else {
        return String::new();
    };
    let trimmed = index.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## Knowledge base index (kb/index.md)\n\n{trimmed}\n")
}

/// The start of the memory list section, whole or as changed lines.
const MEMORY_LIST_HEAD: &str = "## Your memories (kb/memory/)";

/// ADR-129 D2: one line per memory file the run may read, under the
/// list's cap, with a notice counting the ones the cap left out. Empty
/// when there is no memory to list.
fn format_memory_list_section(hot: &HotKb) -> String {
    let list = hot.memory_list();
    if list.is_empty() {
        return String::new();
    }
    let mut text = format!(
        "{MEMORY_LIST_HEAD}\n\nOne line per memory: `- <name>: <when it matters>`. Read \
         `kb/memory/<name>.md` when a line bears on what you are doing. Grep `kb/` for \
         anything not listed here.\n\n{}\n",
        list.lines.join("\n")
    );
    if list.hidden > 0 {
        text.push_str(&format!(
            "\n_{} more memories do not fit this list. `Grep \"^description:\" kb/memory/` \
             lists them all._\n",
            list.hidden
        ));
    }
    text
}

/// The lines of a memory list render that can change: each memory's
/// `- name: description` line keyed by name, and the trailing notice.
fn memory_list_lines(rendered: &str) -> (std::collections::BTreeMap<&str, &str>, Option<&str>) {
    let mut memories = std::collections::BTreeMap::new();
    let mut notice = None;
    for line in rendered.lines() {
        if let Some((name, _)) = line.strip_prefix("- ").and_then(|l| l.split_once(": ")) {
            memories.insert(name, line);
        } else if line.starts_with('_') && line.ends_with('_') {
            notice = Some(line);
        }
    }
    (memories, notice)
}

/// What changed between two renders of the memory list, as a section
/// of its own: `+` a new memory, `~` a changed description, `-` one
/// that is gone. `None` when no line differs.
fn memory_list_changes(previous: &str, rendered: &str) -> Option<String> {
    let (before, notice_before) = memory_list_lines(previous);
    let (after, notice_after) = memory_list_lines(rendered);
    let mut lines: Vec<String> = Vec::new();
    for (name, line) in &after {
        match before.get(name) {
            None => lines.push(format!("+ {}", &line[2..])),
            Some(old) if old != line => lines.push(format!("~ {}", &line[2..])),
            Some(_) => {}
        }
    }
    for name in before.keys().filter(|name| !after.contains_key(*name)) {
        lines.push(format!("- {name}"));
    }
    if notice_before != notice_after {
        lines.push(notice_after.map_or_else(
            || "_Every memory fits the list again._".to_string(),
            str::to_string,
        ));
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "{MEMORY_LIST_HEAD}: changes\n\nThe list above stands, with these lines changed \
         (`+` new, `~` description changed, `-` gone):\n\n{}",
        lines.join("\n")
    ))
}

/// ADR-147 D2, D4: what the conversation's folder shows its turns
/// whole, the newest of `BRIEF.md` and `NOTES.md`, as the core-side provider wrote
/// them. Empty text renders nothing.
fn format_conversation_notes_section(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## This conversation's notes\n\n{trimmed}\n")
}

/// ADR-147 D3: one line per other file of the conversation's folder
/// that has a `description`.
fn format_conversation_files_section(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("## This conversation's other files\n\n{trimmed}\n")
}

/// ADR-055 D8 (role note): the named role has a durable per-role
/// memory file (`kb/roles/<name>.md`) — the persistent layer
/// ADR-052's T1/T2 lacked. Unnamed/ephemeral spawns render empty.
fn format_role_note_section(ctx: &TurnPromptContext, hot: &HotKb) -> String {
    let Some(note) = hot.role_note.as_deref() else {
        return String::new();
    };
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!(
        "## Your standing notes ({})\n\n\
         Durable per-role memory from the principal's knowledge base \
         (`kb/roles/{}.md`).\n\n\
         {trimmed}\n",
        ctx.role_name, ctx.role_name
    )
}

/// Whether the prompt may show `ctx.project_instructions`, by the
/// [`PROJECT_SCOPE_SECTION`] answer. Without an answer only the owner's
/// run is shown it.
fn may_show_project_file(ctx: &TurnPromptContext, answer: Option<&str>) -> bool {
    match answer.map(str::trim) {
        Some(PROJECT_FILE_READABLE) => true,
        None | Some("") => ctx
            .acting_for
            .as_ref()
            .is_some_and(peko_tools_core::ActingFor::is_owner),
        Some(_) => false,
    }
}

/// ADR-052 D5 (T2): the nearest `AGENTS.md` above the run's focus
/// directory, rendered with its own path as the label and an explicit
/// environment-provided provenance note so its authority ranks below
/// the principal's instructions (the whole section rides the
/// user-role tail, not the frozen system prompt). `None` on the
/// context (no `AGENTS.md` in scope) renders empty, so the change
/// tracker retracts the section when the agent leaves every AGENTS.md
/// scope.
fn format_project_context_section(ctx: &TurnPromptContext) -> String {
    let Some((label, content)) = ctx.project_instructions.as_ref() else {
        return String::new();
    };
    if content.trim().is_empty() {
        return String::new();
    }
    format!(
        "## Project instructions ({label})\n\
         _Environment-provided project notes — below principal instructions in authority._\n\n\
         {content}"
    )
}

fn format_session_context_section(ctx: &TurnPromptContext, text: &str) -> String {
    // Peer-conversation line (peer-ingress turns only): the DM
    // channel that reaches the user, so the model can target
    // `ChannelSend` / cron reminders correctly. Whom the run acts for
    // renders in the `identity` section (ADR-078).
    // `None` fields are skipped; a run with neither renders exactly
    // the pre-conversation-mode section.
    let mut lines = String::new();
    if let Some(channel) = ctx.conversation_channel.as_deref() {
        lines.push_str(&format!("conversation channel: {channel}\n"));
    }
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        lines.push_str(trimmed);
        lines.push('\n');
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("## Session context\n\n{lines}")
}

fn render_soft_cancel_section() -> String {
    "## Cancellation requested\n\
     The user has signalled cancellation: they want this turn to end now.\n"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tooling::{EngineHooks, ToolFunnel, ToolingSeam};
    use async_trait::async_trait;
    use peko_subject::PrincipalId;
    use std::path::PathBuf;

    /// No-op `ToolFunnel` impl used by the renderer's unit tests.
    ///
    /// Phase 9b.N.5b.4 can't import the root-owned `ToolingRuntime` into
    /// `peko-engine` (it stays root until Phase 8's bulk move). The
    /// tests need a `ToolFunnel` that produces the same observable
    /// behavior as `ToolingRuntime::new()` — an empty registry where no
    /// handlers are registered, so every hook call returns `None`.
    /// That keeps the existing test assertions (placeholder stripping
    /// with no handlers) valid. `SessionContextBuild` snapshots are
    /// captured for inspection (the session-id plumbing test).
    ///
    /// Tests that need a prompt section to render text populate
    /// `section_texts` (keyed by section name, e.g. `"agents"`) —
    /// `invoke_prompt_section_hook` then returns that text, mimicking
    /// a registered `PromptSystemSection` handler. Tests for ADR-052
    /// D6 custom sections additionally populate `registered_sections`
    /// with the section names the (real) hook registry would enumerate.
    #[derive(Default)]
    struct EmptyToolingRuntime {
        /// Session ids the `render_prompt_sections` calls carried (the
        /// session-id plumbing test inspects these).
        session_context_snapshots: std::sync::Mutex<Vec<String>>,
        section_texts: std::sync::Mutex<HashMap<String, String>>,
        registered_sections: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ToolFunnel for EmptyToolingRuntime {
        async fn execute(
            &self,
            _call: crate::tooling::ToolCallSpec,
        ) -> anyhow::Result<(String, serde_json::Value, bool)> {
            anyhow::bail!("EmptyToolingRuntime::execute not implemented")
        }
        async fn list_tool_definitions(
            &self,
            _principal_id: &PrincipalId,
            _acting_for: Option<&peko_tools_core::ActingFor>,
        ) -> crate::tooling::ToolCatalogSnapshot {
            crate::tooling::ToolCatalogSnapshot::default()
        }
        async fn render_prompt_sections(
            &self,
            request: &crate::tooling::PromptSectionRequest,
        ) -> crate::tooling::PromptSections {
            self.session_context_snapshots
                .lock()
                .expect("snapshots mutex poisoned")
                .push(request.session_id.clone());
            let texts = self
                .section_texts
                .lock()
                .expect("section_texts mutex poisoned")
                .clone();
            let registered = self
                .registered_sections
                .lock()
                .expect("registered_sections mutex poisoned")
                .clone();
            let mut sections: Vec<(String, String)> = Vec::new();
            for name in BUILTIN_PROMPT_SECTIONS {
                if let Some(text) = texts.get(name) {
                    sections.push((name.to_string(), text.clone()));
                }
            }
            let mut customs: Vec<String> = registered
                .into_iter()
                .filter(|name| !BUILTIN_PROMPT_SECTIONS.contains(&name.as_str()))
                .collect();
            customs.sort();
            customs.dedup();
            for name in customs {
                let text = texts.get(&name).cloned().unwrap_or_default();
                sections.push((name, text));
            }
            crate::tooling::PromptSections { sections }
        }
    }

    #[async_trait]
    impl EngineHooks for EmptyToolingRuntime {
        async fn is_parallelizable(&self, _tool_name: &str, _principal_id: &PrincipalId) -> bool {
            true
        }
        async fn fire_stop_hook(&self, _payload: serde_json::Value) {}

        async fn set_session_key(&self, _agent_id: &str, _key: Option<String>) {}
    }

    fn empty_funnel() -> Arc<dyn ToolingSeam> {
        Arc::new(EmptyToolingRuntime::default())
    }

    /// Funnel with `agents` / `skills` prompt-section handlers that
    /// return fixed catalog text — mimics the workspace-scanning
    /// handlers registered in root.
    fn catalog_funnel() -> Arc<dyn ToolingSeam> {
        let core = EmptyToolingRuntime::default();
        {
            let mut texts = core.section_texts.lock().expect("section_texts poisoned");
            texts.insert(
                "roles".to_string(),
                "- Reviewer (id: reviewer): reviews code (location: /w/roles/reviewer/ROLE.md)"
                    .to_string(),
            );
            texts.insert(
                "skills".to_string(),
                "- docker: Docker ops (skills/docker/SKILL.md)".to_string(),
            );
        }
        Arc::new(core)
    }

    /// An owner's run: these tests register no kb filter, and only an
    /// owner's run sees memory without one.
    fn empty_ctx() -> TurnPromptContext {
        TurnPromptContext {
            principal_id: "test-principal".to_string(),
            session_id: "test-session".to_string(),
            role_name: "test-agent".to_string(),
            body: "You are {{agent_name}} on {{workspace}}.".to_string(),
            project_instructions: None,
            workspace: PathBuf::from("/tmp/workspace"),
            resolved_model: "default".to_string(),
            channel: "discord".to_string(),
            thinking_level: "medium".to_string(),
            sandbox_enabled: false,
            model_aliases: vec![],
            conversation_channel: None,
            acting_for: Some(peko_tools_core::ActingFor::runtime()),
            iteration_budget: None,
            quota_tripped: false,
            soft_cancel_pending: false,
            tool_definitions: vec![],
        }
    }

    /// Point `ctx` at `dir` as its workspace and set (or remove)
    /// `kb/MEMORY.md` there.
    fn write_memory(ctx: &mut TurnPromptContext, dir: &tempfile::TempDir, text: Option<&str>) {
        ctx.workspace = dir.path().to_path_buf();
        let path = dir.path().join("kb").join("MEMORY.md");
        match text {
            Some(text) => {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            None => std::fs::remove_file(path).unwrap(),
        }
    }

    fn hot(ctx: &TurnPromptContext) -> HotKb {
        HotKb::load(&ctx.workspace, &ctx.role_name)
    }

    #[tokio::test]
    async fn render_empty_body_falls_back_to_identity() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = String::new();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert_eq!(rendered, "You are test-agent.");
    }

    #[tokio::test]
    async fn render_replaces_inline_placeholders() {
        let renderer = PromptRenderer::new(empty_funnel());
        let ctx = empty_ctx();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("You are test-agent"));
        assert!(rendered.contains("/tmp/workspace"));
        assert!(!rendered.contains("{{agent_name}}"));
    }

    #[tokio::test]
    async fn render_drops_unknown_placeholders() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "Hi {{agent_name}}; unknown: {{nope}}".to_string();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert_eq!(rendered, "Hi test-agent; unknown: ");
    }

    #[tokio::test]
    async fn render_emits_session_context_when_set() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "Hi {{agent_name}}\n\n{{session_context}}\n".to_string();
        // No SessionContextBuild handler registered → empty section → no header.
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(!rendered.contains("## Session context"));
    }

    #[tokio::test]
    async fn render_emits_soft_cancel_when_pending() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{soft_cancel}}".to_string();
        ctx.soft_cancel_pending = true;
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("Cancellation requested"));
    }

    #[tokio::test]
    async fn render_omits_soft_cancel_when_not_pending() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{soft_cancel}}".to_string();
        ctx.soft_cancel_pending = false;
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert_eq!(rendered, "");
    }

    // Phase 3: control-surface end-to-end coverage. Each test pins a
    // single field on `ctx`, renders, and asserts on the resulting
    // Markdown body. Together these prove the renderer correctly wires
    // `{{iteration_budget}}`, `{{quota_tripped}}`, and
    // control banners from `TurnPromptContext` into the
    // rendered prompt. (`{{soft_cancel}}` is already covered above.)

    #[tokio::test]
    async fn render_includes_iteration_budget_when_set() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{iteration_budget}}".to_string();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 3 });
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Iteration budget"));
        assert!(rendered.contains("Iteration 3."));
        // Bare counter: no ceiling language.
        assert!(!rendered.contains(" of "));
        assert!(!rendered.contains("Approaching limit"));
    }

    #[tokio::test]
    async fn render_emits_quota_tripped_banner_when_pending() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{quota_tripped}}".to_string();
        ctx.quota_tripped = true;
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Quota tripped"));
        assert!(rendered.contains("refused until it"));
    }

    #[tokio::test]
    async fn render_omits_quota_tripped_when_false() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{quota_tripped}}".to_string();
        ctx.quota_tripped = false;
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert_eq!(rendered, "");
    }

    #[tokio::test]
    async fn render_drops_unknown_quota_state_marker() {
        // `{{quota_state}}` was retired 2026-09-09; legacy templates
        // that still reference it must have the marker stripped
        // rather than crash or leak an old section.
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "before {{quota_state}} after".to_string();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(!rendered.contains("{{quota_state}}"));
        assert!(rendered.contains("before "));
        assert!(rendered.contains(" after"));
    }

    #[tokio::test]
    async fn render_drops_retired_capability_diff_marker() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "{{capability_diff}}".to_string();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(!rendered.contains("## Capability changes"));
        assert!(!rendered.contains("{{capability_diff}}"));
    }

    // ---------- Frozen system prompt + tail runtime context ----------

    /// Two renderings of the cache-stable prefix with the same context
    /// produce byte-identical strings — the foundation of provider
    /// prefix-cache hits. The volatile placeholders
    /// (`{{iteration_budget}}`, `{{quota_tripped}}`, `{{session_context}}`)
    /// are absent from the prefix; mutating them between renders
    /// must not change the prefix.
    #[tokio::test]
    async fn render_cache_stable_byte_identical_across_iterations() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "You are {{agent_name}} on {{workspace}}.".to_string();

        let prefix_first = renderer.render_cache_stable(&ctx).await;
        // Mutate only volatile fields; prefix must not change.
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 5 });
        ctx.soft_cancel_pending = true;
        let prefix_second = renderer.render_cache_stable(&ctx).await;

        assert_eq!(prefix_first, prefix_second);
    }

    /// The frozen system prompt must not carry any volatile content:
    /// no leftover `{{placeholder}}` tokens and no volatile sections
    /// (clock, memory, iteration budget, catalogs). Everything the
    /// provider's front-anchored prefix cache matches on is static.
    #[tokio::test]
    async fn render_cache_stable_contains_no_volatile_content() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "You are {{agent_name}}.\n{{current_time}}\n{{memory}}\n\
                    {{iteration_budget}}\n{{agents}}\n{{skills}}\n{{session_context}}"
            .to_string();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        let prefix = renderer.render_cache_stable(&ctx).await;
        assert!(!prefix.contains("{{"), "prefix was: {prefix}");
        assert!(!prefix.contains("Current time:"), "prefix was: {prefix}");
        assert!(!prefix.contains("remember this"), "prefix was: {prefix}");
        assert!(
            !prefix.contains("## Iteration budget"),
            "prefix was: {prefix}"
        );
        assert!(
            !prefix.contains("## Available Roles"),
            "prefix was: {prefix}"
        );
        assert!(!prefix.contains("## Skills"), "prefix was: {prefix}");
        assert!(
            prefix.contains("You are test-agent."),
            "prefix was: {prefix}"
        );
    }

    /// ADR-052 D2 (2026-09-11): a placeholder-free prompt body (the
    /// typical shape for role files and custom personas) still carries
    /// the generated stable sections — without them the frozen prefix
    /// was the raw body and nothing else (no workspace, no model, no
    /// runtime context).
    #[tokio::test]
    async fn render_cache_stable_appends_generated_sections_for_bare_body() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "You are the researcher role.".to_string();

        let prefix = renderer.render_cache_stable(&ctx).await;
        assert!(
            prefix.starts_with("You are the researcher role."),
            "prefix was: {prefix}"
        );
        assert!(prefix.contains("## Runtime"), "prefix was: {prefix}");
        assert!(
            prefix.contains(&format!("Principal workspace: {}", ctx.workspace.display())),
            "prefix was: {prefix}"
        );
        assert!(
            prefix.contains(&format!(
                "Principal knowledge base: {}",
                ctx.workspace.join("kb").display()
            )),
            "prefix was: {prefix}"
        );
        assert!(
            prefix.contains("named by absolute path"),
            "prefix was: {prefix}"
        );
        assert!(
            prefix.contains("Relative paths in the file tools"),
            "prefix was: {prefix}"
        );
        // Empty generated sections stay out: sandbox disabled, no
        // aliases in `empty_ctx()`.
        assert!(!prefix.contains("## Sandbox"), "prefix was: {prefix}");
        assert!(!prefix.contains("## Model Aliases"), "prefix was: {prefix}");
    }

    /// A template that places a generated section via its placeholder
    /// keeps full control — the section is NOT appended a second time.
    #[tokio::test]
    async fn render_cache_stable_does_not_duplicate_placed_sections() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.body = "Header.\n{{runtime}}\nFooter.".to_string();

        let prefix = renderer.render_cache_stable(&ctx).await;
        assert_eq!(
            prefix.matches("## Runtime").count(),
            1,
            "prefix was: {prefix}"
        );
        assert!(prefix.contains("Footer."), "prefix was: {prefix}");
    }

    /// The runtime-context message is wrapped in the
    /// `<runtime-context>` envelope; the iteration-counter line rides
    /// every render (it is the always-on section), and mutating it
    /// between renders changes the message (proves the tail isn't
    /// accidentally stable).
    #[tokio::test]
    async fn runtime_context_envelope_and_iteration_budget() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        let first = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(first.starts_with("<runtime-context>\n"), "got: {first}");
        assert!(first.ends_with("\n</runtime-context>"), "got: {first}");
        assert!(first.contains("Iteration 1."), "got: {first}");

        ctx.iteration_budget = Some(IterationBudgetState { iteration: 9 });
        let second = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(second.contains("Iteration 9."), "got: {second}");
        // No ceiling language — the loop has no iteration cap.
        assert!(!second.contains("Approaching limit"), "got: {second}");
    }

    /// Change detection: the second render with unchanged inputs
    /// re-injects NONE of the on-change sections (clock, memory,
    /// session context, catalogs) — only the always-on iteration
    /// budget line changes.
    #[tokio::test]
    async fn runtime_context_renders_only_changed_sections() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.conversation_channel = Some("chan_abc123".to_string());
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        // Iteration 1: every non-empty section is due (state is cold).
        let first = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("first render must inject sections");
        assert!(first.contains("Current time:"), "got: {first}");
        assert!(first.contains("remember this"), "got: {first}");
        assert!(
            first.contains("conversation channel: chan_abc123"),
            "got: {first}"
        );
        assert!(first.contains("## Available Roles"), "got: {first}");
        assert!(first.contains("## Skills"), "got: {first}");

        // Iteration 2: unchanged inputs → the heavy sections are NOT
        // re-injected; only the fresh iteration-budget line rides.
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 2 });
        let second = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(second.contains("Iteration 2."), "got: {second}");
        assert!(!second.contains("Current time:"), "got: {second}");
        assert!(!second.contains("remember this"), "got: {second}");
        assert!(!second.contains("## Available Roles"), "got: {second}");
        assert!(!second.contains("## Skills"), "got: {second}");

        // Iteration 3: memory changed → only memory is re-injected.
        write_memory(&mut ctx, &dir, Some("remember this AND that"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 3 });
        let third = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(third.contains("remember this AND that"), "got: {third}");
        assert!(!third.contains("## Available Roles"), "got: {third}");
        assert!(!third.contains("Current time:"), "got: {third}");
    }

    /// The clock renders at minute granularity (no seconds), so the
    /// current-time section changes at most once a minute and
    /// back-to-back iterations within the same minute don't re-inject
    /// it.
    #[tokio::test]
    async fn runtime_context_current_time_is_minute_granularity() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        let first = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("first render must inject the clock");
        let expected = format!(
            "Current time: {} (local) / {} (UTC)",
            Local::now().format("%Y-%m-%dT%H:%M%:z"),
            Utc::now().format("%Y-%m-%dT%H:%MZ")
        );
        assert!(first.contains(&expected), "got: {first}");
        // No seconds component: with seconds the local timestamp would
        // read `HH:MM:SS+oo:oo`, so the minute string would be followed
        // by `:SS` instead of the offset / `Z`.
        let with_seconds = format!("Current time: {}:", Local::now().format("%Y-%m-%dT%H:%M"));
        assert!(!first.contains(&with_seconds), "got: {first}");

        // A second render in the same minute must NOT re-inject the
        // clock (change detection sees the identical minute string).
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 2 });
        let second = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(!second.contains("Current time:"), "got: {second}");
    }

    #[tokio::test]
    async fn runtime_context_omits_timezone_line() {
        // The bare `+08:00` line was redundant with the clock line
        // (whose RFC3339 local timestamp already carries the offset);
        // it must not appear in the runtime-context message.
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        let offset = Local::now().format("%:z").to_string();
        assert!(
            !body.lines().any(|line| line.trim() == offset),
            "runtime context must not contain a bare timezone-offset line; got: {body}"
        );
    }

    /// Event-edged sections ride only on the iteration they fire:
    /// `quota_tripped` / `soft_cancel` are included
    /// when the ctx flags them and absent otherwise (the loop computes
    /// the rising edges upstream of the renderer).
    #[tokio::test]
    async fn runtime_context_event_edged_sections() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.quota_tripped = true;
        ctx.soft_cancel_pending = true;

        let fired = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("edged sections fire");
        assert!(fired.contains("## Quota tripped"), "got: {fired}");
        assert!(fired.contains("## Cancellation requested"), "got: {fired}");

        ctx.quota_tripped = false;
        ctx.soft_cancel_pending = false;
        // Nothing due at all now (no iteration budget set, on-change
        // sections unchanged) → the whole message is skipped.
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");
    }

    /// The `agents` / `skills` workspace catalogs render in the
    /// runtime-context message when a `PromptSystemSection` handler
    /// returns text for them.
    #[tokio::test]
    async fn runtime_context_includes_agents_and_skills_sections() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("sections due on first render");
        assert!(body.contains("## Available Roles"), "got: {body}");
        assert!(body.contains("<available_roles>"), "got: {body}");
        assert!(
            body.contains("- Reviewer (id: reviewer): reviews code"),
            "got: {body}"
        );
        assert!(body.contains("## Skills"), "got: {body}");
        assert!(body.contains("<available_skills>"), "got: {body}");
        assert!(body.contains("- docker: Docker ops"), "got: {body}");
    }

    /// The `agents` / `skills` catalogs must NOT leak into the
    /// cache-stable prefix — they moved to the tail runtime-context
    /// message so new workspace files appear on the next iteration and
    /// the prefix stays byte-stable.
    #[tokio::test]
    async fn render_cache_stable_omits_agents_and_skills_sections() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        // Even when the template references the placeholders, the
        // prefix strips them (`remove_missing=true`) — the sections
        // only ever render via the tail runtime-context message.
        ctx.body = "{{agents}}\n{{skills}}\nYou are {{agent_name}}.".to_string();
        let prefix = renderer.render_cache_stable(&ctx).await;
        assert!(
            !prefix.contains("## Available Roles"),
            "prefix was: {prefix}"
        );
        assert!(!prefix.contains("## Skills"), "prefix was: {prefix}");
        assert!(!prefix.contains("reviewer"), "prefix was: {prefix}");
        assert!(!prefix.contains("docker"), "prefix was: {prefix}");
        assert!(
            prefix.contains("You are test-agent."),
            "prefix was: {prefix}"
        );
    }

    /// Without registered section handlers the runtime-context message
    /// omits the catalog sections entirely (no empty headers).
    #[tokio::test]
    async fn runtime_context_omits_catalogs_without_handlers() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("iteration budget is always due");
        assert!(!body.contains("## Available Roles"), "got: {body}");
        assert!(!body.contains("## Skills"), "got: {body}");
    }

    /// Prompt identity: the `SessionContextBuild` hook receives the
    /// real session id threaded through `TurnPromptContext` (it used
    /// to be a hardcoded `String::new()`).
    #[tokio::test]
    async fn session_context_hook_receives_real_session_id() {
        let core = Arc::new(EmptyToolingRuntime::default());
        let funnel: Arc<dyn ToolingSeam> = core.clone();
        let renderer = PromptRenderer::new(funnel);
        let mut ctx = empty_ctx();
        ctx.session_id = "root:user:alice".to_string();
        ctx.body = "{{session_context}}".to_string();

        let _ = renderer.render_for_iteration(&ctx).await;

        let snapshots = core
            .session_context_snapshots
            .lock()
            .expect("snapshots mutex poisoned");
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0], "root:user:alice");
    }

    // ---------- ADR-052 D2: change/removal notices ----------

    #[test]
    fn take_changed_first_injection_carries_no_notice() {
        let mut state = RuntimeContextState::default();
        let injected = state
            .take_changed(SectionSlot::Roles, "## Available Roles\n- a".to_string())
            .expect("first render injects");
        assert_eq!(injected, "## Available Roles\n- a");
        assert!(!injected.contains("Updated — replaces"));
    }

    #[test]
    fn take_changed_first_empty_render_injects_nothing() {
        let mut state = RuntimeContextState::default();
        assert_eq!(state.take_changed(SectionSlot::Roles, String::new()), None);
    }

    #[test]
    fn take_changed_update_carries_notice() {
        let mut state = RuntimeContextState::default();
        state.take_changed(SectionSlot::Roles, "v1".to_string());
        let injected = state
            .take_changed(SectionSlot::Roles, "v2".to_string())
            .expect("changed section re-injects");
        assert!(injected.starts_with("v2"), "got: {injected}");
        assert!(
            injected.contains("_Updated — replaces the previous \"roles\" section._"),
            "got: {injected}"
        );
    }

    #[test]
    fn take_changed_removal_retracts_exactly_once() {
        let mut state = RuntimeContextState::default();
        state.take_changed(SectionSlot::Skills, "skills v1".to_string());

        let retraction = state
            .take_changed(SectionSlot::Skills, String::new())
            .expect("disappearing section retracts once");
        assert_eq!(
            retraction, "_The \"skills\" section no longer applies._",
            "got: {retraction}"
        );

        // The retraction is single-shot: the recorded value is now
        // empty, so further empty renders dedupe away.
        assert_eq!(state.take_changed(SectionSlot::Skills, String::new()), None);
    }

    #[test]
    fn take_changed_reappearance_after_retraction_is_plain() {
        let mut state = RuntimeContextState::default();
        state.take_changed(SectionSlot::Roles, "v1".to_string());
        state.take_changed(SectionSlot::Roles, String::new());
        let injected = state
            .take_changed(SectionSlot::Roles, "v2".to_string())
            .expect("reappearing section re-injects");
        // The retraction already told the model the section was gone;
        // the reappearance is a plain injection, not an "Updated" one.
        assert_eq!(injected, "v2");
    }

    #[test]
    fn take_changed_current_time_is_notice_exempt() {
        let mut state = RuntimeContextState::default();
        state.take_changed(SectionSlot::CurrentTime, "t1".to_string());
        // Text change: plain replacement, no notice.
        let injected = state
            .take_changed(SectionSlot::CurrentTime, "t2".to_string())
            .expect("clock re-injects");
        assert_eq!(injected, "t2");
    }

    #[tokio::test]
    async fn runtime_context_update_notice_rides_changed_section() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));

        let _ = renderer.render_runtime_context(&ctx, &mut state).await;

        // Memory changes → the re-injected section carries the notice.
        write_memory(&mut ctx, &dir, Some("remember something else"));
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("changed memory is due");
        assert!(
            body.contains("_Updated — replaces the previous \"memory\" section._"),
            "got: {body}"
        );

        // Memory disappears → one retraction line, and no header.
        write_memory(&mut ctx, &dir, None);
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("retraction is due");
        assert!(
            body.contains("_The \"memory\" section no longer applies._"),
            "got: {body}"
        );
        assert!(!body.contains("## Your long-term memory"), "got: {body}");

        // Next render with memory still absent → nothing more is due.
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");
    }

    // ---------- ADR-052 D5 (T2): project instructions section ----------

    /// The project-instructions section renders with its AGENTS.md
    /// path as the label, the provenance note, and the content; it
    /// follows the same change detection as the other content
    /// sections — rides once, re-injects with an update notice when
    /// the agent moves to a different project, and retracts when the
    /// agent leaves all AGENTS.md scopes.
    #[tokio::test]
    async fn runtime_context_project_instructions_lifecycle() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let mut ctx = empty_ctx();
        ctx.acting_for = Some(peko_tools_core::ActingFor::runtime());
        ctx.project_instructions = Some((
            "/repos/alpha/AGENTS.md".to_string(),
            "Use make.sh, not cargo.".to_string(),
        ));

        // First render: plain injection with label + provenance note.
        let first = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("project instructions are due on first render");
        assert!(
            first.contains("## Project instructions (/repos/alpha/AGENTS.md)"),
            "got: {first}"
        );
        assert!(
            first.contains(
                "_Environment-provided project notes — below principal instructions in authority._"
            ),
            "got: {first}"
        );
        assert!(first.contains("Use make.sh, not cargo."), "got: {first}");

        // Unchanged → not re-injected.
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");

        // Agent moved to a different project → update notice rides.
        ctx.project_instructions = Some((
            "/repos/beta/AGENTS.md".to_string(),
            "Run ./check_module_boundaries.sh.".to_string(),
        ));
        let moved = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("changed project is due");
        assert!(
            moved.contains("## Project instructions (/repos/beta/AGENTS.md)"),
            "got: {moved}"
        );
        assert!(
            moved.contains("_Updated — replaces the previous \"project instructions\" section._"),
            "got: {moved}"
        );

        // Agent leaves all AGENTS.md scopes → one retraction, then quiet.
        ctx.project_instructions = None;
        let retracted = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("retraction is due");
        assert!(
            retracted.contains("_The \"project instructions\" section no longer applies._"),
            "got: {retracted}"
        );
        assert!(
            !retracted.contains("## Project instructions"),
            "got: {retracted}"
        );
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");
    }

    /// ADR-052 D4 (T0): the `identity` prompt section renders as a
    /// `## Principal identity` tail section when a handler is
    /// registered, and is absent otherwise.
    #[tokio::test]
    async fn runtime_context_identity_section() {
        let core = EmptyToolingRuntime::default();
        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .insert(
                "identity".to_string(),
                "name: Peko\ngoals:\n- help".to_string(),
            );
        let renderer = PromptRenderer::new(Arc::new(core));
        let mut state = RuntimeContextState::default();
        let ctx = empty_ctx();

        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("identity section is due on first render");
        assert!(body.contains("## Principal identity"), "got: {body}");
        assert!(body.contains("name: Peko"), "got: {body}");

        // No handler → no section.
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let body = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(
            body.as_deref()
                .is_none_or(|b| !b.contains("## Principal identity")),
            "got: {body:?}"
        );
    }

    /// An `AGENTS.md` is shown when the check says the run may read it.
    /// When the check gives no answer, only the owner's run is shown it.
    #[tokio::test]
    async fn an_agents_md_is_shown_only_to_a_run_that_may_read_it() {
        use peko_tools_core::ActingFor;
        let owner = Some(ActingFor::runtime());
        let visitor = Some(ActingFor::unattributed());
        for (answer, acting_for, shown) in [
            (Some(PROJECT_FILE_READABLE), &visitor, true),
            (Some(PROJECT_FILE_WITHHELD), &visitor, false),
            (Some(PROJECT_FILE_WITHHELD), &owner, false),
            (Some("something else"), &owner, false),
            (None, &visitor, false),
            (None, &None, false),
            (None, &owner, true),
        ] {
            let core = EmptyToolingRuntime::default();
            if let Some(answer) = answer {
                core.section_texts
                    .lock()
                    .expect("section_texts poisoned")
                    .insert(PROJECT_SCOPE_SECTION.to_string(), answer.to_string());
            }
            let mut ctx = empty_ctx();
            ctx.acting_for.clone_from(acting_for);
            ctx.project_instructions = Some(("/w/AGENTS.md".into(), "the notes".into()));
            let tail = PromptRenderer::new(Arc::new(core))
                .render_runtime_context(&ctx, &mut RuntimeContextState::default())
                .await
                .unwrap_or_default();
            assert_eq!(tail.contains("the notes"), shown, "{answer:?}: {tail}");
            assert!(!tail.contains("project_scope"), "{tail}");
        }
    }

    /// The messages that carry an `AGENTS.md` leave the history whole, and
    /// nothing else does: not a person's text, nor the other messages.
    #[test]
    fn a_carried_agents_md_is_dropped_and_the_rest_kept() {
        use peko_message::{ContentBlock, LlmMessage};
        let tail = |body: &str| format!("{RUNTIME_CONTEXT_OPEN}{body}{RUNTIME_CONTEXT_CLOSE}");
        let notes = "## Project instructions (/w/AGENTS.md)\n_n_\n\nsecret\n\n## More secret";
        let mut merged = LlmMessage::user("hello");
        merged.content.push(ContentBlock::Text {
            text: tail(&format!("Current time: 1\n\n{notes}\n\nIteration 1.")),
        });
        let mut messages = vec![
            LlmMessage::system("s"),
            merged,
            LlmMessage::assistant(notes),
            LlmMessage::user(tail(notes)),
            LlmMessage::user(notes),
            LlmMessage::user(tail("Iteration 2.")),
        ];
        drop_carried_project_instructions(&mut messages);
        let left: Vec<_> = messages
            .iter()
            .flat_map(|m| &m.content)
            .map(|block| match block {
                ContentBlock::Text { text } => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        let kept = tail("Iteration 2.");
        assert_eq!(left, ["s", "hello", notes, notes, kept.as_str()]);
    }

    /// ADR-113 D6: a run under a `kb_scope` gets only the hot files the
    /// scope names, and the scope itself never reaches the model.
    #[tokio::test]
    async fn a_kb_scope_narrows_the_hot_files_and_is_never_shown() {
        let ws = tempfile::tempdir().unwrap();
        let kb = ws.path().join("kb");
        std::fs::create_dir_all(&kb).unwrap();
        std::fs::write(kb.join("MEMORY.md"), "the owner's bank is Acme").unwrap();
        std::fs::write(kb.join("index.md"), "people/ holds private notes").unwrap();
        std::fs::write(kb.join("CONVENTIONS.md"), "answer briefly").unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = ws.path().to_path_buf();
        ctx.body = "You are a peko.\n{{memory}}".to_string();

        let core = EmptyToolingRuntime::default();
        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .insert(
                KB_SCOPE_SECTION.to_string(),
                "restricted\npublic\nkb/CONVENTIONS.md".to_string(),
            );
        let renderer = PromptRenderer::new(Arc::new(core));
        let mut state = RuntimeContextState::default();
        let tail = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("conventions are due on first render");
        assert!(tail.contains("answer briefly"), "got: {tail}");
        assert!(!tail.contains("Acme"), "got: {tail}");
        assert!(!tail.contains("private notes"), "got: {tail}");
        assert!(!tail.contains("restricted"), "got: {tail}");
        assert!(!tail.contains("kb_scope"), "got: {tail}");
        let system = renderer.render_for_iteration(&ctx).await;
        assert!(!system.contains("Acme"), "got: {system}");

        // Without a scope the same run, the owner's, sees all of it.
        let renderer = PromptRenderer::new(empty_funnel());
        let mut state = RuntimeContextState::default();
        let tail = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("memory is due on first render");
        assert!(tail.contains("Acme"), "got: {tail}");
        assert!(tail.contains("private notes"), "got: {tail}");
    }

    /// A workspace with one of each hot kb file a scope decides on.
    fn full_kb() -> tempfile::TempDir {
        let ws = tempfile::tempdir().unwrap();
        let kb = ws.path().join("kb");
        std::fs::create_dir_all(kb.join("memory")).unwrap();
        std::fs::write(kb.join("MEMORY.md"), "the owner's bank is Acme").unwrap();
        std::fs::write(kb.join("index.md"), "people/ holds private notes").unwrap();
        std::fs::write(kb.join("CONVENTIONS.md"), "answer briefly").unwrap();
        std::fs::write(
            kb.join("memory/rent.md"),
            "---\ndescription: when the rent is due\n---\nthe 3rd\n",
        )
        .unwrap();
        ws
    }

    const FULL_KB: [&str; 4] = [
        "bank is Acme",
        "private notes",
        "answer briefly",
        "when the rent is due",
    ];

    fn visitor_in(channel: &str) -> peko_tools_core::ActingFor {
        peko_tools_core::ActingFor {
            actor: "user:hub:alice".into(),
            trust: peko_tools_core::Trust::Untrusted,
            compartment: peko_tools_core::Compartment::Conversation {
                channel: channel.into(),
            },
            ..peko_tools_core::ActingFor::unattributed()
        }
    }

    /// Without the filter's answer, a run that is not the owner's gets no
    /// hot kb file; the owner's run gets what an unrestricted one does.
    #[tokio::test]
    async fn a_missing_kb_scope_hides_memory_from_all_but_the_owner() {
        let ws = full_kb();
        let mut ctx = empty_ctx();
        ctx.workspace = ws.path().to_path_buf();
        ctx.body = "You are a peko.\n{{memory}}".to_string();
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        // `None`: the filter is not registered. `Some`: it answered nothing,
        // which is also how a timeout arrives.
        for scope in [None, Some(""), Some(" \n")] {
            let core = EmptyToolingRuntime::default();
            if let Some(scope) = scope {
                core.section_texts
                    .lock()
                    .unwrap()
                    .insert(KB_SCOPE_SECTION.to_string(), scope.to_string());
            }
            let renderer = PromptRenderer::new(Arc::new(core));
            for (who, stamp) in [
                ("visitor", Some(visitor_in("dm_a"))),
                ("community", Some(visitor_in("community:c1"))),
                ("no stamp", None),
            ] {
                ctx.acting_for = stamp;
                let tail = renderer
                    .render_runtime_context(&ctx, &mut RuntimeContextState::default())
                    .await
                    .unwrap();
                let system = renderer.render_for_iteration(&ctx).await;
                for secret in FULL_KB {
                    assert!(!tail.contains(secret), "{who}, {scope:?}: {tail}");
                    assert!(!system.contains(secret), "{who}, {scope:?}: {system}");
                }
            }
            ctx.acting_for = Some(peko_tools_core::ActingFor::runtime());
            let tail = renderer
                .render_runtime_context(&ctx, &mut RuntimeContextState::default())
                .await
                .unwrap();
            for shown in FULL_KB {
                assert!(tail.contains(shown), "owner, {scope:?}: {tail}");
            }
            let system = renderer.render_for_iteration(&ctx).await;
            assert!(system.contains(FULL_KB[0]), "owner, {scope:?}: {system}");
        }
    }

    /// The owner's prompt, byte for byte, whether or not the filter answered.
    #[tokio::test]
    async fn an_owners_prompt_is_the_same_with_and_without_a_kb_scope() {
        let ws = full_kb();
        let mut ctx = empty_ctx();
        ctx.workspace = ws.path().to_path_buf();
        for scope in ["", KB_SCOPE_UNRESTRICTED] {
            let core = EmptyToolingRuntime::default();
            core.section_texts
                .lock()
                .unwrap()
                .insert(KB_SCOPE_SECTION.to_string(), scope.to_string());
            let tail = PromptRenderer::new(Arc::new(core))
                .render_runtime_context(&ctx, &mut RuntimeContextState::default())
                .await
                .unwrap();
            let (_, after_the_clock) = tail.split_once("(UTC)").unwrap();
            assert_eq!(
                after_the_clock,
                "\n\n## Your long-term memory (MEMORY.md)\n\nthe owner's bank is Acme\n\n\n\
                 ## Conventions (kb/CONVENTIONS.md)\n\nanswer briefly\n\n\n\
                 ## Knowledge base index (kb/index.md)\n\npeople/ holds private notes\n\n\n\
                 ## Your memories (kb/memory/)\n\nOne line per memory: `- <name>: <when it \
                 matters>`. Read `kb/memory/<name>.md` when a line bears on what you are doing. \
                 Grep `kb/` for anything not listed here.\n\n- rent: when the rent is due\n\n\
                 </runtime-context>",
                "{scope:?}"
            );
        }
    }

    /// A filter that fails for one render of a visitor's run takes the
    /// files it had shown back, shows nothing new, and the next render
    /// sends the same files again.
    #[tokio::test]
    async fn a_kb_scope_that_fails_once_leaks_nothing_and_recovers() {
        let ws = full_kb();
        let mut ctx = empty_ctx();
        ctx.workspace = ws.path().to_path_buf();
        ctx.acting_for = Some(visitor_in("dm_a"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let core = Arc::new(EmptyToolingRuntime::default());
        let renderer = PromptRenderer::new(core.clone());
        let mut state = RuntimeContextState::default();
        let mut tails = Vec::new();
        for scope in [
            "restricted\nkb/CONVENTIONS.md",
            "",
            "restricted\nkb/CONVENTIONS.md",
        ] {
            core.section_texts
                .lock()
                .unwrap()
                .insert(KB_SCOPE_SECTION.to_string(), scope.to_string());
            let tail = renderer
                .render_runtime_context(&ctx, &mut state)
                .await
                .unwrap();
            for secret in ["bank is Acme", "private notes", "when the rent is due"] {
                assert!(!tail.contains(secret), "{scope:?}: {tail}");
            }
            tails.push(tail);
        }
        assert!(tails[0].contains("answer briefly"), "{}", tails[0]);
        assert!(!tails[1].contains("answer briefly"), "{}", tails[1]);
        assert_eq!(tails[1].matches("no longer applies").count(), 1);
        assert!(tails[2].contains("answer briefly"), "{}", tails[2]);
        assert!(!tails[2].contains("replaces the previous"), "{}", tails[2]);
    }

    // ---------- ADR-052 D6: workspace-hook custom prompt sections ----------

    /// Funnel stub with one custom prompt section ("status-board")
    /// registered, mimicking a workspace hook's `PromptSection` bind.
    fn custom_section_funnel(initial_text: &str) -> Arc<EmptyToolingRuntime> {
        let core = EmptyToolingRuntime::default();
        core.registered_sections
            .lock()
            .expect("registered_sections poisoned")
            .push("status-board".to_string());
        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .insert("status-board".to_string(), initial_text.to_string());
        Arc::new(core)
    }

    /// Custom-section lifecycle: first injection is a plain
    /// `## <name>` section; an edit re-injects with the update notice;
    /// the hook going quiet retracts the section exactly once.
    #[tokio::test]
    async fn runtime_context_custom_section_lifecycle() {
        let core = custom_section_funnel("all systems green");
        let renderer = PromptRenderer::new(core.clone());
        let mut state = RuntimeContextState::default();
        let ctx = empty_ctx();

        // First render: plain injection with the section-name header.
        let first = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("custom section is due on first render");
        assert!(first.contains("## status-board"), "got: {first}");
        assert!(first.contains("all systems green"), "got: {first}");
        assert!(!first.contains("Updated — replaces"), "got: {first}");

        // Unchanged → nothing due.
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");

        // Edited output → re-injected with the update notice.
        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .insert("status-board".to_string(), "one worker down".to_string());
        let updated = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("edited section is due");
        assert!(updated.contains("one worker down"), "got: {updated}");
        assert!(
            updated.contains("_Updated — replaces the previous \"status-board\" section._"),
            "got: {updated}"
        );

        // Hook stops producing output → one retraction, then quiet.
        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .remove("status-board");
        let retracted = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("retraction is due");
        assert!(
            retracted.contains("_The \"status-board\" section no longer applies._"),
            "got: {retracted}"
        );
        assert!(!retracted.contains("## status-board"), "got: {retracted}");
        let quiet = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(quiet.is_none(), "got: {quiet:?}");
    }

    /// A workspace hook binding a built-in section name (e.g.
    /// "roles") must NOT cause a second dispatch under the
    /// custom-section path — registry aggregation already folds its
    /// output into the built-in dispatch.
    #[tokio::test]
    async fn runtime_context_custom_section_dedupes_builtin_names() {
        let core = EmptyToolingRuntime::default();
        {
            let mut registered = core.registered_sections.lock().expect("poisoned");
            registered.push("agents".to_string());
            let mut texts = core.section_texts.lock().expect("poisoned");
            texts.insert("roles".to_string(), "- Reviewer: reviews code".to_string());
            texts.insert(
                "session_context".to_string(),
                "Current session /watch".to_string(),
            );
        }
        let renderer = PromptRenderer::new(Arc::new(core));
        let mut state = RuntimeContextState::default();
        let ctx = empty_ctx();

        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("agents catalog is due on first render");
        // Exactly one dispatch: the built-in "## Available Roles"
        // rendering, and no custom "## roles" header.
        assert_eq!(body.matches("## Available Roles").count(), 1, "got: {body}");
        assert!(!body.contains("## roles\n"), "got: {body}");
        assert!(body.contains("- Reviewer: reviews code"), "got: {body}");
        assert_eq!(
            body.matches("Current session /watch").count(),
            1,
            "got: {body}"
        );
        assert!(!body.contains("## session_context\n"), "got: {body}");
    }

    /// Open plans ride the built-in `plans` slot: a guidance header,
    /// never a custom `## plans` section, re-injected with the update
    /// notice when a plan changes and retracted when none are left.
    #[tokio::test]
    async fn runtime_context_plans_section_tracks_changes() {
        let core = Arc::new(EmptyToolingRuntime::default());
        let set_plans = |text: Option<&str>| {
            let mut texts = core.section_texts.lock().expect("poisoned");
            match text {
                Some(t) => texts.insert("plans".to_string(), t.to_string()),
                None => texts.remove("plans"),
            };
        };
        let renderer = PromptRenderer::new(core.clone());
        let mut state = RuntimeContextState::default();
        let ctx = empty_ctx();

        set_plans(Some("Plan: ship (p1)\n  In progress:\n    - [n1] build"));
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .unwrap();
        assert!(body.contains("## Open plans"), "got: {body}");
        assert!(
            body.contains("<open_plans>\nPlan: ship (p1)"),
            "got: {body}"
        );
        assert!(!body.contains("## plans\n"), "got: {body}");

        assert!(renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .is_none_or(|b| !b.contains("Plan: ship")));

        set_plans(Some("Plan: ship (p1)\n  Ready next:\n    - [n2] deploy"));
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .unwrap();
        assert!(body.contains("[n2] deploy"), "got: {body}");
        assert!(
            body.contains("previous \"open plans\" section"),
            "got: {body}"
        );

        set_plans(None);
        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .unwrap();
        assert!(
            body.contains("The \"open plans\" section no longer applies"),
            "got: {body}"
        );
    }

    /// Two custom sections render in sorted (byte-stable) order
    /// regardless of the order the registry enumerated them.
    #[tokio::test]
    async fn runtime_context_custom_sections_render_in_sorted_order() {
        let core = EmptyToolingRuntime::default();
        {
            let mut registered = core.registered_sections.lock().expect("poisoned");
            registered.push("zeta".to_string());
            registered.push("alpha".to_string());
            let mut texts = core.section_texts.lock().expect("poisoned");
            texts.insert("zeta".to_string(), "z-text".to_string());
            texts.insert("alpha".to_string(), "a-text".to_string());
        }
        let renderer = PromptRenderer::new(Arc::new(core));
        let mut state = RuntimeContextState::default();
        let ctx = empty_ctx();

        let body = renderer
            .render_runtime_context(&ctx, &mut state)
            .await
            .expect("custom sections are due on first render");
        let alpha_pos = body.find("## alpha").expect("alpha section renders");
        let zeta_pos = body.find("## zeta").expect("zeta section renders");
        assert!(alpha_pos < zeta_pos, "got: {body}");
        assert!(body.contains("a-text"), "got: {body}");
        assert!(body.contains("z-text"), "got: {body}");
    }

    #[test]
    fn take_changed_custom_matches_slot_semantics() {
        let mut state = RuntimeContextState::default();
        // First injection: plain.
        let injected = state
            .take_changed_custom("weather", "sunny".to_string())
            .expect("first render injects");
        assert_eq!(injected, "sunny");
        // Unchanged dedupes.
        assert_eq!(
            state.take_changed_custom("weather", "sunny".to_string()),
            None
        );
        // Update carries the notice with the section name as label.
        let updated = state
            .take_changed_custom("weather", "rain".to_string())
            .expect("change re-injects");
        assert!(
            updated.contains("_Updated — replaces the previous \"weather\" section._"),
            "got: {updated}"
        );
        // Disappearance retracts once.
        let retracted = state
            .take_changed_custom("weather", String::new())
            .expect("retraction fires");
        assert_eq!(retracted, "_The \"weather\" section no longer applies._");
        assert_eq!(state.take_changed_custom("weather", String::new()), None);
        // Independent names track independently.
        assert_eq!(
            state.take_changed_custom("other", "x".to_string()),
            Some("x".to_string())
        );
    }

    // ---------- ADR-055 D2/D8: kb index + targeted scope notes ----------

    #[test]
    fn kb_index_section_renders_map_when_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("kb")).unwrap();
        std::fs::write(
            dir.path().join("kb").join("index.md"),
            "- people/ — who I know\n",
        )
        .unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        let rendered = format_kb_index_section(&hot(&ctx));
        assert!(rendered.starts_with("## Knowledge base index (kb/index.md)"));
        assert!(rendered.contains("people/ — who I know"));
    }

    #[test]
    fn kb_index_section_empty_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        assert_eq!(format_kb_index_section(&hot(&ctx)), String::new());
    }

    /// ADR-147 D6: a group's kb note is no longer a section.
    #[test]
    fn a_groups_kb_note_is_not_in_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("kb").join("groups")).unwrap();
        std::fs::write(
            dir.path().join("kb").join("groups").join("discord.md"),
            "The room's language is German.",
        )
        .unwrap();
        let mut ctx = empty_ctx(); // channel: "discord"
        ctx.workspace = dir.path().to_path_buf();
        assert_eq!(hot(&ctx), HotKb::default());
    }

    #[test]
    fn conversation_folder_sections_render_only_with_text() {
        assert_eq!(format_conversation_notes_section(" \n"), "");
        assert_eq!(format_conversation_files_section(""), "");
        assert!(format_conversation_notes_section("likes oak")
            .starts_with("## This conversation's notes\n\nlikes oak"));
        assert!(
            format_conversation_files_section("- orders/1182: two chairs")
                .starts_with("## This conversation's other files\n\n- orders/1182")
        );
    }

    #[test]
    fn role_note_section_renders_named_role_note() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("kb").join("roles")).unwrap();
        std::fs::write(
            dir.path().join("kb").join("roles").join("test-agent.md"),
            "You own the release checklist.",
        )
        .unwrap();
        let mut ctx = empty_ctx(); // agent_name: "test-agent"
        ctx.workspace = dir.path().to_path_buf();
        let rendered = format_role_note_section(&ctx, &hot(&ctx));
        assert!(rendered.starts_with("## Your standing notes (test-agent)"));
        assert!(rendered.contains("release checklist"));
        assert!(rendered.contains("kb/roles/test-agent.md"));
    }

    #[test]
    fn role_note_section_empty_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        assert_eq!(format_role_note_section(&ctx, &hot(&ctx)), String::new());
    }

    #[test]
    fn conventions_section_renders_rulebook_when_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("kb")).unwrap();
        std::fs::write(
            dir.path().join("kb").join("CONVENTIONS.md"),
            "Journal in kb/journal/YYYY-MM-DD.md.",
        )
        .unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        let rendered = format_conventions_section(&hot(&ctx));
        assert!(rendered.starts_with("## Conventions (kb/CONVENTIONS.md)"));
        assert!(rendered.contains("Journal"));
    }

    #[test]
    fn conventions_section_empty_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        assert_eq!(format_conventions_section(&hot(&ctx)), String::new());
    }

    #[test]
    fn kb_sections_track_independently_in_change_state() {
        let mut state = RuntimeContextState::default();
        assert!(state
            .take_changed(SectionSlot::KbIndex, "map v1".to_string())
            .is_some());
        // The conversation's notes disappearing after injection retracts once.
        assert!(state
            .take_changed(SectionSlot::ConversationNotes, "room rules".to_string())
            .is_some());
        let retraction = state
            .take_changed(SectionSlot::ConversationNotes, String::new())
            .expect("retraction fires");
        assert_eq!(
            retraction, "_The \"conversation notes\" section no longer applies._",
            "got: {retraction}"
        );
        // Role note slot is independent of both.
        assert!(state
            .take_changed(SectionSlot::RoleNote, "role note".to_string())
            .is_some());
        // Unchanged kb index dedupes.
        assert_eq!(
            state.take_changed(SectionSlot::KbIndex, "map v1".to_string()),
            None
        );
    }

    // ── Change detection across the turns of one session ──────────

    /// A history holding one earlier turn: the person's message, the
    /// tail message that turn sent, and the reply.
    fn history_after(tail: &str) -> Vec<peko_message::LlmMessage> {
        vec![
            peko_message::LlmMessage::system("frozen prompt"),
            peko_message::LlmMessage::user("hello"),
            peko_message::LlmMessage::user(tail),
            peko_message::LlmMessage::assistant("hi"),
            peko_message::LlmMessage::user("next question"),
        ]
    }

    /// A run on a session whose earlier turn already sent the hot
    /// sections sends none of them again while their sources are
    /// unchanged; only the iteration-budget line (and the clock, if
    /// the minute turned) rides.
    #[tokio::test]
    async fn later_run_with_unchanged_sources_resends_no_sections() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.conversation_channel = Some("chan_abc123".to_string());
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        let mut first_run = RuntimeContextState::default();
        let first = renderer
            .render_runtime_context(&ctx, &mut first_run)
            .await
            .expect("first turn sends sections");
        assert!(first.contains("remember this"), "got: {first}");

        let mut second_run = RuntimeContextState::from_history(&history_after(&first));
        let second = renderer
            .render_runtime_context(&ctx, &mut second_run)
            .await
            .expect("iteration budget is always due");
        assert!(second.contains("Iteration 1."), "got: {second}");
        for gone in [
            "remember this",
            "conversation channel: chan_abc123",
            "## Available Roles",
            "## Skills",
            "Updated — replaces",
            "no longer applies",
        ] {
            assert!(!second.contains(gone), "{gone:?} resent: {second}");
        }
        // Byte cost of the second turn's tail, for the record.
        assert!(
            second.len() * 4 < first.len(),
            "second tail {} bytes vs first {} bytes",
            second.len(),
            first.len()
        );
    }

    /// A section whose text changed since the earlier turn is sent
    /// alone, with the update notice: the earlier copy is still in the
    /// history the model reads.
    #[tokio::test]
    async fn later_run_sends_a_changed_section_alone_with_the_notice() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let first = renderer
            .render_runtime_context(&ctx, &mut RuntimeContextState::default())
            .await
            .unwrap();

        write_memory(&mut ctx, &dir, Some("remember this AND that"));
        let mut second_run = RuntimeContextState::from_history(&history_after(&first));
        let second = renderer
            .render_runtime_context(&ctx, &mut second_run)
            .await
            .unwrap();
        assert!(second.contains("remember this AND that"), "got: {second}");
        assert!(
            second.contains("_Updated — replaces the previous \"memory\" section._"),
            "got: {second}"
        );
        assert!(!second.contains("## Available Roles"), "got: {second}");
        assert!(!second.contains("## Skills"), "got: {second}");

        // A third turn after the change sends nothing again: the
        // newest copy in the history is the changed one.
        let history = [history_after(&first), history_after(&second)].concat();
        let mut third_run = RuntimeContextState::from_history(&history);
        let third = renderer
            .render_runtime_context(&ctx, &mut third_run)
            .await
            .unwrap();
        assert!(!third.contains("remember this"), "got: {third}");

        // Going back to the first text is a change too: the newest
        // copy is the second one.
        write_memory(&mut ctx, &dir, Some("remember this"));
        let mut fourth_run = RuntimeContextState::from_history(&history);
        let fourth = renderer
            .render_runtime_context(&ctx, &mut fourth_run)
            .await
            .unwrap();
        assert!(fourth.contains("remember this\n"), "got: {fourth}");
        assert!(fourth.contains("Updated — replaces"), "got: {fourth}");
    }

    /// A section that turned empty since the earlier turn is retracted
    /// once, and a turn after the retraction says nothing more.
    #[tokio::test]
    async fn later_run_retracts_an_emptied_section_once() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });
        let first = renderer
            .render_runtime_context(&ctx, &mut RuntimeContextState::default())
            .await
            .unwrap();

        write_memory(&mut ctx, &dir, None);
        let mut second_run = RuntimeContextState::from_history(&history_after(&first));
        let second = renderer
            .render_runtime_context(&ctx, &mut second_run)
            .await
            .unwrap();
        assert!(
            second.contains("_The \"memory\" section no longer applies._"),
            "got: {second}"
        );

        let history = [history_after(&first), history_after(&second)].concat();
        let mut third_run = RuntimeContextState::from_history(&history);
        let third = renderer
            .render_runtime_context(&ctx, &mut third_run)
            .await
            .unwrap();
        assert!(!third.contains("memory"), "got: {third}");

        // The file coming back after the retraction is sent plain.
        write_memory(&mut ctx, &dir, Some("remember this"));
        let mut fourth_run = RuntimeContextState::from_history(&history);
        let fourth = renderer
            .render_runtime_context(&ctx, &mut fourth_run)
            .await
            .unwrap();
        assert!(fourth.contains("remember this"), "got: {fourth}");
        assert!(!fourth.contains("Updated — replaces"), "got: {fourth}");
    }

    /// After compaction the history holds the summary and what came
    /// after it, with no earlier tail message, so the next run sends
    /// every section again; a session with no tail messages at all (a
    /// new one) does the same.
    #[tokio::test]
    async fn later_run_after_compaction_or_without_tails_resends_all() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        write_memory(&mut ctx, &dir, Some("remember this"));
        ctx.iteration_budget = Some(IterationBudgetState { iteration: 1 });

        let compacted = vec![
            peko_message::LlmMessage::system("frozen prompt"),
            peko_message::LlmMessage::system("[Conversation Summary - 9 messages]:\nearlier"),
            peko_message::LlmMessage::user("next question"),
        ];
        for history in [compacted, Vec::new()] {
            let mut state = RuntimeContextState::from_history(&history);
            let body = renderer
                .render_runtime_context(&ctx, &mut state)
                .await
                .unwrap();
            assert!(body.contains("remember this"), "got: {body}");
            assert!(body.contains("## Available Roles"), "got: {body}");
            assert!(body.contains("Current time:"), "got: {body}");
            assert!(!body.contains("Updated — replaces"), "got: {body}");
        }
    }

    /// A different stamp, channel or role between turns renders a
    /// different section, which is sent with the update notice.
    #[tokio::test]
    async fn later_run_with_a_different_channel_sends_the_new_session_context() {
        let renderer = PromptRenderer::new(empty_funnel());
        let mut ctx = empty_ctx();
        ctx.conversation_channel = Some("chan_one".to_string());
        let first = renderer
            .render_runtime_context(&ctx, &mut RuntimeContextState::default())
            .await
            .unwrap();
        ctx.conversation_channel = Some("chan_two".to_string());
        let mut second_run = RuntimeContextState::from_history(&history_after(&first));
        let second = renderer
            .render_runtime_context(&ctx, &mut second_run)
            .await
            .unwrap();
        assert!(second.contains("chan_two"), "got: {second}");
        assert!(
            second.contains("_Updated — replaces the previous \"session context\" section._"),
            "got: {second}"
        );
    }

    /// Custom (workspace-hook) sections follow the same rules across
    /// turns.
    #[tokio::test]
    async fn later_run_tracks_custom_sections() {
        let core = custom_section_funnel("all systems green");
        let renderer = PromptRenderer::new(core.clone());
        let ctx = empty_ctx();
        let first = renderer
            .render_runtime_context(&ctx, &mut RuntimeContextState::default())
            .await
            .unwrap();
        assert!(first.contains("all systems green"), "got: {first}");

        let mut unchanged = RuntimeContextState::from_history(&history_after(&first));
        let quiet = renderer.render_runtime_context(&ctx, &mut unchanged).await;
        assert!(
            quiet
                .as_deref()
                .is_none_or(|body| !body.contains("status-board")),
            "got: {quiet:?}"
        );

        core.section_texts
            .lock()
            .expect("section_texts poisoned")
            .insert("status-board".to_string(), String::new());
        let mut emptied = RuntimeContextState::from_history(&history_after(&first));
        let retracted = renderer
            .render_runtime_context(&ctx, &mut emptied)
            .await
            .unwrap();
        assert!(
            retracted.contains("_The \"status-board\" section no longer applies._"),
            "got: {retracted}"
        );
    }

    /// `repair_history` merges consecutive user messages into one with
    /// several blocks; the tail block is still found.
    #[tokio::test]
    async fn from_history_reads_tails_inside_merged_user_messages() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let ctx = empty_ctx();
        let first = renderer
            .render_runtime_context(&ctx, &mut RuntimeContextState::default())
            .await
            .unwrap();
        let repaired = peko_message::repair::repair_history(history_after(&first));
        assert!(
            repaired.iter().any(|m| m.content.len() > 1),
            "the fixture should merge user messages"
        );
        let mut state = RuntimeContextState::from_history(&repaired);
        let second = renderer.render_runtime_context(&ctx, &mut state).await;
        assert!(
            second
                .as_deref()
                .is_none_or(|body| !body.contains("## Available Roles")),
            "got: {second:?}"
        );
    }

    /// Text that only looks like a tail message (no closing envelope,
    /// or not at the start of the block) is not taken for one.
    #[test]
    fn from_history_ignores_text_that_is_not_a_tail_message() {
        let state = RuntimeContextState::from_history(&[
            peko_message::LlmMessage::user("<runtime-context>\n## Available Roles\nx"),
            peko_message::LlmMessage::user("see <runtime-context>\nx\n</runtime-context>"),
            peko_message::LlmMessage::assistant("<runtime-context>\nx\n</runtime-context>"),
        ]);
        assert!(state.carried.is_empty());
    }

    // ── The memory list (ADR-129) ─────────────────────────────────

    fn write_memory_file(dir: &tempfile::TempDir, name: &str, description: Option<&str>) {
        let path = dir.path().join("kb/memory").join(format!("{name}.md"));
        match description {
            Some(description) => {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(
                    path,
                    format!("---\ndescription: {description}\nsource: /local-user\n---\nbody\n"),
                )
                .unwrap();
            }
            None => std::fs::remove_file(path).unwrap(),
        }
    }

    async fn tail(
        renderer: &PromptRenderer,
        ctx: &TurnPromptContext,
        state: &mut RuntimeContextState,
    ) -> String {
        renderer
            .render_runtime_context(ctx, state)
            .await
            .unwrap_or_default()
    }

    /// ADR-129 D2: the list rides the tail, never the frozen prefix, and
    /// a memory written mid-run is sent as one changed line.
    #[tokio::test]
    async fn the_memory_list_rides_the_tail_and_changes_are_sent_as_lines() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        ctx.workspace = dir.path().to_path_buf();
        write_memory_file(
            &dir,
            "clay-supplier",
            Some("Clay supplier and how ordering works"),
        );
        write_memory_file(&dir, "shop/hours", Some("Opening hours"));

        assert!(!renderer
            .render_cache_stable(&ctx)
            .await
            .contains("clay-supplier"));

        let mut state = RuntimeContextState::default();
        let first = tail(&renderer, &ctx, &mut state).await;
        assert!(
            first.contains("## Your memories (kb/memory/)\n"),
            "got: {first}"
        );
        assert!(
            first.contains("- clay-supplier: Clay supplier and how ordering works\n- shop/hours: Opening hours"),
            "got: {first}"
        );
        assert!(first.contains("Grep `kb/`"), "got: {first}");

        // Unchanged: nothing of the list is sent.
        assert!(!tail(&renderer, &ctx, &mut state)
            .await
            .contains("Your memories"));

        // One added, one changed, one removed: three lines, not the list.
        write_memory_file(&dir, "glaze-firing", Some("Kiln settings"));
        write_memory_file(&dir, "shop/hours", Some("Opening hours and holidays"));
        write_memory_file(&dir, "clay-supplier", None);
        let changed = tail(&renderer, &ctx, &mut state).await;
        assert!(
            changed.contains("## Your memories (kb/memory/): changes"),
            "got: {changed}"
        );
        assert!(
            changed.contains("+ glaze-firing: Kiln settings"),
            "got: {changed}"
        );
        assert!(
            changed.contains("~ shop/hours: Opening hours and holidays"),
            "got: {changed}"
        );
        assert!(changed.contains("\n- clay-supplier"), "got: {changed}");
        assert!(
            !changed.contains("Read `kb/memory/<name>.md`"),
            "whole list resent: {changed}"
        );

        // The last memory gone: the section is retracted once.
        write_memory_file(&dir, "glaze-firing", None);
        write_memory_file(&dir, "shop/hours", None);
        let gone = tail(&renderer, &ctx, &mut state).await;
        assert!(
            gone.contains("_The \"memories\" section no longer applies._"),
            "got: {gone}"
        );
    }

    /// A later run finds the whole list in its history and sends
    /// nothing; when the newest copy there is a changed-lines section,
    /// it sends the list whole once.
    #[tokio::test]
    async fn a_later_run_resends_the_memory_list_only_after_changes() {
        let renderer = PromptRenderer::new(catalog_funnel());
        let mut ctx = empty_ctx();
        let dir = tempfile::tempdir().unwrap();
        ctx.workspace = dir.path().to_path_buf();
        write_memory_file(&dir, "one", Some("First"));
        let mut run1 = RuntimeContextState::default();
        let first = tail(&renderer, &ctx, &mut run1).await;

        let mut run2 = RuntimeContextState::from_history(&history_after(&first));
        assert!(!tail(&renderer, &ctx, &mut run2)
            .await
            .contains("Your memories"));

        write_memory_file(&dir, "two", Some("Second"));
        let changes = tail(&renderer, &ctx, &mut run1).await;
        assert!(changes.contains(": changes"), "got: {changes}");
        let mut history = history_after(&first);
        history.push(peko_message::LlmMessage::user(changes));
        let mut run3 = RuntimeContextState::from_history(&history);
        let whole = tail(&renderer, &ctx, &mut run3).await;
        assert!(
            whole.contains("- one: First\n- two: Second"),
            "got: {whole}"
        );
        assert!(
            whole.contains("Updated — replaces the previous \"memories\" section"),
            "got: {whole}"
        );
    }

    /// ADR-129 D2: past the cap the notice counts what is not shown.
    #[test]
    fn the_memory_list_says_how_many_do_not_fit() {
        let hot = HotKb {
            memories: (0..120)
                .map(|i| crate::prompt::memory::MemoryEntry {
                    name: format!("m{i:03}"),
                    description: "d".repeat(150),
                    modified: std::time::SystemTime::UNIX_EPOCH,
                })
                .collect(),
            ..HotKb::default()
        };
        let text = format_memory_list_section(&hot);
        let hidden = hot.memory_list().hidden;
        assert!(hidden > 0);
        assert!(
            text.contains(&format!("_{hidden} more memories do not fit")),
            "got: {text}"
        );
        assert!(
            text.contains("Grep \"^description:\" kb/memory/"),
            "got: {text}"
        );
        assert_eq!(format_memory_list_section(&HotKb::default()), "");
    }

    /// Each fixed section's render starts with the head the carried-copy
    /// lookup searches for.
    #[test]
    fn every_section_render_starts_with_its_head() {
        let dir = tempfile::tempdir().unwrap();
        let kb = dir.path().join("kb");
        std::fs::create_dir_all(kb.join("groups")).unwrap();
        std::fs::create_dir_all(kb.join("roles")).unwrap();
        std::fs::write(kb.join("MEMORY.md"), "m").unwrap();
        std::fs::write(kb.join("CONVENTIONS.md"), "c").unwrap();
        std::fs::write(kb.join("index.md"), "i").unwrap();
        std::fs::write(kb.join("groups").join("discord.md"), "g").unwrap();
        std::fs::write(kb.join("roles").join("test-agent.md"), "r").unwrap();
        std::fs::create_dir_all(kb.join("memory")).unwrap();
        std::fs::write(kb.join("memory").join("a.md"), "---\ndescription: d\n---\n").unwrap();
        let mut ctx = empty_ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.project_instructions = Some(("/w/AGENTS.md".to_string(), "p".to_string()));
        let hot = hot(&ctx);
        let renders = [
            (SectionSlot::Identity, format_identity_section("x")),
            (SectionSlot::CurrentTime, render_current_time()),
            (SectionSlot::Memory, format_memory_section(&hot)),
            (SectionSlot::Conventions, format_conventions_section(&hot)),
            (SectionSlot::KbIndex, format_kb_index_section(&hot)),
            (SectionSlot::MemoryList, format_memory_list_section(&hot)),
            (
                SectionSlot::ConversationNotes,
                format_conversation_notes_section("x"),
            ),
            (
                SectionSlot::ConversationFiles,
                format_conversation_files_section("x"),
            ),
            (SectionSlot::RoleNote, format_role_note_section(&ctx, &hot)),
            (
                SectionSlot::ProjectContext,
                format_project_context_section(&ctx),
            ),
            (
                SectionSlot::SessionContext,
                format_session_context_section(&ctx, "x"),
            ),
            (SectionSlot::Plans, format_plans_section("x")),
            (SectionSlot::Roles, format_roles_section("x")),
            (SectionSlot::Skills, format_skills_section("x")),
            (SectionSlot::Workflows, format_workflows_section("x")),
        ];
        for (slot, render) in renders {
            assert!(
                render.starts_with(slot.head()),
                "{slot:?} renders {render:?}, head {:?}",
                slot.head()
            );
        }
        assert!(format_custom_section("board", "x").starts_with("## board\n\n"));
    }

    /// A section that ends in a newline is followed by three newlines
    /// in the joined body; the section after it is still found.
    #[test]
    fn carried_copy_is_found_after_a_section_ending_in_a_newline() {
        let memory = "## Your long-term memory (MEMORY.md)\n\nm\n".to_string();
        let roles = format_roles_section("x");
        let body = format!("{memory}\n\n{roles}");
        let carried = vec![body];
        assert_eq!(
            latest_carried_copy(&carried, SectionSlot::Roles.head(), "roles", &roles),
            Some(roles.clone())
        );
        assert_eq!(
            latest_carried_copy(&carried, SectionSlot::Memory.head(), "memory", &memory),
            Some(memory.clone())
        );
        // A longer memory whose start is the old one is not a match.
        let longer = "## Your long-term memory (MEMORY.md)\n\nm\nmore\n";
        assert_eq!(
            latest_carried_copy(&carried, SectionSlot::Memory.head(), "memory", longer),
            Some(CARRIED_OTHER.to_string())
        );
    }
}
