//! Front-eviction for `ContextWindowExceeded` recovery.
//!
//! When the provider rejects a request because the conversation
//! exceeds its context window, peko's loop drops the oldest message
//! and retries. This module holds the helper that performs the drop
//! *while preserving tool-call / tool-result pair boundaries* — the
//! same invariant `select_messages_respecting_boundaries` enforces
//! on the compaction side.
//!
//! Mirrors codex's `remove_first_item` +
//! `normalize::remove_corresponding_for` pattern at
//! `codex-rs/core/src/context_manager/history.rs:186-197` and
//! `codex-rs/core/src/context_manager/normalize.rs:222-291`. Peko's
//! field names differ from codex's: `ContentBlock::ToolCall { id, .. }`
//! and `ContentBlock::ToolResult { tool_call_id, .. }`.
//!
//! Phase 9b.N.5b.6 lifted this helper from
//! `src/session/compaction/eviction.rs` into
//! `peko-engine::compaction::eviction`. Phase 7 promotes it one step
//! further into `peko-session::compaction::eviction` so the helper
//! lives next to its persistence-domain owner. The engine
//! re-exports it as `peko_engine::drop_oldest_respecting_pairs` so
//! the agentic loop's import path keeps compiling.

use peko_message::{ContentBlock, LlmMessage, MessageRole};

/// Drop the oldest message and any paired counterpart.
///
/// Returns the number of messages removed.
///
/// Pairing rules:
/// - If the dropped message is a `Tool` result, the
///   immediately-following (older) messages are searched for an
///   `Assistant` containing a `ToolCall` with the same `id` /
///   `tool_call_id`. If found, that assistant message is removed
///   too. *(In practice the call always sits directly above the
///   result, but codex's `remove_corresponding_for` scans the whole
///   list — we mirror that.)*
/// - If the dropped message is an `Assistant` with a `ToolCall`, the
///   remaining (newer) messages are searched for a `Tool` result
///   with the same `id`, and it is removed too.
///
/// System messages stay: the peko's own instructions, and the summary that
/// stands for what was said before. Returns 0, and removes nothing, when no
/// other message would be left (the eviction caller should not loop again).
pub fn drop_oldest_respecting_pairs(messages: &mut Vec<LlmMessage>) -> usize {
    let said = |m: &LlmMessage| m.role != MessageRole::System;
    let Some(at) = messages.iter().position(said) else {
        return 0;
    };
    let oldest = &messages[at];

    // Case 1: oldest is a tool result — its call goes too.
    // Case 2: oldest is an assistant with a tool call — so does the result.
    let call = first_tool_result_call_id(oldest)
        .and_then(|id| messages.iter().position(has_tool_call_with_id(&id)));
    let result = first_tool_call_id(oldest)
        .and_then(|id| messages.iter().position(has_tool_result_with_id(&id)));

    let mut going = vec![at];
    going.extend(call);
    going.extend(result);
    going.sort_unstable();
    going.dedup();
    if messages.iter().filter(|m| said(m)).count() <= going.len() {
        return 0;
    }
    for &i in going.iter().rev() {
        messages.remove(i);
    }
    going.len()
}

/// Returns the `tool_call_id` of the first
/// `ContentBlock::ToolResult` in `msg`, if any.
fn first_tool_result_call_id(msg: &LlmMessage) -> Option<String> {
    msg.content.iter().find_map(|b| match b {
        ContentBlock::ToolResult { tool_call_id, .. } => Some(tool_call_id.clone()),
        _ => None,
    })
}

/// Returns the `id` of the first `ContentBlock::ToolCall` in `msg`,
/// if any.
fn first_tool_call_id(msg: &LlmMessage) -> Option<String> {
    msg.content.iter().find_map(|b| match b {
        ContentBlock::ToolCall { id, .. } => Some(id.clone()),
        _ => None,
    })
}

/// Closure-style predicate: returns true iff `msg` contains a
/// `ToolCall` whose `id` matches `call_id`.
fn has_tool_call_with_id(call_id: &str) -> impl FnMut(&LlmMessage) -> bool + '_ {
    move |msg: &LlmMessage| {
        if msg.role != MessageRole::Assistant {
            return false;
        }
        msg.content.iter().any(|b| match b {
            ContentBlock::ToolCall { id, .. } => id == call_id,
            _ => false,
        })
    }
}

