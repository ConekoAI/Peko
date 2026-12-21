//! Who is answering in each conversation (ADR-140).
//!
//! While a conversation turn runs, the engine holds one entry for it:
//! the conversation, the peko, a phase, and when the turn began. Entries
//! live in memory only. They are not posts: nothing here is written to a
//! conversation's log, wakes anyone or is ever unread.
//!
//! An entry is either this computer's own (a turn running here, held by
//! its [`AnsweringTurn`]) or heard from the computer that hosts the peko
//! (kept for [`HEARD_FOR`] after the last word about it).
//!
//! People typing (ADR-161) are kept beside them, by source: each window
//! or phone of this computer's person ([`Answering::local_typing`]) and
//! each other computer that said one of its people is typing
//! ([`Answering::heard_typing`]). A source lapses without a refresh.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How long an entry heard from another computer is kept after the last
/// statement about it (ADR-140 D3), so a lost `idle` does not leave a
/// peko answering forever.
pub const HEARD_FOR: Duration = Duration::from_secs(30);

/// How long a window or phone of this computer's person stays typing
/// after its last word (ADR-161 D3).
pub const LOCAL_TYPING_FOR: Duration = Duration::from_secs(8);

/// How long a person another computer said is typing stays so after the
/// last statement about it (ADR-161 D4).
pub const HEARD_TYPING_FOR: Duration = Duration::from_secs(10);

/// How long the last order mark of a source is remembered after it went
/// quiet, so a late statement cannot bring it back (ADR-161 D4).
const ORDER_KEPT_FOR: Duration = Duration::from_secs(30);

/// What a peko is doing while it answers (ADR-140 D2). Nothing finer is
/// told: no tool name, thought or text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AnsweringPhase {
    /// The turn or a step of it has started and no text has come yet.
    Thinking,
    /// A tool is running.
    Working,
    /// The reply's text is arriving.
    Writing,
}

/// One peko answering in one conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AnsweringEntry {
    /// The conversation's channel id.
    pub channel: String,
    /// The peko, as its posts in this copy of the conversation name it.
    pub actor: String,
    pub phase: AnsweringPhase,
    /// When the turn began.
    pub since: DateTime<Utc>,
}

struct Slot {
    phase: AnsweringPhase,
    since: DateTime<Utc>,
    /// When the current phase began, as this computer saw it.
    phase_since: DateTime<Utc>,
    /// Turns running here for this conversation and peko.
    turns: usize,
    /// When an entry heard from another computer lapses.
    heard_until: Option<Instant>,
}

impl Slot {
    fn live(&self, now: Instant) -> bool {
        self.turns > 0 || self.heard_until.is_some_and(|until| until > now)
    }
}

type Key = (String, String);

/// Someone typing in a conversation (ADR-161), as a client is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TypingEntry {
    /// The conversation's channel id.
    pub channel: String,
    /// The person or peko, as the conversation's posts name them.
    pub actor: String,
    /// When this computer first saw them typing, without a break.
    pub started: DateTime<Utc>,
}

/// A window or phone of this computer's person.
struct LocalSource {
    /// The person it types as.
    person: String,
    /// The conversation it types in, while it does.
    channel: Option<String>,
    until: Instant,
    seq: u64,
    /// When its last word came, to forget it after a while.
    seen: Instant,
}

/// What another computer said about one of its people in a conversation.
struct HeardSource {
    typing_until: Option<Instant>,
    issued_ms: i64,
    seen: Instant,
}

#[derive(Default)]
struct People {
    local: HashMap<String, LocalSource>,
    /// By (runtime, channel, person).
    heard: HashMap<(String, String, String), HeardSource>,
    /// When each (channel, person) started typing without a break; one
    /// map for the local person, one for the heard.
    local_started: HashMap<Key, DateTime<Utc>>,
    heard_started: HashMap<Key, DateTime<Utc>>,
}

