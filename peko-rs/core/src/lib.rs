//! Peko — principal-as-actor runtime.
//!
//! Every user-facing entity is a Principal: identity, memory, governance,
//! capabilities, and a root agent. Roles (`ROLE.md` / `roles/<name>.md`),
//! skills, hooks, workflows, and MCP servers are plain files in its
//! workspace (ADR-050); presence = visibility.
//!
//! ## Ingress
//!
//! A direct message from outside — `peko send`, the desktop app, a paired
//! phone, PekoHub — lands in the sender's conversation through
//! `principal::child_turns::PeerChildTurns::ensure_child_ingress`: a DM
//! channel bound to a standing child session of its own. A group post
//! wakes the pekos it addresses (`daemon::channel_binding`).
//!
//! ## Quick start
//!
//! ```bash,ignore
//! # Create a principal and send a message
//! peko create alice
//! peko send alice "hello"
//!
//! # See all options
//! peko --help
//! ```
//!
//! ## Cargo workspace
//!
//! This crate (`peko_core`) holds the principal, agent, daemon, IPC,
//! tunnel, extension, and tool domains. The other members under `peko-rs/`
//! hold the contracts and the parts that do not need them; `peko-rs/cli`
//! and `peko-rs/peko-daemon` build the two binaries on top.
//!
//! Two CI gates police the boundaries and must stay green:
//!
//! - `scripts/check_module_boundaries.sh` — which modules of this crate
//!   may import which.
//! - `scripts/check_workspace_deps.py` — which workspace crates may
//!   depend on which.

#![warn(clippy::all, clippy::pedantic)]
// Silence overwhelmingly noisy/insignificant lints globally
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::return_self_not_must_use)]
#![allow(clippy::uninlined_format_args)]
#![allow(clippy::unused_async)]
#![allow(clippy::unnecessary_debug_formatting)]
#![allow(clippy::cast_lossless)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::complexity)]
#![allow(clippy::unused_self)]
#![allow(clippy::trivially_copy_pass_by_ref)]
#![allow(clippy::string_add_assign)]
#![allow(clippy::format_push_string)]
#![allow(clippy::match_same_arms)]
#![allow(clippy::needless_pass_by_value)]
#![allow(clippy::single_match_else)]
#![allow(clippy::single_match)]
#![allow(clippy::manual_let_else)]
#![allow(clippy::map_unwrap_or)]
#![allow(clippy::missing_fields_in_debug)]
#![allow(clippy::new_without_default)]
#![allow(clippy::option_map_or_none)]
#![allow(clippy::unnecessary_map_or)]
#![allow(clippy::manual_map)]
#![allow(clippy::struct_field_names)]
#![allow(clippy::ptr_arg)]
#![allow(clippy::unwrap_or_default)]
#![allow(clippy::items_after_statements)]
#![allow(clippy::unnecessary_wraps)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::cast_precision_loss)]
#![allow(clippy::redundant_closure_for_method_calls)]
#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::should_implement_trait)]
#![allow(clippy::needless_continue)]
#![allow(clippy::module_inception)]
#![allow(clippy::too_many_lines)]
#![allow(clippy::assigning_clones)]
#![allow(clippy::doc_link_with_quotes)]
#![allow(clippy::if_not_else)]
#![allow(clippy::default_trait_access)]
#![allow(clippy::borrow_deref_ref)]
#![allow(clippy::collapsible_match)]
#![allow(clippy::collapsible_str_replace)]
#![allow(clippy::doc_overindented_list_items)]
#![allow(clippy::if_same_then_else)]
#![allow(clippy::implicit_hasher)]
#![allow(clippy::io_other_error)]
#![allow(clippy::manual_unwrap_or_default)]
#![allow(clippy::map_clone)]
#![allow(clippy::no_effect_underscore_binding)]
#![allow(clippy::unnecessary_literal_bound)]
#![allow(clippy::wrong_self_convention)]
#![allow(clippy::iter_over_hash_type)]
#![allow(clippy::map_entry)]
#![allow(clippy::option_if_let_else)]
#![allow(clippy::match_like_matches_macro)]
#![allow(clippy::semicolon_if_nothing_returned)]
#![allow(clippy::needless_raw_string_hashes)]
#![allow(clippy::case_sensitive_file_extension_comparisons)]
#![allow(clippy::map_flatten)]
#![allow(clippy::let_underscore_untyped)]
#![allow(clippy::large_futures)]
#![allow(clippy::similar_names)]
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::option_map_unit_fn)]
#![allow(clippy::result_map_unit_fn)]
#![allow(clippy::filter_map_next)]
#![allow(clippy::manual_filter_map)]
#![allow(clippy::manual_find_map)]
#![allow(clippy::unnecessary_semicolon)]
#![allow(clippy::clone_on_copy)]
#![allow(clippy::used_underscore_binding)]
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::match_wildcard_for_single_variants)]

/// Paths, configuration, vault, and other shared wiring.
pub mod common;

/// Agents, subagent execution, and run limits.
pub mod agents;

/// Core side of the agentic loop (`peko-engine`).
pub mod engine;

/// Core side of session storage (`peko-session`).
pub mod session;

/// Role, skill, and MCP adapters over workspace files.
pub mod extensions;

/// Wires `PathResolver` and `Vault` into the `peko-identity` ports.
pub mod identity_compat;

/// Wires `PathResolver` and `PrincipalConfig` into the `peko-auth` ports.
pub mod auth_compat;

/// Principals: lifecycle, conversations, memory, and governance.
pub mod principal;

/// ADR-119: the browser a person shares with their pekos.
pub mod browser;

/// ADR-123: a peko uses its owner's computer (`Computer`).
pub mod computer;

/// ADR-145: a peko uses tools on its owner's other computers.
pub mod lending;

/// ADR-141: the record of every model call this computer's
/// pekos make, and the reports read from it.
pub mod usage;

/// ADR-078: acting-for stamps and the trust floor. Kept free of
/// `principal/` so `agents/` can enforce it.
pub mod security;

/// Bridges `peko_engine::AuditSink` to `peko_observability`.
pub mod observability;

/// Background-task runtime (Bash background, `Async`, cron firing,
/// messaging) and the per-session inbox.
pub mod async_exec;

/// Daemon entry surface for the `peko-daemon` crate. `LaunchMode` is part
/// of the IPC wire envelope (`ipc::packet::Status::mode`).
pub mod daemon;

/// IPC server, client, and packets.
pub mod ipc;

/// Built-in tools, the tool catalog, and the dispatcher.
pub mod tools;

/// `.peko` snapshot export and import.
pub mod registry;

/// PekoHub tunnel, direct links, and cross-computer channels.
pub mod tunnel;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
