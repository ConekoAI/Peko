//! `peko-channel` — multi-principal chat primitive.
//!
//! A `Channel` is a persistent chat container with N members, where each
//! member subscribes, polls for new messages, and decides-to-respond via
//! subagent dispatch. The polling semantic (vs. passive push) prevents
//! the multi-agent infinite-feedback loop the user's group-chat design
//! explicitly calls out.
//!
//! ## Crate boundary
//!
//! - [`port`] — `ChannelPort` trait (consumer-defined). Operations:
//!   `create`, `invite`, `post`, `peek`, `leave`, `list_members`,
//!   `list_for_principal`. Errors via [`port::ChannelError`].
//! - [`responder`] — `ChannelResponder` trait (also consumer-defined).
//!   One method: `consider_response(ctx)`. This crate ships the
//!   `NoopChannelResponder`; the production `GroupWakeResponder` (a
//!   user's mention wakes the principal in a group channel) lives in
//!   the root crate (`daemon/channel_binding.rs`) because turn-driving
//!   needs the subagent executor.
//! - [`store`] — `ChannelStore: ChannelPort` (file-backed JSONL event
//!   log + member set; PR-5b replaces the prior `peko_plan`-backed
//!   DAG with an append-only log).
//! - [`subscription`] — `ChannelSubscriber` (per-member poll loop;
//!   `tick_once` is the test seam).
//! - [`cursors`] — `ChannelCursors` (per-channel runtime-tier
//!   "last_read_task_id" map).
//! - [`read_marks`] — `ChannelReadMarks` (per-SESSION digest read
//!   positions; sibling of the per-principal subscriber cursors).
//! - [`annotations`] — `ChannelAnnotations` (ADR-155: notes on messages
//!   for the owner, kept on this computer, never in the log).
//! - [`sit_in`] — `SitIn` (ADR-155: which peko sits in on a conversation
//!   it is not a member of; kept on this computer, never on the roster).
//! - [`cost`] — metering bridge (PR-3c wires `AuditChannelMeter`).
//! - [`cli_handlers`] — handler bodies wired into `peko-rs/cli`.
//!
//! Wire types (ChannelId, ChannelEvent, ChannelMembership) live in
//! `peko-protocol`; re-exported here for ergonomic callers.
//!
//! ## Tier rule
//!
//! - Default: channels live in the **Runtime** tier (ephemeral;
//!   `<runtime_dir>/channels/<channel_id>/...`).
//! - PR-3 introduces a `PinToShared` op for opt-in promotion to the
//!   Shared tier; the Phase B authority gate is reused as-is.
//! - We do NOT introduce a 4th storage tier — channels live *in* an
//!   existing tier (per `phase-a-three-tier-storage.md`).
//!
//! ## Why no per-channel capability intersection
//!
//! Earlier drafts had a `ChannelResponder` impl wrapping subagent
//! dispatch plus a `caps::intersect_member_caps` helper to gate it.
//! That wiring was speculative when written (PR-5a) — the root crate's
//! group responder drives turns through the session's own resume path;
//! capability remains a
//! principal-level concept and channels are just a shared append-only
//! log. See `peko-channel-pr5-shipped.md` (PR-5a).
//!
//! See `multi-model-subagents-phase2-shipped.md` for the recent work
//! this composes against.
//!
//! ## Forbidden deps
//!
//! This crate must not depend on:
//! - `peko-engine` — would invert the dispatch/contract direction.
//! - `peko-core` — the root crate is a thin composition layer; leaf
//!   crates don't reach into it.
//! - `peko-cron` — orthogonal domain.
//! - `peko-protocol` for anything other than re-exports.
//! - Any `peko-extension-*` crate.
//!
//! Allowed deps: `peko-protocol` (wire types), `peko-fs-persistence`
//! (`FileLock` + `append_bytes_durable` for the JSONL log), and
//! `peko-subject` (PrincipalId).

#![allow(clippy::module_inception)]

pub mod annotations;
pub mod answering;
pub mod attention;
pub mod board;
pub mod cli_handlers;
pub mod cost;
pub mod cursors;
pub mod fs;
pub mod port;
pub mod reactions;
pub mod read_marks;
pub mod responder;
pub mod sit_in;
pub mod store;
pub mod subscription;

// Flat re-exports — channel callers should not need to know which
// submodule a type lives in. Mirrors `peko_cron::lib.rs:59-65` and
// `peko-rs/cron/src/lib.rs:53-67`.
pub use annotations::{Annotation, AnnotationRef, AnnotationWrite, ChannelAnnotations};
pub use answering::{Answering, AnsweringEntry, AnsweringPhase, AnsweringTurn, TypingEntry};
pub use attention::{AttentionItem, ChannelAttention};
pub use board::{Authority, Board, BoardItem, Covered};
pub use cli_handlers::ChannelCliRouter;
pub use cost::{audit_meter, AuditChannelMeter, ChannelMeter, NoopChannelMeter};
pub use cursors::ChannelCursors;
pub use port::{
    dm_channel_id, local_principal, portable_post, portable_proven_post, short_name_unambiguous,
    ActorInfo, Binding, CoveredBy, MemberRemoval, OwnerTaskItem, PortKeys, Registration,
    WakePolicy,
};
pub use port::{
    global_channel_port, render_answers, set_global_channel_port, validate_answers, validate_ask,
    validate_options, ChannelError, ChannelPort, ChannelQuery, Checkpoint, CreateOpts,
    NoopChannelPort, PostMsg, RemoteMember, Result, SearchPage, TailPage, Tier, MAX_ANSWER_CHARS,
    MAX_OPTIONS, MAX_OPTION_CHARS, MAX_QUESTIONS, MAX_QUESTION_CHARS, MIN_OPTIONS,
};
pub use reactions::{Reaction, Reactions, StandingReaction};
pub use read_marks::ChannelReadMarks;
pub use responder::{mentions, ChannelResponder, NoopChannelResponder, RespondCtx};
pub use sit_in::{SitIn, SitInOn};
pub use store::{
    is_post_id, member_row, new_msg_id, post_order, BlockDecision, ChannelConfig, ChannelStore,
    DeviceHead, DmRequest, GroupHome, GroupInfo, GroupInvitation, GroupRosterView, GroupVisibility,
    HubGroup, InviteLink, PekoJoinRequest, PersonMarkMove, PersonRead, PostProver, StoreSignal,
    MAX_HEAD_DEVICES, MAX_HEAD_RANGES,
};
pub use subscription::{ChannelSubscriber, SubscriptionConfig};

// Wire types live in `peko-protocol`; re-exported here for ergonomic
// callers so `peko_channel::ChannelId` reads naturally.
pub use peko_protocol::channel::{
    ChannelEvent, ChannelId, ChannelMembership, ConversationKind, ReactOp,
};
