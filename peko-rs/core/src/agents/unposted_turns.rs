//! Conversation turns whose final text is posted nowhere.
//!
//! In a group, a turn another peko's post started posts only what it sends
//! with `ChannelSend`. The subagent executor marks the session while such
//! a run is live; the dispatcher reads the mark into each call's
//! [`peko_tools_core::ToolContext`], so a tool can say what will be posted.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

static UNPOSTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

/// Marks a session until dropped.
pub struct UnpostedTurn(String);

impl UnpostedTurn {
    #[must_use]
    pub fn begin(session: &str) -> Self {
        UNPOSTED
            .lock()
            .expect("unposted turns mutex")
            .insert(session.to_string());
        Self(session.to_string())
    }
}

impl Drop for UnpostedTurn {
    fn drop(&mut self) {
        UNPOSTED
            .lock()
            .expect("unposted turns mutex")
            .remove(&self.0);
    }
}

/// Whether the run in `session` posts its final text nowhere.
#[must_use]
pub fn is_unposted(session: &str) -> bool {
    UNPOSTED
        .lock()
        .expect("unposted turns mutex")
        .contains(session)
}
