//! Context compaction — persistence side.
//!
//! The orchestration (`CompactionDriver`) lives in
//! `peko-engine::compaction_driver`; the driver holds a
//! `Box<dyn CompactorBackend>` built by a
//! [`BackgroundCompactorFactory`].
//!
//! ## Module structure
//!
//! - [`types`] — pure-data DTOs (CompactionConfig, CompactionEntry,
//!   CompactionState, ContextUsageEstimate, CompactionResult,
//!   CompactionRequest, CompactionResponse). These are what the driver
//!   needs for bookkeeping and the trait-port signatures; the
//!   persistence-side `BackgroundCompactor` also consumes them.
//! - [`backend`] — `CompactorBackend` trait port the driver
//!   holds.
//! - [`factory`] — `BackgroundCompactorFactory` trait port the
//!   loop calls once per run, and its adapter over
//!   `BackgroundCompactor`.
//! - [`background`] — `BackgroundCompactor` mpsc worker.
//! - [`compaction_top`] — `Compactor`, the LLM summarization helper
//!   that produces `CompactionResult`s and estimates context size, and
//!   `load_compaction_config`, the TOML loader.
//! - [`eviction`] — front-eviction helper for
//!   `ContextWindowExceeded` recovery.
//! - [`output_rewrite`] — shortens oversized tool results.
//! - [`summary_format`] — file-ops accumulator used by
//!   `Compactor::compact`.
//! - [`turn_boundaries`] — tool-pairing preservation.

pub mod backend;
pub mod background;
pub mod compaction_top;
pub mod eviction;
pub mod factory;
pub mod output_rewrite;
pub mod summary_format;
pub mod turn_boundaries;
pub mod types;

#[cfg(test)]
mod integration_tests;

pub use backend::CompactorBackend;
pub use background::{room_for_messages, should_auto_compact, BackgroundCompactor};
pub use compaction_top::{load_compaction_config, Compactor};
pub use eviction::drop_oldest_respecting_pairs;
pub use factory::{BackgroundCompactorFactory, BackgroundCompactorFactoryAdapter};
pub use output_rewrite::{rewrite_oversized_tool_results, RewriteStats};
pub use summary_format::{
    compute_cumulative_details, extract_file_ops_from_messages, format_summary_with_file_ops,
    CompactionDetails,
};
pub use turn_boundaries::{
    classify_message, find_cut_points, select_messages_respecting_boundaries, MessageKind,
};
pub use types::{
    CompactionConfig, CompactionEntry, CompactionLimitsState, CompactionPhase, CompactionRequest,
    CompactionResponse, CompactionResult, CompactionState, ContextUsageEstimate,
};
