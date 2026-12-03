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

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How long an entry heard from another computer is kept after the last
/// statement about it (ADR-140 D3), so a lost `idle` does not leave a
/// peko answering forever.
pub const HEARD_FOR: Duration = Duration::from_secs(30);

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

/// The entries of one engine.
#[derive(Default)]
pub struct Answering {
    slots: Mutex<HashMap<Key, Slot>>,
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
            turns: 0,
            heard_until: None,
        });
        if slot.turns == 0 {
            slot.phase = AnsweringPhase::Thinking;
            slot.since = Utc::now();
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
                slots.insert(
                    key,
                    Slot {
                        phase,
                        since,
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
            slot.phase = phase;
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
}
