//! A peko writing its answer in a community (ADR-161 D5).
//!
//! While a claimed community turn writes the text it will post, the
//! hosting computer tells PekoHub `community_typing` on its tunnel: at
//! once, every five seconds while it writes, and `false` when it stops or
//! the turn ends. Only a PekoHub that said in `tunnel_ready` that it takes
//! the message is sent it. It claims, answers and extends nothing; PekoHub
//! forgets it 15 seconds after the last word.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::RwLock;
use tracing::debug;

use super::{TunnelHandle, TunnelMessage};

/// Whether the PekoHub this computer is connected to takes it.
static HUB_TAKES_IT: AtomicBool = AtomicBool::new(false);

/// Refreshed this often while the peko writes.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// The PekoHub connection said whether it takes `community_typing`.
pub(crate) fn set_hub_takes_it(takes: bool) {
    HUB_TAKES_IT.store(takes, Ordering::Relaxed);
}

/// Tells PekoHub what one claimed turn is doing. Dropping it ends it.
pub(crate) struct CommunityTyping {
    tunnel: Arc<RwLock<Option<TunnelHandle>>>,
    community_id: String,
    peko_id: String,
    message_id: String,
    /// When `true` was last sent, while it holds.
    sent: Option<Instant>,
    /// Whether PekoHub takes it (a fixed answer in tests).
    hub_takes_it: fn() -> bool,
}

fn hub_takes_it() -> bool {
    HUB_TAKES_IT.load(Ordering::Relaxed)
}

impl CommunityTyping {
    pub(crate) fn new(
        tunnel: Arc<RwLock<Option<TunnelHandle>>>,
        community_id: String,
        peko_id: String,
        message_id: String,
    ) -> Self {
        Self {
            tunnel,
            community_id,
            peko_id,
            message_id,
            sent: None,
            hub_takes_it,
        }
    }

    /// The turn is writing its answer now, or not.
    pub(crate) fn writing(&mut self, writing: bool) {
        match (writing, self.sent) {
            (true, Some(at)) if at.elapsed() < REFRESH_EVERY => {}
            (true, _) => {
                if self.send(true) {
                    self.sent = Some(Instant::now());
                }
            }
            (false, Some(_)) => {
                self.sent = None;
                self.send(false);
            }
            (false, None) => {}
        }
    }

    /// Best effort, never waiting: no tunnel or a busy one drops it.
    fn send(&self, typing: bool) -> bool {
        if !(self.hub_takes_it)() {
            return false;
        }
        let Ok(slot) = self.tunnel.try_read() else {
            return false;
        };
        let Some(handle) = slot.as_ref() else {
            return false;
        };
        let msg = TunnelMessage::CommunityTyping {
            community_id: self.community_id.clone(),
            peko_id: self.peko_id.clone(),
            message_id: self.message_id.clone(),
            typing,
        };
        match handle.send(msg) {
            Ok(()) => true,
            Err(e) => {
                debug!("community typing not sent: {e}");
                false
            }
        }
    }
}

impl Drop for CommunityTyping {
    fn drop(&mut self) {
        self.writing(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig() -> (CommunityTyping, tokio::sync::mpsc::Receiver<TunnelMessage>) {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let slot = Arc::new(RwLock::new(Some(TunnelHandle::new(tx))));
        let mut typing = CommunityTyping::new(slot, "c".into(), "p".into(), "m".into());
        typing.hub_takes_it = || true;
        (typing, rx)
    }

    fn said(rx: &mut tokio::sync::mpsc::Receiver<TunnelMessage>) -> Vec<bool> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let TunnelMessage::CommunityTyping { typing, .. } = msg {
                out.push(typing);
            }
        }
        out
    }

    #[test]
    fn it_is_told_once_then_refreshed_and_ended() {
        let (mut typing, mut rx) = rig();
        typing.writing(false);
        typing.writing(true);
        typing.writing(true);
        assert_eq!(said(&mut rx), vec![true]);
        typing.sent = Instant::now().checked_sub(REFRESH_EVERY);
        typing.writing(true);
        assert_eq!(said(&mut rx), vec![true]);
        drop(typing);
        assert_eq!(said(&mut rx), vec![false]);
    }

    #[test]
    fn a_pekohub_that_does_not_take_it_is_sent_nothing() {
        let (mut typing, mut rx) = rig();
        typing.hub_takes_it = || false;
        typing.writing(true);
        drop(typing);
        assert!(said(&mut rx).is_empty());
    }
}
