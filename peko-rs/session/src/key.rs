//! Session key parsing + derivation for multi-user, multi-channel isolation.
//!
//! What lives here:
//! - [`parse_session_key`] — split an `agent:{agent}:{context}:{identifier}`
//!   attribution-envelope key into its parts (the `ExecuteTool` handler
//!   resolves the owning principal from the `agent` segment).
//! - [`sanitize_key_component`] / [`safe_filename_component`] — component
//!   sanitizers for key segments and on-disk filenames.
//! - [`derive_base_session_key`] / [`derive_overlay_key`] /
//!   [`base_key_from_overlay`] — the peer/overlay session-key family
//!   (`agent:{agent}:peer:{type}:{id}`), used by peer-child provisioning.
//!
//! The legacy OpenClaw derivation machinery (`derive_session_key`,
//! `SessionScope`, `SessionKeyContext`, `ChatType`, `scope_from_key`)
//! was removed in the ADR-061 follow-up: it had no production callers
//! left — keys are minted by `derive_base_session_key` (peer routing)
//! and `AgenticLoop` session ids (UUIDs), not by scope templates.

/// Parse a session key into its components
///
/// # Examples
/// ```
/// use peko_session::key::parse_session_key;
///
/// let parts = parse_session_key("agent:myagent:cli:123456");
/// assert_eq!(parts.agent, "myagent");
/// assert_eq!(parts.context, "cli");
/// assert_eq!(parts.identifier, "123456");
/// ```
#[must_use]
pub fn parse_session_key(key: &str) -> SessionKeyParts<'_> {
    let parts: Vec<&str> = key.split(':').collect();

    if parts.len() < 2 {
        return SessionKeyParts {
            agent: "",
            context: "",
            identifier: String::new(),
            raw: key,
        };
    }

    // Skip "agent:" prefix if present
    let start_idx = usize::from(parts[0] == "agent");

    let agent = parts.get(start_idx).copied().unwrap_or("");
    let context = parts.get(start_idx + 1).copied().unwrap_or("");
    let identifier = parts
        .get(start_idx + 2..)
        .map(|p| p.join(":"))
        .unwrap_or_default();

    SessionKeyParts {
        agent,
        context,
        identifier,
        raw: key,
    }
}

/// Components of a parsed session key
#[derive(Debug, Clone)]
pub struct SessionKeyParts<'a> {
    pub agent: &'a str,
    pub context: &'a str,
    pub identifier: String,
    pub raw: &'a str,
}

/// Sanitize a component for use in a session key
/// Replaces colons with underscores, limits length
#[must_use]
pub fn sanitize_key_component(s: &str) -> String {
    s.chars()
        .map(|c| if c == ':' { '_' } else { c })
        .take(64) // Limit component length
        .collect()
}

/// Sanitize a session identifier for use as an on-disk filename
/// component. Rewrites only characters Windows rejects (POSIX is
/// preserved bit-for-bit so existing on-disk files remain reachable on
/// Linux/macOS). The semantic session id stored in memory and
/// serialized into JSONL is unchanged — only the on-disk filename is
/// transformed.
#[must_use]
pub fn safe_filename_component(s: &str) -> String {
    if !cfg!(windows) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (ch as u32) < 0x20
        {
            out.push('-');
        } else {
            out.push(ch);
        }
    }
    out
}

// Sprint 9 Commit 2: `discord_session_key` retired. The chat-gateway
// adapter framework (the only production caller) was deleted in Commit 3;
// the platform-specific key shape no longer has a producer. Callers that
// need a peer-routed session key should build it via
// `derive_base_session_key` + `sanitize_key_component`.
// pub fn discord_session_key(
//     agent: &str,
//     user_id: Option<&str>,
//     guild_id: Option<&str>,
//     channel_id: Option<&str>,
//     thread_id: Option<&str>,
// ) -> String { ... }

