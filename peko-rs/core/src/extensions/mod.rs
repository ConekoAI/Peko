//! Workspace tooling adapters: roles, skills, and MCP servers read from a
//! principal's workspace. Executable dispatch lives in `crate::tools`;
//! turn hooks live in `crate::principal::turn_hooks`.

/// Shared host utilities (services, transport, protocols).
/// Zero dependencies on extension type implementations; this module must not
/// depend on its sibling extension type submodules.
pub mod framework;

/// MCP extension — Model Context Protocol server integration.
pub mod mcp;

/// Skill extension adapter — SKILL.md-based capabilities with YAML frontmatter.
pub mod skill;

/// Role extension adapter — ROLE.md-based prompt extensions with YAML frontmatter.
pub mod role;