impl People {
    fn prune(&mut self, now: Instant) {
        self.local
            .retain(|_, source| source.channel.is_some() || now < source.seen + ORDER_KEPT_FOR);
        for source in self.local.values_mut() {
            if source.channel.is_some() && source.until <= now {
                source.channel = None;
            }
        }
        self.heard
            .retain(|_, source| now < source.seen + ORDER_KEPT_FOR);
        for source in self.heard.values_mut() {
            if source.typing_until.is_some_and(|until| until <= now) {
                source.typing_until = None;
            }
        }
        let local: std::collections::HashSet<Key> = self
            .local
            .values()
            .filter_map(|s| Some((s.channel.clone()?, s.person.clone())))
            .collect();
        let heard: std::collections::HashSet<Key> = self
            .heard
            .iter()
            .filter(|(_, s)| s.typing_until.is_some())
            .map(|((_, channel, person), _)| (channel.clone(), person.clone()))
            .collect();
        self.local_started.retain(|key, _| local.contains(key));
        self.heard_started.retain(|key, _| heard.contains(key));
        let now_utc = Utc::now();
        for key in local {
            self.local_started.entry(key).or_insert(now_utc);
        }
        for key in heard {
            self.heard_started.entry(key).or_insert(now_utc);
        }
    }
}

fn typing_entries(started: &HashMap<Key, DateTime<Utc>>) -> Vec<TypingEntry> {
    let mut out: Vec<TypingEntry> = started
        .iter()
        .map(|((channel, actor), started)| TypingEntry {
            channel: channel.clone(),
            actor: actor.clone(),
            started: *started,
        })
        .collect();
    out.sort_by(|a, b| (&a.channel, a.started, &a.actor).cmp(&(&b.channel, b.started, &b.actor)));
    out
}

/// The entries of one engine.
#[derive(Default)]
pub struct Answering {
    slots: Mutex<HashMap<Key, Slot>>,
    people: Mutex<People>,
    /// Woken when a turn starts or ends here.
    turned: tokio::sync::Notify,
}

impl std::fmt::Debug for Answering {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answering").finish_non_exhaustive()
    }
}

impl Answering {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A turn of `actor` starts in `channel` on this computer. The entry
    /// stays until the returned guard is dropped.
    #[must_use]
    pub fn begin(self: &Arc<Self>, channel: &str, actor: &str) -> AnsweringTurn {
        let key = (channel.to_string(), actor.to_string());
        let mut slots = self.slots.lock().unwrap();
        let slot = slots.entry(key.clone()).or_insert(Slot {
            phase: AnsweringPhase::Thinking,
            since: Utc::now(),
            phase_since: Utc::now(),
            turns: 0,
            heard_until: None,
        });
        if slot.turns == 0 {
            slot.phase = AnsweringPhase::Thinking;
            slot.since = Utc::now();
            slot.phase_since = slot.since;
            slot.heard_until = None;
        }
        slot.turns += 1;
        drop(slots);
        self.turned.notify_one();
        AnsweringTurn {
            board: Arc::clone(self),
            key,
        }
    }

    /// The computer that hosts `actor` said what it is doing in `channel`
    /// (`None`: it stopped). A turn running here is not overwritten.
    pub fn heard(
        &self,
        channel: &str,
        actor: &str,
        phase: Option<AnsweringPhase>,
        since: DateTime<Utc>,
    ) {
        let key = (channel.to_string(), actor.to_string());
        let mut slots = self.slots.lock().unwrap();
        if slots.get(&key).is_some_and(|slot| slot.turns > 0) {
            return;
        }
        match phase {
            Some(phase) => {
                let phase_since = slots
                    .get(&key)
                    .filter(|slot| slot.phase == phase && slot.since == since)
                    .map_or_else(Utc::now, |slot| slot.phase_since);
                slots.insert(
                    key,
                    Slot {
                        phase,
                        since,
                        phase_since,
                        turns: 0,
                        heard_until: Some(Instant::now() + HEARD_FOR),
                    },
                );
            }
            None => {
                slots.remove(&key);
            }
        }
    }

    /// Resolves when a turn has started or ended on this computer since
    /// the last call.
    pub async fn changed(&self) {
        self.turned.notified().await;
    }

