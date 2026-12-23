//! File persistence shared by the crates that keep state on disk.
//!
//! - `append_bytes_durable`: append to a JSONL log and flush it.
//! - `atomic_write` and its variants: replace a whole file.
//! - `read_json_or_set_aside`: read a JSON state file without letting the
//!   next write erase one that cannot be read.
//! - `FileLock`: one writer at a time for an append-only store.
//! - `WorkspaceFileLock` (ADR-065): one writer at a time for a file in an
//!   agent's workspace.
//!
//! Leaf-sized on purpose: `default_workspace_lock_dir` mirrors
//! `peko_tools_core::paths::default_data_dir` rather than pull tool
//! contracts in.

mod atomic;
mod durable;
mod file_lock;
mod workspace_lock;

pub use atomic::{
    atomic_write, atomic_write_private, atomic_write_unsynced, read_json_or_set_aside,
};
pub use durable::append_bytes_durable;
pub use file_lock::{FileLock, DEFAULT_STALE_LOCK_MS};
pub use workspace_lock::{
    default_workspace_lock_dir, lock_file_path, WorkspaceFileLock,
    DEFAULT_WORKSPACE_LOCK_TIMEOUT_MS,
};
