//! ADR-151 D7: the pekos of a Peko folder whose person signed out are
//! paused. No turn starts and no scheduled job fires until they sign in
//! again; the engine still answers the app, so they can.
//!
//! One flag for the engine process: one engine serves one folder, and
//! the daemon sets it at boot from the folder (`tunnel::sign_in`) and
//! clears it when its person signs in.

use std::sync::atomic::{AtomicBool, Ordering};

static PAUSED: AtomicBool = AtomicBool::new(false);

/// What a turn asked for while paused is told.
pub const REFUSAL: &str =
    "[signed_out] This Peko folder's person is signed out: its pekos are paused until they sign in again";

/// Pause (or resume) this folder's pekos.
pub fn set(paused: bool) {
    PAUSED.store(paused, Ordering::SeqCst);
}

/// Whether this folder's pekos are paused.
#[must_use]
pub fn is() -> bool {
    PAUSED.load(Ordering::SeqCst)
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
