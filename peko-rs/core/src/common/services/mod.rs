//! Services shared by the CLI and the engine.

pub mod daemon_process_service;

pub use daemon_process_service::{DaemonProcessService, DaemonStatus};
// Session DTOs (SessionInfo / HistoryEvent / session_event_to_history)
// live in `peko_session::session_info`. Import directly from there — the
// cleanup-invariant forbids new `pub use peko_*::*` shims.
