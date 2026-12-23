//! Session Metadata Value Object
//!
//! B8c.1: `SessionMetadata` is now a type alias for [`SessionEntry`]
//! (`crate::index::SessionEntry`). The two structs carried identical
//! 21 fields and a hand-rolled `from_entry`/`to_entry` pair was used to
//! bridge them at API boundaries. With the alias, `SessionMetadata` is
//! the same type as `SessionEntry` — `to_metadata` / `to_entry` and the
//! duplicate `new` / `set_*` methods all collapse onto the canonical definitions in
//! `crate::index`.

use crate::index::SessionEntry;

/// Backward-compatible alias for [`SessionEntry`].
///
/// `SessionMetadata` predates `SessionEntry`'s full role as the
/// single per-session value object. Existing call sites
/// (`SessionMetadata::new(...)`, `metadata.set_title(...)`,
/// `metadata.to_entry()`, etc.) continue to compile and behave
/// identically because they all resolve to the same underlying
/// `SessionEntry` impl block.
///
/// New code should prefer the canonical name `SessionEntry`.
pub type SessionMetadata = SessionEntry;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::SessionId;

    // B8c.1: alias exists; constructors and accessors resolve to
    // `SessionEntry`. These tests guard the alias shape rather than
    // exercising the underlying behavior (which is covered by
    // `crate::index` tests).

    #[test]
    fn test_metadata_alias_is_session_entry() {
        let meta = SessionMetadata::new("sess_123", "test_agent", "sess_123.jsonl");
        let entry = SessionEntry::new("sess_123", "test_agent", "sess_123.jsonl");
        assert_eq!(meta.session_id, entry.session_id);
        assert_eq!(meta.agent_name, entry.agent_name);
    }

    #[test]
    fn test_metadata_mutation_through_alias() {
        let mut meta = SessionMetadata::new("sess_123", "test_agent", "sess_123.jsonl");
        meta.set_title(Some("Test Title"));
        meta.set_model_context_limit(200_000);

        assert_eq!(meta.title.as_deref(), Some("Test Title"));
        assert_eq!(meta.model_context_limit, Some(200_000));
    }

    #[test]
    fn test_slug_via_alias() {
        let mut meta = SessionMetadata::new("sess_456", "test_agent", "sess_456.jsonl");
        assert_eq!(meta.slug, None);
        meta.set_slug(Some("memory"));
        assert_eq!(meta.slug.as_deref(), Some("memory"));
        meta.set_slug(None::<String>);
        assert_eq!(meta.slug, None);
    }

    #[test]
    fn test_with_parent_via_alias() {
        // `with_parent` is provided by `SessionEntry`; the alias
        // surfaces it on `SessionMetadata` calls without an extra
        // method.
        let parent = SessionId::from("parent");
        let child = SessionMetadata::with_parent(
            SessionId::from("child"),
            "test_agent",
            "child.jsonl",
            parent,
        );
        assert_eq!(child.parent_session_id, Some(parent));
        assert_eq!(child.trigger, "branch");
    }
}
