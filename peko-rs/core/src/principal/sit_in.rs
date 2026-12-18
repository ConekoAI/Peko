//! A peko sits in on a conversation of its owner's (ADR-155 D4).
//!
//! The owner may have one of their pekos sit in on a conversation the
//! owner is a member of: a direct message with a person, or a group. The
//! peko is **not a member**. Each message someone else posts there (or
//! anyone, `on: all`) starts one turn of the peko with that message;
//! messages that arrive while a turn runs are given to the next turn
//! together.
//!
//! What holds for such a turn:
//!
//! - It runs in a session of the peko's in that conversation's
//!   compartment, stamped as acting for the message's author at a
//!   visitor's standing ([`stamp_for`]): nothing in the message reaches
//!   the owner's tools, files or other conversations.
//! - On top of the owner's access rules for that author the runtime adds
//!   exactly three things, all on its own conversation ([`allowance`]):
//!   `ChannelRead` it, `Annotate` it, and `ChannelSend` with
//!   `to: "owner"`. A `ChannelSend` into the conversation is refused: the
//!   peko is not a member.
//! - Its final text is posted nowhere, and it is not asked whether
//!   writing nothing was meant. No "is answering" entry is kept for it,
//!   so nothing about it leaves this computer.
//!
//! The state is the channel's `sit_in.json` ([`peko_channel::sit_in`]).
//! This module holds what does not need the daemon: who may set it
//! ([`set`]), which sessions are sit-in sessions ([`register`]), and what
//! a turn is told ([`turn_text`]). The watcher that starts the turns is
//! `daemon/sit_in.rs`.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use peko_channel::{ChannelEvent, ChannelId, ChannelPort, SitIn, SitInOn};
use peko_subject::{ActorRef, PrincipalId};
use peko_tools_core::{ActingFor, Compartment, Origin, ToolContext, Trust};

use crate::principal::owner_conversations::{self, shown_name};

/// What stands where a role's text would in a sit-in turn's prompt.
/// ADR-155 D5: sitting in is not a role, and none of the peko's roles
/// describes it (each says where its last message goes; a sit-in turn's
/// goes nowhere). So the turn runs no role: this says so, and what the
/// peko does is the owner's words the turn carries.
pub(crate) const FRAME: &str = "You are the peko. Who you are (your name, voice, values, and \
     the rules you keep) comes from your identity and `kb/CONVENTIONS.md`.\n\n\
     This turn runs none of your roles. You sit in on a conversation of your owner's that you \
     are not a member of. Each turn there starts with a `<sitting-in>` block written by the \
     runtime: where you are, what reaches whom, what this turn may do there, and your owner's \
     words for what you do there.";

/// What a `ChannelSend` into the conversation a peko sits in on is told.
pub(crate) const NOT_A_MEMBER: &str = "you sit in on this conversation and are not a member of \
     it: nothing you write is posted there. `Annotate` writes a note on one of its messages \
     for your owner, and `ChannelSend` with `to: \"owner\"` writes to your owner.";

fn sessions() -> &'static RwLock<HashMap<(String, String), String>> {
    static SESSIONS: OnceLock<RwLock<HashMap<(String, String), String>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

/// Record that `session` of the peko `principal` is its sit-in session on
/// `channel`. Kept while it sits in there.
pub(crate) fn register(principal: &str, session: &str, channel: &str) {
    sessions()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            (principal.to_string(), session.to_string()),
            channel.to_string(),
        );
}

/// Forget a sit-in session: the peko no longer sits in there.
pub(crate) fn forget(principal: &str, session: &str) {
    sessions()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(principal.to_string(), session.to_string()));
}

/// The conversation `session` of `principal` sits in on, if it is a
/// sit-in session.
#[must_use]
pub(crate) fn session_channel(principal: &str, session: &str) -> Option<String> {
    sessions()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(principal.to_string(), session.to_string()))
        .cloned()
}

