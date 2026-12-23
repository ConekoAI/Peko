//! Whose turn it is on a page (ADR-163 D5).
//!
//! A person and a peko cannot use one page at the same moment: a peko's
//! click between the person's press and release cancels theirs, and takes
//! the cursor out of the field they type in. So a peko's input waits
//! until the person has been still, and the person's cursor is put back
//! after it.
//!
//! What the person does is heard by a listener in a script context the
//! page can neither see nor call. It also hears what the engine sends;
//! those are expected, and left out.

use std::time::{Duration, Instant};

/// How long after the person's last click, key or scroll a peko waits.
pub const STILL: Duration = Duration::from_secs(3);

/// How long after the pointer last moved a peko waits: a hand moves
/// before it clicks, and watching with a hand on the mouse is not using
/// the page.
pub const POINTER_STILL: Duration = Duration::from_millis(400);

/// How long a peko waits for its turn before it is told the tab is in use.
pub const GIVE_UP: Duration = Duration::from_secs(20);

/// A button held longer than this without a move was let go somewhere the
/// page did not see.
const HELD_AT_MOST: Duration = Duration::from_secs(10);

/// How long an event the engine sent may take to be heard.
const HEARD_WITHIN: Duration = Duration::from_millis(500);

/// The binding the listener reports to, in the engine's own context only.
pub const BINDING: &str = "pekoHeard";

/// The script context the engine's page scripts run in.
pub const WORLD: &str = "peko";

/// Reports real input: pressed, released, a key, a scroll, a move (at
/// most every 50 ms, and only when the pointer is somewhere else, since
/// a browser repeats the last move when a page changes under it).
pub const LISTEN_JS: &str = r#"(() => {
  if (globalThis.__pekoListens) return;
  globalThis.__pekoListens = true;
  let at = 0, x = NaN, y = NaN;
  const tell = kind => { try { pekoHeard(kind); } catch (_) {} };
  const options = { capture: true, passive: true };
  for (const kind of ['mousedown', 'mouseup', 'keydown', 'wheel', 'touchstart'])
    addEventListener(kind, e => { if (e.isTrusted) tell(kind); }, options);
  addEventListener('mousemove', e => {
    if (!e.isTrusted || (e.screenX === x && e.screenY === y)) return;
    x = e.screenX; y = e.screenY;
    if (e.timeStamp - at < 50) return;
    at = e.timeStamp;
    tell('mousemove');
  }, options);
})()"#;

/// Before the engine's input: remember where the person's cursor is, and
/// for a key put the peko's own cursor back first.
pub const CURSOR_BEFORE_JS: &str = r#"(key) => {
  const now = document.activeElement;
  globalThis.__pekoWas = now && now !== document.body ? now : null;
  const mine = globalThis.__pekoMine;
  if (key && mine && mine.isConnected && mine !== now) mine.focus({ preventScroll: true });
  const range = getSelection();
  globalThis.__pekoRange = now && now.isContentEditable && range.rangeCount ? range.getRangeAt(0).cloneRange() : null;
}"#;

/// After it: remember the peko's cursor and give the person theirs back.
pub const CURSOR_AFTER_JS: &str = r#"(give_back) => {
  const now = document.activeElement;
  const was = globalThis.__pekoWas, range = globalThis.__pekoRange;
  globalThis.__pekoMine = now && now !== document.body ? now : null;
  globalThis.__pekoWas = globalThis.__pekoRange = null;
  if (!give_back || !was || !was.isConnected || was === now) return;
  was.focus({ preventScroll: true });
  if (range) { const s = getSelection(); s.removeAllRanges(); s.addRange(range); }
}"#;

/// Something done with a hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Down,
    Up,
    Key,
    Wheel,
    Move,
}

impl Input {
    /// What the listener calls it.
    pub fn from_heard(kind: &str) -> Option<Self> {
        Some(match kind {
            "mousedown" | "touchstart" => Self::Down,
            "mouseup" => Self::Up,
            "keydown" => Self::Key,
            "wheel" => Self::Wheel,
            "mousemove" => Self::Move,
            _ => return None,
        })
    }
}