/// Closure-style predicate: returns true iff `msg` is a `Tool`
/// message containing a `ToolResult` whose `tool_call_id` matches
/// `call_id`.
fn has_tool_result_with_id(call_id: &str) -> impl FnMut(&LlmMessage) -> bool + '_ {
    move |msg: &LlmMessage| {
        if msg.role != MessageRole::Tool {
            return false;
        }
        msg.content.iter().any(|b| match b {
            ContentBlock::ToolResult { tool_call_id, .. } => tool_call_id == call_id,
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_msg(text: &str) -> LlmMessage {
        LlmMessage::user(text)
    }

    fn assistant_with_tool_call(id: &str, name: &str) -> LlmMessage {
        let mut msg = LlmMessage::assistant("");
        msg.content.push(ContentBlock::ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments: serde_json::json!({}),
        });
        msg
    }

    #[test]
    fn test_drop_oldest_respecting_pairs_returns_zero_on_empty() {
        let mut msgs: Vec<LlmMessage> = vec![];
        assert_eq!(drop_oldest_respecting_pairs(&mut msgs), 0);
        assert!(msgs.is_empty());
    }

    /// Without its prompt a peko answers as nobody in particular.
    #[test]
    fn the_prompt_the_summary_and_the_last_message_stay() {
        let mut msgs = vec![
            LlmMessage::system("You are Ada."),
            LlmMessage::system("[Conversation Summary] They met."),
            user_msg("first"),
            assistant_with_tool_call("tc1", "Read"),
            LlmMessage::tool_result("tc1", "Read", "file contents", false),
            user_msg("last"),
        ];
        assert_eq!(drop_oldest_respecting_pairs(&mut msgs), 1);
        assert_eq!(drop_oldest_respecting_pairs(&mut msgs), 2);
        assert_eq!(drop_oldest_respecting_pairs(&mut msgs), 0);
        let roles: Vec<_> = msgs.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            [MessageRole::System, MessageRole::System, MessageRole::User]
        );

        // A turn's own call and result are not taken apart either.
        let mut msgs = vec![
            LlmMessage::system("You are Ada."),
            assistant_with_tool_call("tc1", "Read"),
            LlmMessage::tool_result("tc1", "Read", "file contents", false),
        ];
        assert_eq!(drop_oldest_respecting_pairs(&mut msgs), 0);
        assert_eq!(msgs.len(), 3);
    }

    #[test]
    fn test_drop_oldest_drops_only_user_when_no_pair() {
        let mut msgs = vec![user_msg("hello"), user_msg("world")];
        let removed = drop_oldest_respecting_pairs(&mut msgs);
        assert_eq!(removed, 1);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, MessageRole::User);
    }

    #[test]
    fn test_drop_oldest_drops_only_assistant_call_when_no_result() {
        let mut msgs = vec![assistant_with_tool_call("tc1", "Read"), user_msg("next")];
        let removed = drop_oldest_respecting_pairs(&mut msgs);
        assert_eq!(removed, 1);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, MessageRole::User);
    }

    #[test]
    fn test_drop_oldest_drops_call_and_result_together() {
        let mut msgs = vec![
            assistant_with_tool_call("tc1", "Read"),
            user_msg("between"),
            LlmMessage::tool_result("tc1", "Read", "file contents", false),
        ];
        let removed = drop_oldest_respecting_pairs(&mut msgs);
        assert_eq!(removed, 2, "should drop both call and result");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, MessageRole::User);
    }

    #[test]
    fn test_drop_oldest_drops_result_and_call_when_result_is_oldest() {
        let mut msgs = vec![
            LlmMessage::tool_result("tc1", "Read", "file contents", false),
            assistant_with_tool_call("tc1", "Read"),
            user_msg("next"),
        ];
        let removed = drop_oldest_respecting_pairs(&mut msgs);
        assert_eq!(removed, 2, "should drop both result and matching call");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, MessageRole::User);
    }

    #[test]
    fn test_drop_oldest_does_not_split_call_result_pair_with_different_id() {
        let mut msgs = vec![
            assistant_with_tool_call("tc_old", "Read"),
            user_msg("between"),
            LlmMessage::tool_result("tc_new", "Read", "different result", false),
        ];
        let removed = drop_oldest_respecting_pairs(&mut msgs);
        assert_eq!(removed, 1, "no pair match — only drop the oldest");
        assert_eq!(msgs.len(), 2);
    }
}
