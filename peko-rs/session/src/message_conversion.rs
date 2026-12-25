//! Message conversion utilities
//!
//! Provides pure functions for converting between session storage formats
//! and LLM message formats. This module is stateless and has no side effects.
//!
//! ## Responsibility
//!
//! - Convert `SessionEvent` → `LlmMessage`
//!
//! ## Design Principles
//!
//! - **Pure functions**: No mutable state, deterministic output
//! - **SRP**: Only conversion logic, no persistence or I/O
//! - **DRY**: Single source of truth for all message format conversions

use crate::compaction::summary_format::{format_summary_with_file_ops, CompactionDetails};
use crate::events::SessionEvent;
use peko_message::ContentBlock;
use peko_message::{LlmMessage, MessageRole};

/// Convert a `SessionEvent` to an `LlmMessage`
///
/// This function handles the conversion from internal event format to
/// provider-agnostic `LlmMessage` format.
///
/// Uses the unified `as_message()` method to support both the new `MessageV2`
/// format and all legacy formats seamlessly.
pub fn event_to_llm_message(event: &SessionEvent) -> Option<LlmMessage> {
    // Use unified conversion for all message types (handles MessageV2 and legacy)
    if let Some(msg) = event.as_message() {
        return Some(msg.to_llm_message());
    }

    // Non-message events return None
    None
}

/// Metadata key stamped on the compaction-boundary summary `LlmMessage`
/// produced by [`compaction_summary_message`].
///
/// The engine's resume seeding treats a leading System-role message as
/// the system-prompt slot and lets the `PromptRenderer` overwrite
/// `messages[0]` on every iteration. Without this marker, a boundary
/// summary landing at index 0 would be mistaken for that slot and
/// silently destroyed on the first iteration after resume.
pub const COMPACTION_BOUNDARY_METADATA_KEY: &str = "peko.compaction_boundary";

