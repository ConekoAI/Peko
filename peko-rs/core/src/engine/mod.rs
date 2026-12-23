//! The core side of the agentic engine. The loop itself is
//! `peko_engine::AgenticLoop`; use `peko_engine::*` directly.
//!
//! - [`tool_runtime`] — registers and executes the built-in tools
//!   without an `Agent`.
//! - `agentic_loop_compat` — the loop's tests, which need core's
//!   fixtures.

#[cfg(test)]
mod agentic_loop_compat;
pub mod tool_runtime;