    /// Everyone answering, here or heard from another computer.
    #[must_use]
    pub fn list(&self) -> Vec<AnsweringEntry> {
        self.entries(false)
    }

    /// The turns running on this computer.
    #[must_use]
    pub fn local(&self) -> Vec<AnsweringEntry> {
        self.entries(true)
    }

    fn entries(&self, local_only: bool) -> Vec<AnsweringEntry> {
        let now = Instant::now();
        let mut slots = self.slots.lock().unwrap();
        slots.retain(|_, slot| slot.live(now));
        let mut out: Vec<AnsweringEntry> = slots
            .iter()
            .filter(|(_, slot)| !local_only || slot.turns > 0)
            .map(|((channel, actor), slot)| AnsweringEntry {
                channel: channel.clone(),
                actor: actor.clone(),
                phase: slot.phase,
                since: slot.since,
            })
            .collect();
        out.sort_by(|a, b| (&a.channel, &a.actor).cmp(&(&b.channel, &b.actor)));
        out
    }

    /// The pekos writing now, here or heard, each with when it began to
    /// write (ADR-161 D1: `writing` shows as typing).
    #[must_use]
    pub fn writing(&self) -> Vec<TypingEntry> {
        let now = Instant::now();
        let mut slots = self.slots.lock().unwrap();
        slots.retain(|_, slot| slot.live(now));
        slots
            .iter()
            .filter(|(_, slot)| slot.phase == AnsweringPhase::Writing)
            .map(|((channel, actor), slot)| TypingEntry {
                channel: channel.clone(),
                actor: actor.clone(),
                started: slot.phase_since,
            })
            .collect()
    }

    /// A window or phone (`source`) of this computer's person `person` is
    /// typing in `channel`, or stopped. `seq` orders a source's words: an
    /// older or repeated one changes nothing and returns `false`. A source
    /// types in one conversation at a time; a stop names the conversation
    /// it stops in.
    pub fn local_typing(
        &self,
        source: &str,
        person: &str,
        channel: &str,
        seq: u64,
        typing: bool,
    ) -> bool {
        let now = Instant::now();
        let mut people = self.people.lock().unwrap();
        people.prune(now);
        let changed = match people.local.get_mut(source) {
            Some(known) if seq <= known.seq => return false,
            Some(known) => {
                known.seq = seq;
                known.seen = now;
                known.person = person.to_string();
                if typing {
                    let was = known.channel.replace(channel.to_string());
                    known.until = now + LOCAL_TYPING_FOR;
                    was.as_deref() != Some(channel)
                } else if known.channel.as_deref() == Some(channel) {
                    known.channel = None;
                    true
                } else {
                    false
                }
            }
            None => {
                people.local.insert(
                    source.to_string(),
                    LocalSource {
                        person: person.to_string(),
                        channel: typing.then(|| channel.to_string()),
                        until: now + LOCAL_TYPING_FOR,
                        seq,
                        seen: now,
                    },
                );
                typing
            }
        };
        people.prune(now);
        drop(people);
        if changed {
            self.turned.notify_one();
        }
        true
    }

    /// Stop every local source (the person turned typing off), or the
    /// one named. Order marks are kept.
    pub fn stop_local_typing(&self, source: Option<&str>) {
        let mut people = self.people.lock().unwrap();
        let mut changed = false;
        for (id, known) in &mut people.local {
            if source.is_none_or(|s| s == id) && known.channel.take().is_some() {
                changed = true;
            }
        }
        people.prune(Instant::now());
        drop(people);
        if changed {
            self.turned.notify_one();
        }
    }

    /// Who this computer's person is typing as, and where, merged over
    /// its windows and phones: what the other computers are told.
    #[must_use]
    pub fn local_people_typing(&self) -> Vec<TypingEntry> {
        let mut people = self.people.lock().unwrap();
        people.prune(Instant::now());
        typing_entries(&people.local_started)
    }