/// Whether `msg` is a compaction-boundary summary message emitted by the
/// resume path (see [`COMPACTION_BOUNDARY_METADATA_KEY`]).
#[must_use]
pub fn is_compaction_boundary_message(msg: &LlmMessage) -> bool {
    msg.metadata
        .get(COMPACTION_BOUNDARY_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Find the newest compaction boundary in a stitched event list.
///
/// Returns the index of the last `SessionEvent::System` with
/// `event == "compaction"`. `SessionStorage::load_events` stitches
/// rotated pages oldest→newest, so a reverse scan finds the newest
/// boundary regardless of paging.
#[must_use]
pub fn latest_compaction_boundary(events: &[SessionEvent]) -> Option<usize> {
    events
        .iter()
        .rposition(|e| matches!(e, SessionEvent::System(sys) if sys.event == "compaction"))
}

/// The last event the summary at `boundary_idx` covers, when it says so
/// (`details.summarized_through`).
fn summarized_through(events: &[SessionEvent], boundary_idx: usize) -> Option<&str> {
    let SessionEvent::System(sys) = &events[boundary_idx] else {
        return None;
    };
    sys.detail
        .get("details")?
        .get("summarized_through")?
        .as_str()
}

/// Where the messages a run loads beside the summary at `boundary_idx`
/// begin: right after what the summary covers, which is before the
/// boundary, since the compactor keeps the recent messages as they were.
/// A boundary that does not say how far it goes covers all before it.
///
/// An id that is no longer in the file was pruned with the pages before
/// it, and everything left comes after it.
#[must_use]
pub fn first_kept_event(events: &[SessionEvent], boundary_idx: usize) -> usize {
    match summarized_through(events, boundary_idx) {
        Some(id) => events[..boundary_idx]
            .iter()
            .rposition(|e| e.envelope().id == id)
            .map_or(0, |i| i + 1),
        None => boundary_idx + 1,
    }
}

/// The messages kept beside the summary at `boundary_idx`, then those
/// recorded after it.
#[must_use]
pub fn messages_beside_summary(events: &[SessionEvent], boundary_idx: usize) -> Vec<LlmMessage> {
    events
        .iter()
        .enumerate()
        .skip(first_kept_event(events, boundary_idx))
        .filter_map(|(i, event)| {
            let mut message = event_to_llm_message(event)?;
            // What a reply before the summary used says how long the
            // conversation was then. Read as its size now, it would have
            // the next turn summarize it again.
            if i < boundary_idx {
                message.usage = None;
            }
            Some(message)
        })
        .collect()
}

/// For each message a run sends, the id of the last of `events` it holds,
/// or `None` when it is not among them. A summary stands for what it
/// covers.
///
/// Messages and events do not pair up one to one: loading merges messages
/// of one role and drops results without a call, and some of what a run
/// sends is never saved. So both are walked from the newest back, and a
/// message that is not found leaves the place unchanged. The first message
/// always gets an id, so that "everything before this is summarized" can
/// be told even when nothing was found.
#[must_use]
pub fn locate_messages(events: &[SessionEvent], messages: &[LlmMessage]) -> Vec<Option<String>> {
    let (start, covered) = match latest_compaction_boundary(events) {
        Some(boundary) => (
            first_kept_event(events, boundary),
            summarized_through(events, boundary)
                .unwrap_or(&events[boundary].envelope().id)
                .to_string(),
        ),
        None => (0, String::new()),
    };
    let stored: Vec<Option<LlmMessage>> =
        events[start..].iter().map(event_to_llm_message).collect();

    let mut ids = vec![None; messages.len()];
    // Events from here on belong to newer messages.
    let mut end = stored.len();
    for (id, message) in ids.iter_mut().zip(messages).rev() {
        if crate::compaction::turn_boundaries::classify_message(message)
            == crate::compaction::turn_boundaries::MessageKind::Summary
        {
            *id = Some(covered.clone());
            break;
        }
        let mut last_hit = None;
        for block in message.content.iter().rev() {
            // One event may hold several blocks of the message.
            let below = last_hit.map_or(end, |hit| hit + 1);
            let Some(hit) = stored[..below].iter().rposition(|event| {
                event.as_ref().is_some_and(|event| {
                    event.role == message.role
                        && event.content.iter().any(|other| same_block(other, block))
                })
            }) else {
                continue;
            };
            id.get_or_insert_with(|| events[start + hit].envelope().id.clone());
            last_hit = Some(hit);
        }
        end = last_hit.unwrap_or(end);
    }
    if let Some(first) = ids.first_mut() {
        first.get_or_insert(covered);
    }
    ids
}

/// Whether a stored block and a sent one are the same. A result is known
/// by its call: what is sent may have a picture added.
fn same_block(stored: &ContentBlock, sent: &ContentBlock) -> bool {
    match (stored, sent) {
        (ContentBlock::Text { text: a }, ContentBlock::Text { text: b }) => a == b,
        (ContentBlock::ToolCall { id: a, .. }, ContentBlock::ToolCall { id: b, .. })
        | (
            ContentBlock::ToolResult {
                tool_call_id: a, ..
            },
            ContentBlock::ToolResult {
                tool_call_id: b, ..
            },
        ) => a == b,
        _ => false,
    }
}

/// Shared prefix of the compaction summary message text
/// (`"[Conversation Summary - {N} messages]:\n…"`). Both construction
/// sites use it — the live path (`compaction::compaction_top`) and the
/// resume path ([`compaction_summary_message`]) — and the engine's
/// compaction driver uses it to locate the installed summary message
/// when appending the ADR-051 archived-pages footer.
pub const COMPACTION_SUMMARY_PREFIX: &str = "[Conversation Summary";

/// Render the summary message for a compaction boundary event.
///
/// Reconstructs the same text the live compaction path produces
/// (`Compactor::compact`): the `"[Conversation Summary - {N} messages]:\n"`
/// prefix + summary, with `<read-files>` / `<modified-files>` blocks
/// and the fix-#6 `<user-messages>` block appended via
/// [`format_summary_with_file_ops`] when the persisted `details` blob
/// deserializes. Missing or malformed fields degrade gracefully (zero
/// defaults / summary-only body); pre-fix-#6 events (no
/// `details.user_messages`) render exactly as before.
///
/// ADR-051 D4: an `<archived-pages>` catalog footer is appended via
/// [`crate::pages::render_page_catalog`], enumerated over
/// `events[..=boundary_idx]` so the catalog for boundary k lists
/// exactly pages 1..=k (the page this boundary closes included). The
/// footer is derived, never stored; the live path appends the
/// identical text.
///
/// Returns `None` if `events[boundary_idx]` is not a compaction
/// boundary.
#[must_use]
pub fn compaction_summary_message(
    events: &[SessionEvent],
    boundary_idx: usize,
) -> Option<LlmMessage> {
    let event = events.get(boundary_idx)?;
    let SessionEvent::System(sys) = event else {
        return None;
    };
    if sys.event != "compaction" {
        return None;
    }

    let detail = &sys.detail;
    let summary = detail.get("summary").and_then(|v| v.as_str()).unwrap_or("");
    let messages_compacted = detail
        .get("messages_compacted")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let details = detail
        .get("details")
        .and_then(|v| serde_json::from_value::<CompactionDetails>(v.clone()).ok());

    // `format_summary_with_file_ops` trims the summary and appends the
    // file-ops blocks; without details the trimmed summary is the body.
    let mut body = match details {
        Some(d) => format_summary_with_file_ops(summary, &d),
        None => summary.trim().to_string(),
    };

    // ADR-051 D4: archived-pages catalog footer (derived, never
    // stored). Pages are enumerated over the events up to and
    // including this boundary, so a mid-history boundary never lists
    // pages closed by LATER compactions.
    let pages = crate::pages::list_pages(&events[..=boundary_idx]);
    if let Some(footer) = crate::pages::render_page_catalog(&pages) {
        body.push_str("\n\n");
        body.push_str(&footer);
    }

    let text = format!("{COMPACTION_SUMMARY_PREFIX} - {messages_compacted} messages]:\n{body}");

    let mut metadata = std::collections::HashMap::new();
    metadata.insert(
        COMPACTION_BOUNDARY_METADATA_KEY.to_string(),
        serde_json::Value::Bool(true),
    );
    Some(LlmMessage {
        role: MessageRole::System,
        content: vec![ContentBlock::Text { text }],
        timestamp: sys.envelope.ts,
        metadata,
        tool_call_id: None,
        usage: None,
    })
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
mod tests {
    use crate::events::{EventEnvelope, MessageSource, SessionCreatedEvent};
    use crate::*;
    use chrono::Utc;

    #[test]
    fn test_event_to_llm_message_assistant() {
        let event =
            SessionEvent::MessageV2(SessionMessage::assistant_text("Hello!", "openai", "gpt-4"));

        let msg = event_to_llm_message(&event).unwrap();
        assert_eq!(msg.role, MessageRole::Assistant);
        assert_eq!(msg.content.len(), 1);
    }

    #[test]
    fn test_event_to_llm_message_user() {
        let event = SessionEvent::MessageV2(SessionMessage::user("Hi there", MessageSource::User));

        let msg = event_to_llm_message(&event).unwrap();
        assert_eq!(msg.role, MessageRole::User);
        assert_eq!(msg.content.len(), 1);
    }

    #[test]
    fn test_event_to_llm_message_system() {
        let event = SessionEvent::MessageV2(SessionMessage::system("System prompt"));

        let msg = event_to_llm_message(&event).unwrap();
        assert_eq!(msg.role, MessageRole::System);
    }

    #[test]
    fn test_event_to_llm_message_unhandled() {
        let event = SessionEvent::SessionCreated(SessionCreatedEvent {
            instance_id: "instance-1".to_string(),
            image_digest: "sha256:abc".to_string(),
            parent_session_id: None,
            trigger: crate::events::SessionTrigger::User,
            envelope: EventEnvelope {
                id: "test-4".to_string(),
                ts: Utc::now(),
            },
        });

        // SessionCreated events should be ignored
        assert!(event_to_llm_message(&event).is_none());
    }

    // ==================================================================
    // Compaction-boundary resume helpers
    // ==================================================================

    use crate::events::SystemEvent;

    fn compaction_event(detail: serde_json::Value) -> SessionEvent {
        SessionEvent::System(SystemEvent {
            envelope: EventEnvelope {
                id: "compact_test".to_string(),
                ts: Utc::now(),
            },
            event: "compaction".to_string(),
            detail,
        })
    }

    #[test]
    fn test_latest_compaction_boundary_finds_newest() {
        let events = vec![
            SessionEvent::MessageV2(SessionMessage::user("a", MessageSource::User)),
            compaction_event(serde_json::json!({"summary": "first", "messages_compacted": 1})),
            SessionEvent::MessageV2(SessionMessage::user("b", MessageSource::User)),
            compaction_event(serde_json::json!({"summary": "second", "messages_compacted": 2})),
            SessionEvent::MessageV2(SessionMessage::user("c", MessageSource::User)),
        ];

        let idx = latest_compaction_boundary(&events).unwrap();
        assert_eq!(idx, 3, "newest compaction boundary wins");
    }

    #[test]
    fn test_latest_compaction_boundary_none_without_compaction() {
        let events = vec![
            SessionEvent::MessageV2(SessionMessage::user("a", MessageSource::User)),
            SessionEvent::System(SystemEvent {
                envelope: EventEnvelope {
                    id: "evt".to_string(),
                    ts: Utc::now(),
                },
                event: "model_change".to_string(),
                detail: serde_json::json!({}),
            }),
        ];
        assert!(latest_compaction_boundary(&events).is_none());
    }

    #[test]
    fn test_compaction_summary_message_renders_file_ops() {
        let events = vec![compaction_event(serde_json::json!({
            "summary": "Did the thing",
            "messages_compacted": 7,
            "details": {
                "read_files": ["a.rs"],
                "modified_files": ["b.rs"],
            },
        }))];

        let msg = compaction_summary_message(&events, 0).unwrap();
        assert_eq!(msg.role, MessageRole::System);
        assert!(is_compaction_boundary_message(&msg));
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(text.starts_with("[Conversation Summary - 7 messages]:\n"));
        assert!(text.contains("Did the thing"));
        assert!(text.contains("<read-files>\na.rs\n</read-files>"));
        assert!(text.contains("<modified-files>\nb.rs\n</modified-files>"));
    }

    #[test]
    fn test_compaction_summary_message_degrades_on_missing_fields() {
        let events = vec![compaction_event(serde_json::json!({}))];

        let msg = compaction_summary_message(&events, 0).unwrap();
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(
            text.starts_with("[Conversation Summary - 0 messages]:\n"),
            "missing fields fall back to defaults, got: {text}"
        );
    }

    /// Compaction audit fix #6: a persisted `details.user_messages`
    /// array re-renders as the same `<user-messages>` block the live
    /// compaction path produces (both go through
    /// `format_summary_with_file_ops`).
    #[test]
    fn test_compaction_summary_message_renders_user_messages() {
        let events = vec![compaction_event(serde_json::json!({
            "summary": "Did the thing",
            "messages_compacted": 7,
            "details": {
                "read_files": [],
                "modified_files": [],
                "user_messages": ["first ask", "second correction"],
            },
        }))];

        let msg = compaction_summary_message(&events, 0).unwrap();
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(text.contains("<user-messages>"));
        assert!(text.contains("<message>\nfirst ask\n</message>"));
        assert!(text.contains("<message>\nsecond correction\n</message>"));
    }

    /// Fix #6 backward compat: pre-fix-#6 compaction events (no
    /// `user_messages` field in `details`) render without the block —
    /// byte-identical to the pre-fix-#6 reconstruction. The ADR-051
    /// `<archived-pages>` footer is appended to ALL reconstructions
    /// (pre- and post-ADR-051 sessions alike); it is pinned here via
    /// the shared `render_page_catalog` helper so this test also locks
    /// the live/resume identity property.
    #[test]
    fn test_compaction_summary_message_legacy_event_has_no_user_block() {
        let events = vec![compaction_event(serde_json::json!({
            "summary": "Did the thing",
            "messages_compacted": 7,
            "details": {
                "read_files": ["a.rs"],
                "modified_files": [],
            },
        }))];

        let msg = compaction_summary_message(&events, 0).unwrap();
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        let footer = crate::pages::render_page_catalog(&crate::pages::list_pages(&events)).unwrap();
        assert_eq!(
            text,
            format!(
                "[Conversation Summary - 7 messages]:\nDid the thing\n\n<read-files>\na.rs\n</read-files>\n\n{footer}"
            )
        );
        assert!(!text.contains("<user-messages>"));
    }

    /// ADR-051 D4: the reconstructed summary lists the archived pages
    /// — including the page this boundary just closed — and excludes
    /// anything after it.
    #[test]
    fn test_compaction_summary_message_appends_archived_pages_footer() {
        let events = vec![
            SessionEvent::MessageV2(SessionMessage::user("first ask", MessageSource::User)),
            compaction_event(serde_json::json!({
                "summary": "first summary",
                "messages_compacted": 1,
                "compaction_number": 1,
            })),
            SessionEvent::MessageV2(SessionMessage::user("second ask", MessageSource::User)),
            compaction_event(serde_json::json!({
                "summary": "second summary",
                "messages_compacted": 2,
                "compaction_number": 2,
            })),
            SessionEvent::MessageV2(SessionMessage::user("live ask", MessageSource::User)),
        ];

        // The newest boundary's summary lists pages 1 and 2.
        let msg = compaction_summary_message(&events, 3).unwrap();
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(text.starts_with("[Conversation Summary - 2 messages]:\nsecond summary"));
        assert!(text.contains("<archived-pages>"), "{text}");
        assert!(
            text.contains("This session has 2 archived page(s)"),
            "{text}"
        );
        assert!(text.contains("- page 1 (compaction #1, ~"), "{text}");
        assert!(text.contains(": \"first ask\""), "{text}");
        assert!(text.contains("- page 2 (compaction #2, ~"), "{text}");
        assert!(text.contains(": \"second ask\""), "{text}");
        assert!(!text.contains("live ask"), "live page is not archived");

        // An older boundary reconstructs with ONLY the pages it had
        // closed at the time — later compactions are invisible to it.
        let msg = compaction_summary_message(&events, 1).unwrap();
        let text = match &msg.content[0] {
            ContentBlock::Text { text } => text.as_str(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(
            text.contains("This session has 1 archived page(s)"),
            "{text}"
        );
        assert!(!text.contains("page 2"), "{text}");
    }

    #[test]
    fn test_compaction_summary_message_ignores_non_compaction_events() {
        let msg_event = SessionEvent::MessageV2(SessionMessage::user("hi", MessageSource::User));
        assert!(compaction_summary_message(&[msg_event], 0).is_none());

        let other_system = SessionEvent::System(SystemEvent {
            envelope: EventEnvelope {
                id: "evt".to_string(),
                ts: Utc::now(),
            },
            event: "cwd".to_string(),
            detail: serde_json::json!({"path": "/tmp"}),
        });
        assert!(compaction_summary_message(&[other_system], 0).is_none());

        // Out-of-range boundary index is a clean `None`.
        assert!(compaction_summary_message(&[], 0).is_none());
    }
}
