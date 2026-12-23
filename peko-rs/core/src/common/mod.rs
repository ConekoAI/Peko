//! Common utilities shared across Peko
//!
//! This module provides shared functionality used by both CLI and API components,
//! ensuring consistency in path resolution, configuration handling, etc.

pub mod authority;
pub mod chatgpt_plan;
pub mod config_path;
pub mod disruption;
pub mod identifiers;
pub mod keep_awake;
pub(crate) mod media;
pub mod paths;
pub mod process;
// `registry` was moved to `peko-extension-host` in Phase 8. The
// shim keeps `crate::extensions::framework::registry::*` paths working until
// Phase 10 deletes it (the only non-framework consumer is
// `tools/builtin/session.rs`, which moves to `peko-tools-builtin`).
pub mod services;
pub mod types;
pub mod vault;
pub mod vault_credential_provider;
pub mod vault_secret_store;

// Re-export commonly used items
pub use authority::{
    AuthorityError, LocalPath, RuntimeAuthority, RuntimePath, SharedPath, Tier, TierPath,
};
pub use identifiers::{validate_agent_name, ValidationError};
pub use paths::{
    default_cache_dir, default_config_dir, default_data_dir, GlobalPaths, PathResolver,
};