    /// Computer `runtime` said its person `person` is typing in `channel`
    /// (`typing`) or stopped. `issued_ms` orders that computer's words
    /// about them: an older or repeated one changes nothing and returns
    /// `false`.
    pub fn heard_typing(
        &self,
        runtime: &str,
        channel: &str,
        person: &str,
        typing: bool,
        issued_ms: i64,
    ) -> bool {
        let now = Instant::now();
        let mut people = self.people.lock().unwrap();
        people.prune(now);
        let key = (runtime.to_string(), channel.to_string(), person.to_string());
        if people
            .heard
            .get(&key)
            .is_some_and(|known| issued_ms <= known.issued_ms)
        {
            return false;
        }
        people.heard.insert(
            key,
            HeardSource {
                typing_until: typing.then(|| now + HEARD_TYPING_FOR),
                issued_ms,
                seen: now,
            },
        );
        people.prune(now);
        true
    }

    /// People other computers say are typing, merged over the computers
    /// that said so.
    #[must_use]
    pub fn people_typing(&self) -> Vec<TypingEntry> {
        let mut people = self.people.lock().unwrap();
        people.prune(Instant::now());
        typing_entries(&people.heard_started)
    }
}

/// A turn running on this computer; dropping it ends the entry.
pub struct AnsweringTurn {
    board: Arc<Answering>,
    key: Key,
}

impl AnsweringTurn {
    /// The turn moved to `phase`.
    pub fn phase(&self, phase: AnsweringPhase) {
        if let Some(slot) = self.board.slots.lock().unwrap().get_mut(&self.key) {
            if slot.phase != phase {
                slot.phase = phase;
                slot.phase_since = Utc::now();
            }
        }
    }
}

