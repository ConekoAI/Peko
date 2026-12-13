//! ADR-151 D7: the pekos of a Peko folder whose person signed out are
//! paused. No turn starts and no scheduled job fires until they sign in
//! again; the engine still answers the app, so they can.
//!
//! One flag for the engine process: one engine serves one folder, and
//! the daemon sets it at boot from the folder (`tunnel::sign_in`) and
//! clears it when its person signs in.

#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(test))]
static PAUSED: AtomicBool = AtomicBool::new(false);

// Tests run many engines in one process, each on its own thread: one
// signing out must not pause the others.
#[cfg(test)]
thread_local! {
    static PAUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a turn asked for while paused is told.
pub const REFUSAL: &str =
    "[signed_out] This Peko folder's person is signed out: its pekos are paused until they sign in again";

/// Pause (or resume) this folder's pekos.
pub fn set(paused: bool) {
    #[cfg(not(test))]
    PAUSED.store(paused, Ordering::SeqCst);
    #[cfg(test)]
    PAUSED.with(|p| p.set(paused));
}

/// Whether this folder's pekos are paused.
#[must_use]
pub fn is() -> bool {
    #[cfg(not(test))]
    return PAUSED.load(Ordering::SeqCst);
    #[cfg(test)]
    PAUSED.with(std::cell::Cell::get)
}

/// Refuse to start a turn while paused.
///
/// # Errors
///
/// The folder's person is signed out.
pub fn check() -> anyhow::Result<()> {
    if is() {
        anyhow::bail!(REFUSAL);
    }
    Ok(())
}