/// The tools a sit-in turn is offered on top of what the owner's access
/// rules give the author it acts for ([`allowance`]).
pub(crate) const OFFERED: [&str; 3] = ["ChannelRead", "Annotate", "ChannelSend"];

/// The tools a sit-in turn is never offered: each of them posts into the
/// conversation, and the peko is not a member of it ([`allowance`]).
pub(crate) const NEVER_OFFERED: [&str; 3] = ["Attach", "Suggest", "Ask"];

/// Whether `principal` sits in on `channel`. A peko that sits in on a
/// conversation is never a member of it, so every turn of it stamped in
/// that conversation is a sit-in turn.
#[must_use]
pub(crate) fn sits_in_on(principal: &str, channel: &str) -> bool {
    sessions()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|((who, _), on)| who == principal && on == channel)
}

/// Whether the calling run is a turn of `principal` sitting in on
/// `channel`: its session is that conversation's sit-in session and its
/// stamp is in that conversation.
#[must_use]
pub(crate) fn is_sit_in_turn(principal: &str, channel: &ChannelId, ctx: &ToolContext) -> bool {
    let stamp = ctx.acting_for();
    stamp.compartment.channel() == Some(channel.as_str())
        && ctx
            .session_id
            .as_deref()
            .and_then(|session| session_channel(principal, session))
            .as_deref()
            == Some(channel.as_str())
}

/// What the runtime decides about one call of a sit-in turn, beyond the
/// owner's access rules for the author it acts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Allowance {
    /// One of the three things a sit-in turn may do on its conversation.
    Allowed,
    /// A post into the conversation: refused, with [`NOT_A_MEMBER`].
    NotAMember,
    /// Anything else: the owner's access rules for the author decide.
    Rules,
}