/// The person's hand on one tab, told apart from the engine's.
#[derive(Debug, Default)]
pub struct Hand {
    /// Their last click, key or scroll.
    used: Option<Instant>,
    /// Their pointer's last move.
    moved: Option<Instant>,
    /// When they pressed a button they still hold.
    down: Option<Instant>,
    /// The engine's last input.
    own: Option<Instant>,
    /// What the engine sent and has not heard yet.
    expected: Vec<(Input, Instant)>,
}

impl Hand {
    /// The person may be in the middle of something the engine did not
    /// hear, because it starts listening only now.
    pub fn just_met(now: Instant) -> Self {
        Self {
            used: Some(now),
            ..Self::default()
        }
    }

    /// The engine is about to send `input`.
    pub fn expect(&mut self, input: Input, now: Instant) {
        self.expected.push((input, now + HEARD_WITHIN));
        if input != Input::Move {
            self.own = Some(now);
        }
    }

    /// The page got `input`. Returns whether it was the person's.
    pub fn heard(&mut self, input: Input, now: Instant) -> bool {
        self.expected.retain(|(_, until)| *until >= now);
        if let Some(at) = self.expected.iter().position(|(kind, _)| *kind == input) {
            self.expected.remove(at);
            return false;
        }
        match input {
            Input::Move => {
                self.moved = Some(now);
                // Dragging: the button is still held.
                if self.down.is_some() {
                    self.down = Some(now);
                }
            }
            Input::Down => {
                self.used = Some(now);
                self.down = Some(now);
            }
            Input::Up => {
                self.used = Some(now);
                self.down = None;
            }
            Input::Key | Input::Wheel => self.used = Some(now),
        }
        true
    }

    /// How much longer the engine's input has to wait, if at all.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let left = |since: Option<Instant>, still: Duration| {
            since
                .map(|at| (at + still).saturating_duration_since(now))
                .filter(|left| !left.is_zero())
        };
        [
            left(self.down, HELD_AT_MOST),
            left(self.used, STILL),
            left(self.moved, POINTER_STILL),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    /// Whether the person used the page after the engine last did: what
    /// happens on it now is theirs.
    pub fn person_was_last(&self) -> bool {
        self.used
            .is_some_and(|at| self.own.is_none_or(|own| at > own))
    }

    /// Whether the person has used this tab at all.
    pub fn ever_used(&self) -> bool {
        self.used.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_peko_waits_until_the_person_is_still() {
        let start = Instant::now();
        let mut hand = Hand::default();
        assert_eq!(hand.wait(start), None);

        assert!(hand.heard(Input::Key, start));
        assert_eq!(hand.wait(start + MS(1_000)), Some(MS(2_000)));
        assert_eq!(hand.wait(start + STILL), None);

        // A moving pointer holds it back only until it stops.
        let moved = start + MS(5_000);
        assert!(hand.heard(Input::Move, moved));
        assert_eq!(hand.wait(moved + MS(100)), Some(MS(300)));
        assert_eq!(hand.wait(moved + POINTER_STILL), None);

        // A button held down holds it back, a lost release does not for ever.
        let pressed = start + MS(10_000);
        hand.heard(Input::Down, pressed);
        assert!(hand.wait(pressed + MS(5_000)).is_some());
        assert_eq!(hand.wait(pressed + HELD_AT_MOST), None);
    }

    #[test]
    fn what_the_engine_sent_is_not_the_persons() {
        let start = Instant::now();
        let mut hand = Hand::default();
        for input in [Input::Move, Input::Down, Input::Up] {
            hand.expect(input, start);
        }
        // Both press at once: one of the two is the person's.
        assert!(!hand.heard(Input::Down, start + MS(5)));
        assert!(hand.heard(Input::Down, start + MS(6)));
        assert!(hand.wait(start + MS(6)).is_some());
        assert!(hand.person_was_last());

        // Something sent that no page heard is not held against a click
        // the person makes later.
        let later = start + MS(5_000);
        assert!(hand.heard(Input::Up, later));
        hand.expect(Input::Key, later + MS(100));
        assert!(!hand.person_was_last(), "the engine acted since");
        assert!(hand.ever_used());
    }
}
