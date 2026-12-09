//! What a conversation turn's reply posts.
//!
//! A turn's final text is posted to its conversation. Pekos need a way to
//! post nothing. Otherwise they explain why they have nothing to say: the
//! 2026-11-09 collaboration benchmark found a "juno's post needs no answer
//! from me" in every run, and an "I've asked Maya to approve" after every
//! hand-up the board item already showed.
//!
//! - A reply of just [`NO_REPLY`] posts nothing. The conversation role and
//!   the approval-pending tool result tell the peko when to use it. The
//!   marker on a last line of its own, or glued to the end of the last
//!   sentence ("…ingredients.NO_REPLY", seen live with Haiku), is dropped,
//!   and the rest is posted.
//! - In a group, a short reply with no question that only says it needs
//!   no answer, or has nothing to add, posts nothing either. This guard
//!   catches the peko that forgets the marker.

/// The reply that posts nothing.
pub const NO_REPLY: &str = "NO_REPLY";

/// Longest reply the group guard drops. The posts it targets are two or
/// three sentences; anything longer likely carries content.
const GUARD_MAX_CHARS: usize = 300;

/// Phrases of a reply that only says the peko has nothing to say.
const NOTHING_TO_SAY: &[&str] = &[
    "nothing to add",
    "nothing for me to add",
    "need no answer",
    "needs no answer",
    "no answer needed",
    "no answer is needed",
    "doesn't need an answer",
    "does not need an answer",
    "don't need an answer",
    "do not need an answer",
    "need no reply",
    "needs no reply",
    "no reply needed",
    "no reply is needed",
    "doesn't need a reply",
    "does not need a reply",
    "no response needed",
    "no response is needed",
    "nothing new to add",
    "nothing more to add",
    "nothing further to add",
    "nothing further to answer",
    "nothing new to answer",
    "nothing further to do",
    "nothing further is needed",
    "nothing to send",
    "no new message from",
    "haven't received a new",
    "have not received a new",
];

/// Words that turn "nothing to add" into "nothing to add, but …".
const CONTRAST: &[&str] = &[" but ", " however", " except", " although", " though "];

/// The text to post for a turn's `reply`, or `None` to post nothing.
/// `group` applies the group guard (see the module docs).
pub fn postable(reply: &str, group: bool) -> Option<&str> {
    let mut text = reply.trim();
    if let Some((body, last)) = text.rsplit_once('\n') {
        if is_marker(last) {
            text = body.trim_end();
        }
    }
    text = strip_trailing_marker(text);
    if text.is_empty() || is_marker(text) {
        return None;
    }
    if group && only_says_nothing(text) {
        tracing::info!(reply = %text, "conversation reply only says nothing is needed; posting nothing");
        return None;
    }
    Some(text)
}

/// Whether `text`, the start of a reply still streaming, may yet turn out
/// to be the bare marker, so a client holds it back rather than show it.
pub fn may_be_marker(text: &str) -> bool {
    let core = text
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | '"' | '\'' | '(' | ')'))
        .to_ascii_uppercase();
    NO_REPLY.starts_with(&core)
}

/// `text` without a marker glued to its end. Only the marker in capitals,
/// after something that is not part of a word, so `MY_NO_REPLY` or a
/// lowercase `no_reply` in code stays.
fn strip_trailing_marker(text: &str) -> &str {
    let decorated = |c: char| matches!(c, '`' | '*' | '.' | '"' | '\'' | ')' | '(');
    let core = text.trim_end_matches(|c: char| decorated(c) || c.is_whitespace());
    let Some(before) = core.strip_suffix(NO_REPLY) else {
        return text;
    };
    let before = before.trim_end_matches(['`', '*', '(', '"', '\'']);
    match before.chars().last() {
        Some(c) if c.is_alphanumeric() || c == '_' => text,
        _ => before.trim_end(),
    }
}

/// How much of the end of a reply still streaming may be the start of a
/// marker glued to it, so a client holds those bytes back. 0 when none.
#[must_use]
pub fn trailing_marker_prefix(text: &str) -> usize {
    for n in (1..=NO_REPLY.len()).rev() {
        if text.len() < n || !text.is_char_boundary(text.len() - n) {
            continue;
        }
        let (head, tail) = text.split_at(text.len() - n);
        if NO_REPLY.starts_with(tail)
            && head
                .chars()
                .last()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        {
            return n;
        }
    }
    0
}

fn is_marker(line: &str) -> bool {
    line.trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | '"' | '\'' | '(' | ')'))
        .trim()
        .eq_ignore_ascii_case(NO_REPLY)
}

/// Whether a turn's closing text only says there is nothing more to say.
/// For a turn that has already written to the person itself this turn:
/// its closing text is then a remark about the conversation, not part of
/// it, and is not posted. Never asked of a turn's only words to someone.
#[must_use]
pub fn closes_with_nothing(text: &str) -> bool {
    only_says_nothing(text.trim())
}