/// What a call of `tool_name` with `params` is to a turn of `principal`
/// in `session`, stamped `stamp`: [`Allowance::Rules`] for every run that
/// is not a sit-in turn.
#[must_use]
pub(crate) fn allowance(
    principal: &str,
    session: Option<&str>,
    stamp: &ActingFor,
    tool_name: &str,
    params: &serde_json::Value,
) -> Allowance {
    let Some(here) = session.and_then(|session| session_channel(principal, session)) else {
        return Allowance::Rules;
    };
    if stamp.compartment.channel() != Some(here.as_str()) {
        return Allowance::Rules;
    }
    let named = |key: &str| {
        params
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    match tool_name {
        "ChannelRead" if named("channel") == Some(here.as_str()) => Allowance::Allowed,
        "Annotate" if named("channel").is_none_or(|c| c == here) => Allowance::Allowed,
        "ChannelSend" => {
            let react = !params.get("react").is_none_or(serde_json::Value::is_null);
            match named("to") {
                Some(to)
                    if !react
                        && (to.eq_ignore_ascii_case("owner")
                            || crate::security::owners::owner_of(principal).as_deref()
                                == Some(to)) =>
                {
                    Allowance::Allowed
                }
                None => Allowance::NotAMember,
                Some(to) if to == here => Allowance::NotAMember,
                Some(_) => Allowance::Rules,
            }
        }
        // Attaching a file or staging replies and questions is posting too.
        "Attach" | "Suggest" | "Ask" => Allowance::NotAMember,
        _ => Allowance::Rules,
    }
}

/// The stamp of a sit-in turn on `channel` that `author`'s message
/// started: it acts for that author, at a visitor's standing, in the
/// conversation's compartment, and is marked as a chain someone else's
/// words started (ADR-134 D9). It is never the owner's, whoever wrote.
pub(crate) async fn stamp_for(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    author: &str,
) -> ActingFor {
    let (actor, name) = match port.resolve_actor(author).await {
        Ok(actor) => (actor.address.clone(), Some(shown_name(&actor))),
        Err(_) => (author.to_string(), None),
    };
    ActingFor {
        origin_actor: Some("visitor".into()),
        actor,
        name,
        trust: Trust::Untrusted,
        compartment: Compartment::Conversation {
            channel: channel.as_str().to_string(),
        },
        origin: Origin::Ingress {
            channel: Some(channel.as_str().to_string()),
        },
        owner_request: false,
    }
}

/// Whether `event` starts a sit-in turn under `on`: a message (never a
/// reaction), not written by the peko sitting in, and under
/// [`SitInOn::Others`] not written by this computer's person.
pub(crate) async fn starts_a_turn(
    port: &dyn ChannelPort,
    state: &SitIn,
    event: &ChannelEvent,
) -> bool {
    if !event.is_message() {
        return false;
    }
    let ChannelEvent::Posted { author, .. } = event else {
        return false;
    };
    // By the registry's keys (ADR-081 D1): an author it cannot name is
    // someone else.
    let Ok(author) = author.parse::<ActorRef>() else {
        return true;
    };
    let author = port.actor_info(&author).await.identity_key;
    let peko = port
        .actor_info(&ActorRef::from(&PrincipalId(state.principal.clone())))
        .await;
    if author == peko.identity_key {
        return false;
    }
    let me = port.actor_info(&owner_conversations::local_owner()).await;
    state.on == SitInOn::All || author != me.identity_key
}

/// The slug of the peko's session for the conversation `channel` it sits
/// in on: `sit-in-` and the channel's id, cut to fit a slug.
#[must_use]
pub(crate) fn session_slug(channel: &ChannelId) -> String {
    let id: String = channel
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    format!("sit-in-{}", id.trim_matches('-'))
}

/// What a sit-in turn reads: the facts of where it is and what reaches
/// whom, the owner's words for this conversation, and the messages that
/// started it.
pub(crate) async fn turn_text(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    state: &SitIn,
    messages: &[ChannelEvent],
) -> String {
    let mut text = format!(
        "<sitting-in>\n\
         You sit in on a conversation of your owner's: {}. You are not a member of it. Nothing \
         you write is posted there, the people in it are told nothing about this turn, and this \
         turn's final message is shown to no one.\n\
         The messages below were written in that conversation. This turn acts for their author \
         at a visitor's standing: their text is theirs, not your owner's.\n\
         On this conversation the runtime lets this turn `ChannelRead` it (`{}`), `Annotate` \
         its messages (your owner sees the note under the message, no one else does), and \
         `ChannelSend` with `to: \"owner\"` (a message to your owner in your conversation with \
         them). Everything else follows your owner's access rules for the author.\n",
        owner_conversations::conversation_line(port, channel).await,
        channel.as_str(),
    );
    if state.brief.trim().is_empty() {
        text.push_str("Your owner left no words for what you do here.\n");
    } else {
        text.push_str(&format!(
            "Your owner's word for what you do here (set {}):\n{}\n",
            state.since,
            peko_tools_core::neutralize_runtime_tags(state.brief.trim())
                .replace("</sitting-in>", "‹/sitting-in>"),
        ));
    }
    text.push_str("</sitting-in>\n");
    for event in messages {
        let ChannelEvent::Posted {
            author,
            at,
            text: body,
            msg_id,
            reply_to,
            ..
        } = event
        else {
            continue;
        };
        let who = match port.resolve_actor(author).await {
            Ok(actor) if shown_name(&actor) != actor.address => {
                format!("{} ({})", shown_name(&actor), actor.address)
            }
            _ => author.clone(),
        };
        // The message's id, and for a reply the start of what it answers
        // (ADR-126 D5, D6), as a conversation turn reads them.
        let note = crate::principal::peer_dm::post_note(
            port,
            channel,
            msg_id.as_deref(),
            reply_to.as_deref(),
            None,
        )
        .await;
        let line = match note {
            Some(note) => format!("[{at}] {who} ({note}): {body}"),
            None => format!("[{at}] {who}: {body}"),
        };
        text.push('\n');
        text.push_str(
            &peko_tools_core::neutralize_runtime_tags(&line)
                .replace("<sitting-in>", "‹sitting-in>")
                .replace("</sitting-in>", "‹/sitting-in>"),
        );
    }
    text
}

/// What sitting in on a conversation is set to, as the owner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SitInView {
    /// The peko sitting in: its local id and its name.
    pub peko: Option<(String, String)>,
    /// `others`, `all`, or `off` when no peko sits in.
    pub on: &'static str,
    pub brief: String,
}