impl Drop for AnsweringTurn {
    fn drop(&mut self) {
        let mut slots = self.board.slots.lock().unwrap();
        if let Some(slot) = slots.get_mut(&self.key) {
            slot.turns = slot.turns.saturating_sub(1);
            if slot.turns == 0 {
                slots.remove(&self.key);
            }
        }
        drop(slots);
        self.board.turned.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_listed_while_it_runs_and_gone_when_it_ends() {
        let board = Answering::new();
        let turn = board.begin("chan_a", "principal:local:ada");
        assert_eq!(board.list()[0].phase, AnsweringPhase::Thinking);
        turn.phase(AnsweringPhase::Working);
        let listed = board.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].channel, "chan_a");
        assert_eq!(listed[0].phase, AnsweringPhase::Working);
        assert_eq!(board.local(), listed);
        drop(turn);
        assert!(board.list().is_empty());
    }

    #[test]
    fn what_another_computer_said_is_listed_but_is_not_a_local_turn() {
        let board = Answering::new();
        let since = Utc::now();
        board.heard(
            "chan_a",
            "principal:hub:1",
            Some(AnsweringPhase::Writing),
            since,
        );
        assert_eq!(board.list()[0].phase, AnsweringPhase::Writing);
        assert_eq!(board.list()[0].since, since);
        assert!(board.local().is_empty());
        board.heard("chan_a", "principal:hub:1", None, since);
        assert!(board.list().is_empty());
    }

    #[test]
    fn what_was_heard_lapses_without_a_repeat() {
        let board = Answering::new();
        board.heard(
            "chan_a",
            "principal:hub:1",
            Some(AnsweringPhase::Thinking),
            Utc::now(),
        );
        board
            .slots
            .lock()
            .unwrap()
            .values_mut()
            .for_each(|slot| slot.heard_until = Some(Instant::now()));
        assert!(board.list().is_empty());
    }

    #[test]
    fn another_computer_cannot_overwrite_a_turn_running_here() {
        let board = Answering::new();
        let _turn = board.begin("chan_a", "principal:local:ada");
        board.heard("chan_a", "principal:local:ada", None, Utc::now());
        board.heard(
            "chan_a",
            "principal:local:ada",
            Some(AnsweringPhase::Writing),
            Utc::now(),
        );
        assert_eq!(board.list()[0].phase, AnsweringPhase::Thinking);
    }

    #[test]
    fn writing_says_when_the_peko_began_to_write() {
        let board = Answering::new();
        let turn = board.begin("chan_a", "principal:local:ada");
        assert!(board.writing().is_empty());
        turn.phase(AnsweringPhase::Writing);
        let first = board.writing();
        assert_eq!(first.len(), 1);
        // The same phase again keeps its start.
        turn.phase(AnsweringPhase::Writing);
        assert_eq!(board.writing()[0].started, first[0].started);
        turn.phase(AnsweringPhase::Working);
        assert!(board.writing().is_empty());
    }

    #[test]
    fn a_persons_windows_merge_and_only_the_last_one_ends_it() {
        let board = Answering::new();
        assert!(board.local_typing("w1", "user:hub:p", "chan_a", 1, true));
        assert!(board.local_typing("w2", "user:hub:p", "chan_a", 1, true));
        let typing = board.local_people_typing();
        assert_eq!(typing.len(), 1);
        let started = typing[0].started;
        assert!(board.local_typing("w1", "user:hub:p", "chan_a", 2, false));
        assert_eq!(board.local_people_typing()[0].started, started);
        assert!(board.local_typing("w2", "user:hub:p", "chan_a", 2, false));
        assert!(board.local_people_typing().is_empty());
    }

    #[test]
    fn an_older_word_from_a_source_changes_nothing() {
        let board = Answering::new();
        assert!(board.local_typing("w1", "user:hub:p", "chan_a", 5, false));
        assert!(!board.local_typing("w1", "user:hub:p", "chan_a", 4, true));
        assert!(!board.local_typing("w1", "user:hub:p", "chan_a", 5, true));
        assert!(board.local_people_typing().is_empty());
    }

    #[test]
    fn a_source_types_in_one_conversation_at_a_time() {
        let board = Answering::new();
        board.local_typing("w1", "user:hub:p", "chan_a", 1, true);
        board.local_typing("w1", "user:hub:p", "chan_b", 2, true);
        let typing = board.local_people_typing();
        assert_eq!(typing.len(), 1);
        assert_eq!(typing[0].channel, "chan_b");
        // A stop for another conversation leaves this one.
        board.local_typing("w1", "user:hub:p", "chan_a", 3, false);
        assert_eq!(board.local_people_typing().len(), 1);
    }

    #[test]
    fn a_quiet_source_lapses_and_turning_typing_off_stops_all() {
        let board = Answering::new();
        board.local_typing("w1", "user:hub:p", "chan_a", 1, true);
        board
            .people
            .lock()
            .unwrap()
            .local
            .values_mut()
            .for_each(|s| s.until = Instant::now());
        assert!(board.local_people_typing().is_empty());
        board.local_typing("w1", "user:hub:p", "chan_a", 2, true);
        board.local_typing("phone", "user:hub:p", "chan_b", 1, true);
        board.stop_local_typing(None);
        assert!(board.local_people_typing().is_empty());
        // The order marks are kept.
        assert!(!board.local_typing("w1", "user:hub:p", "chan_a", 2, true));
    }

    #[test]
    fn people_heard_from_computers_merge_and_order_by_statement() {
        let board = Answering::new();
        assert!(board.heard_typing("rt1", "chan_a", "user:hub:m", true, 10));
        assert!(board.heard_typing("rt2", "chan_a", "user:hub:m", true, 5));
        assert_eq!(board.people_typing().len(), 1);
        assert!(!board.heard_typing("rt1", "chan_a", "user:hub:m", false, 9));
        assert!(board.heard_typing("rt1", "chan_a", "user:hub:m", false, 11));
        assert_eq!(board.people_typing().len(), 1, "rt2 still says so");
        assert!(board.heard_typing("rt2", "chan_a", "user:hub:m", false, 6));
        assert!(board.people_typing().is_empty());
        // A late start cannot revive it.
        assert!(!board.heard_typing("rt2", "chan_a", "user:hub:m", true, 6));
        assert!(board.people_typing().is_empty());
    }
}