/// Derive a base session key from agent and peer
/// Format: agent:{agent}:peer:{type}:{id}
///
/// The key format is **byte-stable** for `ActorRef::User`,
/// `ActorRef::Principal`, and `ActorRef::Visitor` (ADR-058 D5) — these
/// are the session peers (`ActorRef::is_session_peer`).
///
/// `ActorRef::Public` marks a session with no single peer: the
/// channel-bound DM and group sessions (`ensure_channel_child`), which
/// are found by channel binding, not by peer key. They get their own
/// `peer:public:channel` key, so they never share a key with a real
/// user.
#[must_use]
pub fn derive_base_session_key(agent: &str, peer: &peko_subject::ActorRef) -> String {
    use peko_subject::ActorRef;
    match peer {
        ActorRef::User(id) => {
            format!(
                "agent:{}:peer:user:{}",
                agent,
                sanitize_key_component(&id.to_string())
            )
        }
        ActorRef::Principal(id) => {
            format!(
                "agent:{}:peer:agent:{}",
                agent,
                sanitize_key_component(&id.to_string())
            )
        }
        ActorRef::Visitor(id) => {
            format!(
                "agent:{}:peer:visitor:{}",
                agent,
                sanitize_key_component(&id.to_string())
            )
        }
        ActorRef::Public => format!("agent:{agent}:peer:public:channel"),
    }
}

/// Derive an overlay key from base key and overlay info
/// Format: {`base_key}:overlay:{type}:{overlay_id`}
#[must_use]
pub fn derive_overlay_key(base_key: &str, overlay_type: &str, overlay_id: &str) -> String {
    format!("{base_key}:overlay:{overlay_type}:{overlay_id}")
}

/// Get the base key from an overlay key
#[must_use]
pub fn base_key_from_overlay(overlay_key: &str) -> Option<String> {
    // Format: agent:{agent}:peer:{type}:{id}:overlay:{type}:{overlay_id}
    overlay_key
        .find(":overlay:")
        .map(|pos| overlay_key[..pos].to_string())
}

#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn test_parse_session_key() {
        // Sprint 9 Commit 2: parse test uses "cli" instead of "discord".
        let parts = parse_session_key("agent:testagent:cli:123456");
        assert_eq!(parts.agent, "testagent");
        assert_eq!(parts.context, "cli");
        assert_eq!(parts.identifier, "123456");
    }

    #[test]
    fn test_parse_complex_key() {
        // Sprint 9 Commit 2: parse test uses "cli" instead of "discord".
        let parts = parse_session_key("agent:testagent:cli:guild:111:channel:222:thread:333");
        assert_eq!(parts.agent, "testagent");
        assert_eq!(parts.context, "cli");
        assert_eq!(parts.identifier, "guild:111:channel:222:thread:333");
    }

    #[test]
    fn test_sanitize_component() {
        assert_eq!(sanitize_key_component("hello:world"), "hello_world");
        assert_eq!(sanitize_key_component("a:b:c"), "a_b_c");
    }

    #[test]
    fn test_derive_base_session_key() {
        use peko_subject::ActorRef;

        let user_peer = ActorRef::User("alice".into());
        let key = derive_base_session_key("test_agent", &user_peer);
        assert_eq!(key, "agent:test_agent:peer:user:alice");

        let agent_peer = ActorRef::Principal("helper".into());
        let key = derive_base_session_key("test_agent", &agent_peer);
        assert_eq!(key, "agent:test_agent:peer:agent:helper");
    }

    #[test]
    fn channel_sessions_key_apart_from_every_user() {
        use peko_subject::ActorRef;

        let key = derive_base_session_key("root", &ActorRef::Public);
        assert_eq!(key, "agent:root:peer:public:channel");
        assert_ne!(
            key,
            derive_base_session_key("root", &ActorRef::User("default".into()))
        );
    }

    #[test]
    fn test_derive_overlay_key() {
        // Sprint 9 Commit 2: overlay_id uses "cli" channel prefix.
        let base = "agent:test:peer:user:alice";
        let key = derive_overlay_key(base, "channel", "cli:guild123");
        assert_eq!(
            key,
            "agent:test:peer:user:alice:overlay:channel:cli:guild123"
        );
    }

    #[test]
    fn test_base_key_from_overlay() {
        // Sprint 9 Commit 2: overlay_id uses "cli" channel prefix.
        let overlay = "agent:test:peer:user:alice:overlay:channel:cli:guild123";
        let base = base_key_from_overlay(overlay).unwrap();
        assert_eq!(base, "agent:test:peer:user:alice");

        // Non-overlay key returns None
        assert_eq!(base_key_from_overlay("agent:test:peer:user:alice"), None);
    }
}