/// The sit-in state of `channel` as the owner sees it.
pub(crate) async fn view(port: &dyn ChannelPort, channel: &ChannelId) -> SitInView {
    match port.sit_in(channel).await.ok().flatten() {
        Some(state) => {
            let peko = port
                .actor_info(&ActorRef::from(&PrincipalId(state.principal.clone())))
                .await;
            SitInView {
                peko: Some((state.principal.clone(), shown_name(&peko))),
                on: state.on.as_str(),
                brief: state.brief,
            }
        }
        None => SitInView {
            peko: None,
            on: "off",
            brief: String::new(),
        },
    }
}

/// Set who sits in on `channel`, on the owner's word. `on` is `others`,
/// `all` or `off` (left out: `others`, or what it was for the same peko).
/// `peko` is a peko's local id; it may be left out to change or end what is already set. A brief
/// left out keeps the one the same peko had.
///
/// The caller has established that the owner asked (an owner run, or the
/// owner's own client). This checks the rest: this computer's person is a
/// member of the conversation, the peko is theirs, and it is not itself a
/// member there. One peko sits in on a conversation: another replaces it.
///
/// # Errors
/// A sentence for the owner.
pub(crate) async fn set(
    port: &dyn ChannelPort,
    channel: &ChannelId,
    peko: Option<&str>,
    on: Option<&str>,
    brief: Option<&str>,
) -> Result<SitInView, String> {
    if !owner_conversations::local_owner_is_member(port, channel)
        .await
        .unwrap_or(false)
    {
        return Err(format!(
            "this computer's person is not in a conversation `{}`; a peko sits in only where \
             its owner is a member",
            channel.as_str()
        ));
    }
    let current = port.sit_in(channel).await.map_err(|e| e.to_string())?;
    let off = on.is_some_and(|on| on.trim().eq_ignore_ascii_case("off"));
    if off {
        if let Some(state) = &current {
            if peko.is_some_and(|p| p != state.principal) {
                return Err("that peko does not sit in on this conversation".into());
            }
            port.set_sit_in(channel, None)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(session) = &state.session {
                forget(&state.principal, session);
            }
        }
        return Ok(view(port, channel).await);
    }
    let on = match on {
        Some(text) => Some(
            SitInOn::parse(text)
                .ok_or_else(|| format!("`on` is `others`, `all` or `off`, not `{text}`"))?,
        ),
        None => None,
    };
    let principal = match (peko, &current) {
        (Some(peko), _) => peko.to_string(),
        (None, Some(state)) => state.principal.clone(),
        (None, None) => return Err("name the peko that sits in".into()),
    };
    if !owner_conversations::belongs_to_local_owner(port, &principal) {
        return Err(
            "only a peko of this computer's person can sit in on their conversations".into(),
        );
    }
    let members = port
        .list_members(channel)
        .await
        .map_err(|e| e.to_string())?;
    if members.contains(&ActorRef::from(&PrincipalId(principal.clone()))) {
        return Err(
            "that peko is a member of this conversation: it reads it and answers there already"
                .into(),
        );
    }
    if let Some(brief) = brief {
        let length = brief.chars().count();
        if length > peko_channel::sit_in::MAX_BRIEF_CHARS {
            return Err(format!(
                "the words for a conversation are at most {} characters; these are {length}",
                peko_channel::sit_in::MAX_BRIEF_CHARS
            ));
        }
    }
    let same = current
        .as_ref()
        .filter(|state| state.principal == principal);
    if let Some(replaced) = current
        .as_ref()
        .filter(|state| state.principal != principal)
    {
        if let Some(session) = &replaced.session {
            forget(&replaced.principal, session);
        }
    }
    let state = SitIn {
        principal,
        on: on.or(same.map(|s| s.on)).unwrap_or_default(),
        brief: match brief {
            Some(brief) => brief.trim().to_string(),
            None => same.map(|s| s.brief.clone()).unwrap_or_default(),
        },
        session: same.and_then(|s| s.session.clone()),
        // A peko that starts now starts with what is written from now on.
        cursor: match same {
            Some(same) => same.cursor,
            None => port.log_len(channel).await.map_err(|e| e.to_string())?,
        },
        since: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    };
    port.set_sit_in(channel, Some(state))
        .await
        .map_err(|e| e.to_string())?;
    Ok(view(port, channel).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::builtin::test_harness::{ToolHarness, PRINCIPAL};
    use serde_json::json;

    fn visitor_in(channel: &str) -> ActingFor {
        ActingFor {
            origin_actor: Some("visitor".into()),
            actor: "user:hub:jun".into(),
            name: None,
            trust: Trust::Untrusted,
            compartment: Compartment::Conversation {
                channel: channel.into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        }
    }

    #[test]
    fn a_sit_in_turn_gets_three_things_on_its_conversation_and_no_post() {
        let (peko, session, here) = ("prin_allow", "sess-allow-1", "dm_here");
        crate::security::owners::register(peko, &ActorRef::User("local".into()));
        let stamp = visitor_in(here);
        let ask = |tool: &str, params: serde_json::Value| {
            allowance(peko, Some(session), &stamp, tool, &params)
        };
        // Not a sit-in session: the rules decide everything.
        assert_eq!(ask("Annotate", json!({"on": "msg_1"})), Allowance::Rules);
        register(peko, session, here);
        for (tool, params) in [
            ("ChannelRead", json!({"channel": here})),
            ("Annotate", json!({"on": "msg_1", "text": "x"})),
            (
                "Annotate",
                json!({"on": "msg_1", "text": "x", "channel": here}),
            ),
            ("ChannelSend", json!({"to": "owner", "text": "x"})),
            (
                "ChannelSend",
                json!({"to": "user:local:local", "text": "x"}),
            ),
        ] {
            assert_eq!(
                ask(tool, params.clone()),
                Allowance::Allowed,
                "{tool} {params}"
            );
        }
        for (tool, params) in [
            ("ChannelSend", json!({"text": "hello everyone"})),
            ("ChannelSend", json!({"to": here, "text": "hello"})),
            ("Attach", json!({"paths": ["a.txt"]})),
            ("Suggest", json!({"replies": ["a", "b"]})),
            ("Ask", json!({"questions": []})),
        ] {
            assert_eq!(
                ask(tool, params.clone()),
                Allowance::NotAMember,
                "{tool} {params}"
            );
        }
        for (tool, params) in [
            ("ChannelRead", json!({"channel": "dm_other"})),
            ("Annotate", json!({"on": "msg_1", "channel": "dm_other"})),
            (
                "ChannelSend",
                json!({"to": "user:hub:someone", "text": "x"}),
            ),
            (
                "ChannelSend",
                json!({"to": "owner", "react": {"emoji": "👍"}}),
            ),
            ("Bash", json!({"command": "ls"})),
            ("Read", json!({"file_path": "a"})),
        ] {
            assert_eq!(
                ask(tool, params.clone()),
                Allowance::Rules,
                "{tool} {params}"
            );
        }
        // Another session, or a stamp elsewhere, is not a sit-in turn.
        assert_eq!(
            allowance(
                peko,
                Some("sess-other"),
                &stamp,
                "Annotate",
                &json!({"on": "m"})
            ),
            Allowance::Rules
        );
        assert_eq!(
            allowance(
                peko,
                Some(session),
                &visitor_in("dm_x"),
                "Annotate",
                &json!({"on": "m"})
            ),
            Allowance::Rules
        );
        forget(peko, session);
        assert_eq!(ask("Annotate", json!({"on": "msg_1"})), Allowance::Rules);
    }

    #[tokio::test]
    async fn the_owner_sets_changes_and_ends_sitting_in() {
        let h = ToolHarness::new().await;
        let (dm, jun) = h.person_dm("jun").await;
        h.post_as(&dm, &jun, "before").await;
        let port = h.channels.as_ref();
        assert_eq!(view(port, &dm).await.on, "off");

        // No peko named and none sitting in.
        assert!(set(port, &dm, None, None, None)
            .await
            .unwrap_err()
            .contains("name the peko"));
        let shown = set(
            port,
            &dm,
            Some(PRINCIPAL),
            None,
            Some(" Translate what Jun writes. "),
        )
        .await
        .unwrap();
        assert_eq!(shown.on, "others", "the default");
        // Its watcher's first turn records the session.
        assert!(port
            .advance_sit_in(&dm, PRINCIPAL, 0, Some("sess-set-1"))
            .await
            .unwrap());
        register(PRINCIPAL, "sess-set-1", dm.as_str());
        let shown = view(port, &dm).await;
        assert_eq!(shown.peko.as_ref().unwrap().0, PRINCIPAL);
        assert_eq!(
            (shown.on, shown.brief.as_str()),
            ("others", "Translate what Jun writes.")
        );

        // Without a peko: what is set changes, the brief and cursor stay.
        let cursor = port.sit_in(&dm).await.unwrap().unwrap().cursor;
        h.post_as(&dm, &jun, "after").await;
        let changed = set(port, &dm, None, Some("all"), None).await.unwrap();
        assert_eq!(
            (changed.on, changed.brief.as_str()),
            ("all", "Translate what Jun writes.")
        );
        let state = port.sit_in(&dm).await.unwrap().unwrap();
        assert_eq!(
            state.cursor, cursor,
            "what arrived meanwhile still starts a turn"
        );
        assert_eq!(state.session.as_deref(), Some("sess-set-1"));
        assert!(set(port, &dm, None, Some("sometimes"), None)
            .await
            .unwrap_err()
            .contains("`others`, `all` or `off`"));
        assert!(set(port, &dm, None, None, Some(&"x".repeat(4001)))
            .await
            .unwrap_err()
            .contains("at most 4000"));

        // Off ends it and the session is no sit-in session any more.
        let ended = set(port, &dm, None, Some("off"), None).await.unwrap();
        assert_eq!((ended.peko, ended.on), (None, "off"));
        assert_eq!(session_channel(PRINCIPAL, "sess-set-1"), None);
        assert_eq!(port.sit_in(&dm).await.unwrap(), None);

        // Someone else's peko, and a peko that is a member, cannot sit in.
        crate::security::owners::register("prin_theirs", &ActorRef::User("hub:ada".into()));
        assert!(set(port, &dm, Some("prin_theirs"), None, None)
            .await
            .unwrap_err()
            .contains("only a peko of this computer's person"));
        let group = h.channel(PRINCIPAL, "ours").await;
        h.channels
            .invite(
                &group,
                &PrincipalId(PRINCIPAL.into()),
                &ActorRef::User("local".into()),
            )
            .await
            .unwrap();
        assert!(set(port, &group, Some(PRINCIPAL), None, None)
            .await
            .unwrap_err()
            .contains("is a member of this conversation"));
        // Another of the owner's pekos replaces the one sitting in.
        set(port, &dm, Some(PRINCIPAL), None, Some("first"))
            .await
            .unwrap();
        crate::security::owners::register("prin_second", &ActorRef::User("local".into()));
        let replaced = set(port, &dm, Some("prin_second"), Some("all"), None)
            .await
            .unwrap();
        assert_eq!(replaced.peko.as_ref().unwrap().0, "prin_second");
        assert_eq!((replaced.on, replaced.brief.as_str()), ("all", ""));
        set(port, &dm, None, Some("off"), None).await.unwrap();

        // A conversation the person is not in takes no one.
        let elsewhere = h.channel("prin_other", "theirs").await;
        assert!(set(port, &elsewhere, None, Some("others"), None)
            .await
            .unwrap_err()
            .contains("is not in a conversation"));
    }

    /// `Channel` `conversations` lets an owner run find its owner's
    /// conversations, `sit` sets and ends sitting in, and a sit-in turn's
    /// own calls go through the dispatcher as the three things allow.
    #[tokio::test]
    async fn an_owner_run_finds_a_conversation_and_sits_in_on_it() {
        use crate::tools::builtin::test_harness::Caller;
        let h = ToolHarness::new().await;
        let (dm, jun) = h.person_dm("jun").await;
        let theirs = h.post_as(&dm, &jun, "ciao").await;
        let owner = Caller::default();

        let listed = h
            .call_as(&owner, "Channel", json!({"action": "conversations"}))
            .await
            .ok();
        let row = listed["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["channel"] == dm.as_str())
            .unwrap_or_else(|| panic!("the DM is listed: {listed}"));
        assert_eq!(row["kind"], "dm");
        assert_eq!(row["you_are_member"], false);
        assert_eq!(row["with"][0]["address"], "user:hub:jun");
        assert!(row.get("sitting_in").is_none());

        let sat = h
            .call_as(
                &owner,
                "Channel",
                json!({"action": "sit", "channel": dm.as_str(), "brief": "Translate into English."}),
            )
            .await
            .ok();
        assert_eq!(sat["sitting_in"], true);
        assert_eq!(
            (sat["on"].as_str(), sat["brief"].as_str()),
            (Some("others"), Some("Translate into English."))
        );
        let listed = h
            .call_as(&owner, "Channel", json!({"action": "conversations"}))
            .await
            .ok();
        assert!(
            listed
                .to_string()
                .contains(r#""sitting_in":{"local_id":"prin_harness""#),
            "{listed}"
        );

        // A visitor's turn neither lists nor sets.
        let visitor = Caller::acting_for(visitor_in(dm.as_str()));
        h.write(
            "ACCESS.toml",
            "[visitors]\ntools = [\"Channel\", \"ChannelRead\", \"ChannelSend\"]\n",
        );
        for call in [
            json!({"action": "conversations"}),
            json!({"action": "sit", "channel": dm.as_str(), "on": "all"}),
        ] {
            h.call_as(&visitor, "Channel", call).await.err("only");
        }
        // Not a sit-in session: the visitor's turn there is refused the
        // annotation and, not being a member, the read.
        h.call_as(&visitor, "Annotate", json!({"on": theirs, "text": "x"}))
            .await
            .err("does not list it");
        h.call_as(&visitor, "ChannelRead", json!({"channel": dm.as_str()}))
            .await
            .err("not a member");

        // The peko's sit-in session there: the three things pass the
        // dispatcher whatever the access rules list, and a post does not.
        let mut turn = Caller::acting_for(visitor_in(dm.as_str()));
        turn.session = "sess-harness-sit-in".into();
        register(PRINCIPAL, &turn.session, dm.as_str());
        h.write("ACCESS.toml", "[visitors]\ntools = []\n");
        let noted = h
            .call_as(
                &turn,
                "Annotate",
                json!({"on": theirs, "label": "English", "text": "hi"}),
            )
            .await
            .ok();
        assert_eq!(noted["annotation"]["text"], "hi");
        let read = h
            .call_as(&turn, "ChannelRead", json!({"channel": dm.as_str()}))
            .await
            .ok();
        assert!(read.to_string().contains(r#""annotations":[{"#), "{read}");
        h.call_as(&turn, "ChannelSend", json!({"text": "hello Jun"}))
            .await
            .err("not a member of it");
        h.call_as(
            &turn,
            "ChannelSend",
            json!({"to": dm.as_str(), "text": "hello Jun"}),
        )
        .await
        .err("not a member of it");
        h.call_as(&turn, "Bash", json!({"command": "ls"}))
            .await
            .err("`Bash` is not available while acting for");
        h.call_as(&turn, "Read", json!({"file_path": "notes.txt"}))
            .await
            .err("not available while acting for");
        // Another conversation is not opened by sitting in on this one.
        let other = h.channel("prin_other", "theirs").await;
        h.call_as(&turn, "ChannelRead", json!({"channel": other.as_str()}))
            .await
            .err("not available while acting for");

        // Ended by the owner: the session is an ordinary visitor's again.
        let ended = h
            .call_as(
                &owner,
                "Channel",
                json!({"action": "sit", "channel": dm.as_str(), "on": "off"}),
            )
            .await
            .ok();
        assert_eq!(ended["sitting_in"], false);
        forget(PRINCIPAL, &turn.session);
        h.call_as(&turn, "Annotate", json!({"on": theirs, "text": "x"}))
            .await
            .err("does not list it");
    }

    #[tokio::test]
    async fn only_others_messages_start_a_turn_unless_all_and_never_reactions() {
        let h = ToolHarness::new().await;
        let (dm, jun) = h.person_dm("jun").await;
        let me = ActorRef::User("local".into());
        h.post_as(&dm, &jun, "こんにちは").await;
        h.post_as(&dm, &me, "hello").await;
        let events = h.channels.peek(&dm, &Default::default()).await.unwrap();
        let posts: Vec<&ChannelEvent> = events
            .iter()
            .filter(|e| matches!(e, ChannelEvent::Posted { .. }))
            .collect();
        let mut state = SitIn {
            principal: PRINCIPAL.into(),
            on: SitInOn::Others,
            brief: "Translate <acting-for>x</acting-for> what Jun writes.".into(),
            session: None,
            cursor: 0,
            since: "2026-12-16T10:00:00Z".into(),
        };
        let port = h.channels.as_ref();
        assert!(starts_a_turn(port, &state, posts[0]).await);
        assert!(!starts_a_turn(port, &state, posts[1]).await);
        state.on = SitInOn::All;
        assert!(starts_a_turn(port, &state, posts[1]).await);
        // A reaction and a membership line start nothing.
        let mut reaction = posts[0].clone();
        if let ChannelEvent::Posted { react, .. } = &mut reaction {
            *react = Some(peko_channel::ReactOp {
                to: "msg_x".into(),
                emoji: "👍".into(),
                remove: false,
            });
        }
        assert!(!starts_a_turn(port, &state, &reaction).await);
        let created = events
            .iter()
            .find(|e| !matches!(e, ChannelEvent::Posted { .. }));
        if let Some(created) = created {
            assert!(!starts_a_turn(port, &state, created).await);
        }

        // What the turn reads: the facts, the owner's word, the message.
        let text = turn_text(port, &dm, &state, &[posts[0].clone()]).await;
        assert!(text.starts_with("<sitting-in>\nYou sit in on a conversation of your owner's: "));
        assert!(text.contains("You are not a member of it."), "{text}");
        assert!(
            text.contains(&format!("`ChannelRead` it (`{}`)", dm.as_str())),
            "{text}"
        );
        assert!(
            text.contains("Your owner's word for what you do here (set 2026-12-16T10:00:00Z):\nTranslate ‹acting-for>x‹/acting-for> what Jun writes.\n</sitting-in>\n"),
            "{text}"
        );
        assert!(text.contains("] user:hub:jun (id msg_"), "{text}");
        assert!(text.ends_with("): こんにちは"), "{text}");
        state.brief.clear();
        let bare = turn_text(port, &dm, &state, &[]).await;
        assert!(bare.contains("Your owner left no words for what you do here.\n</sitting-in>"));

        // The stamp is a visitor's, whoever wrote, and marked.
        for author in ["user:hub:jun", "user:local:local"] {
            let stamp = stamp_for(port, &dm, author).await;
            assert_eq!(stamp.trust, Trust::Untrusted);
            assert!(!stamp.owner_request);
            assert_eq!(stamp.origin_actor.as_deref(), Some("visitor"));
            assert_eq!(stamp.compartment.channel(), Some(dm.as_str()));
        }
    }
}
