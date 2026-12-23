//! Shared host utilities used by workspace tooling adapters.
//!
//! Service handles, async transport, schema utilities, and host ports.
//! Tool dispatch lives in `crate::tools`.

/// Shared host service handles.
pub mod core;
/// Host path resolver port.
/// Schema filtering utilities.
pub mod protocols;
/// Shared map utilities.
pub mod registry;
/// Async task routing and transport adapters.
pub mod transport;