fn only_says_nothing(text: &str) -> bool {
    if text.chars().count() > GUARD_MAX_CHARS || text.contains('?') {
        return false;
    }
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    NOTHING_TO_SAY.iter().any(|p| lower.contains(p)) && !CONTRAST.iter().any(|c| lower.contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_remark_that_says_nothing_is_told_from_an_answer() {
        for remark in [
            "I've answered your price question above, so there's nothing new to add.",
            "No new message from Tamsin, so I have nothing to send.",
            "I haven't received a new question from you, so there's nothing further to answer right now.",
        ] {
            assert!(closes_with_nothing(remark), "{remark}");
        }
        for answer in [
            "Two Classic kettles are 68.00 euros.",
            "Nothing to add on delivery, but the price changed to 29.90.",
            "Is there nothing more to add to your order?",
        ] {
            assert!(!closes_with_nothing(answer), "{answer}");
        }
    }

    #[test]
    fn a_marker_glued_to_the_last_sentence_is_dropped() {
        for (reply, posted) in [
            (
                "I've passed it to the owner.NO_REPLY",
                Some("I've passed it to the owner."),
            ),
            ("Done. NO_REPLY", Some("Done.")),
            ("Done. `NO_REPLY`", Some("Done.")),
            ("Done.\n\n**NO_REPLY**", Some("Done.")),
            ("Set MY_NO_REPLY", Some("Set MY_NO_REPLY")),
            ("use no_reply here", Some("use no_reply here")),
            ("NO_REPLY", None),
        ] {
            assert_eq!(postable(reply, false), posted, "{reply}");
        }
        assert_eq!(trailing_marker_prefix("ingredients.NO_RE"), 5);
        assert_eq!(trailing_marker_prefix("ingredients.N"), 1);
        assert_eq!(trailing_marker_prefix("Nice"), 0);
        assert_eq!(trailing_marker_prefix("MY_NO"), 0);
    }

    #[test]
    fn a_streaming_start_may_be_the_marker() {
        for start in ["", " ", "N", "NO_", "no_rep", "`NO_REPLY`", "**NO_REPLY"] {
            assert!(may_be_marker(start), "{start:?}");
        }
        for start in ["Not", "Hi", "NO_REPLY then", "NOPE"] {
            assert!(!may_be_marker(start), "{start:?}");
        }
    }

    #[test]
    fn the_marker_posts_nothing() {
        for reply in [
            "NO_REPLY",
            "  no_reply \n",
            "`NO_REPLY`",
            "**NO_REPLY**",
            "NO_REPLY.",
            "(NO_REPLY)",
        ] {
            assert_eq!(postable(reply, false), None, "{reply:?}");
            assert_eq!(postable(reply, true), None, "{reply:?}");
        }
        assert_eq!(postable("   ", true), None);
    }

    #[test]
    fn a_marker_on_its_own_last_line_is_dropped() {
        assert_eq!(
            postable("Done: tests pass.\n\nNO_REPLY", false),
            Some("Done: tests pass.")
        );
        // Inside a sentence it is just text.
        assert_eq!(
            postable("Reply NO_REPLY to stay quiet.", true),
            Some("Reply NO_REPLY to stay quiet.")
        );
    }

    /// The posts the 2026-11-09 benchmark runs made.
    #[test]
    fn a_group_reply_that_only_says_nothing_is_needed_posts_nothing() {
        let seen = [
            "Juno's fix is on branch `juno/fix-median-even` (commit e9b266e, based on main 92711ef). \
             All 4 tests pass, and it hasn't been merged. That covers Noah's request, so I have nothing to add.",
            "Juno's posts need no answer from me. Juno pushed the median fix to `juno/fix-median-even` \
             (commit 3c5a35d) and reports that all 4 tests pass. That covers what Noah asked me for, \
             so I have nothing to add.",
            "Juno\u{2019}s post doesn\u{2019}t need an answer from me. The test run was assigned to juno, who holds \
             the board item and is waiting on Maya's approval. I have no shell in this group either, \
             so I'm leaving it with juno.",
        ];
        for reply in seen {
            assert_eq!(postable(reply, true), None, "{reply}");
            // In a direct message the guard does not apply.
            assert_eq!(postable(reply, false), Some(reply));
        }
    }

    #[test]
    fn the_group_guard_keeps_questions_contrasts_and_long_posts() {
        let kept = [
            "Nothing to add from me. Should I merge it?",
            "I have nothing to add, but CI is red on main.",
            "Thanks, the fix looks right.",
        ];
        for reply in kept {
            assert_eq!(postable(reply, true), Some(reply), "{reply}");
        }
        let long = format!(
            "{} Nothing to add.",
            "The fix is on its branch and the tests pass. ".repeat(8)
        );
        assert_eq!(postable(&long, true), Some(long.as_str()));
    }
}
