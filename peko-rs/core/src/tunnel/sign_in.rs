//! ADR-151: a Peko folder belongs to one person, and signing in adds the
//! computer to their devices.
//!
//! Signing in is one flow the engine runs for the app (IPC
//! `account_sign_in`, `account_sign_in_code`, `account_sign_in_cancel`):
//! the token proves the account, the folder decides whether that account
//! may sign in here (D1, D5), the computer registers with PekoHub, and
//! the sign-in ends only once the computer is on the account's device
//! list, as its first device or with a code from one already on it (D2).
//! Until then nothing is kept: a sign-in that stops there is undone.
//!
//! A folder whose person signed out keeps a mark (`runtime/signed_out.json`)
//! and boots with its pekos paused (D7, `principal::paused`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::common::paths::PathResolver;

/// The vault slot that holds the folder's PekoHub sign-in (the app reads
/// it from here; only the engine writes it, D1).
pub const TOKEN_NAMESPACE: &str = "provider:pekohub";
/// The slot's name.
pub const TOKEN_NAME: &str = "default";

/// The folder's signed-out mark.
fn signed_out_path(resolver: &PathResolver) -> PathBuf {
    resolver.runtime_dir().join("signed_out.json")
}

/// What the mark holds.
#[derive(Debug, Serialize, Deserialize)]
struct SignedOut {
    /// The account the folder belongs to, `user:hub:<id>`.
    account: String,
    /// When they signed out.
    at: String,
}

/// Whether this folder's person signed out (D7).
#[must_use]
pub fn is_signed_out(resolver: &PathResolver) -> bool {
    signed_out_path(resolver).exists()
}

/// Mark this folder's person as signed out.
///
/// # Errors
///
/// The mark could not be written.
pub fn mark_signed_out(resolver: &PathResolver, account: &str) -> Result<()> {
    let path = signed_out_path(resolver);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mark = SignedOut {
        account: format!("user:hub:{account}"),
        at: chrono::Utc::now().to_rfc3339(),
    };
    std::fs::write(&path, serde_json::to_vec_pretty(&mark)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// Clear the mark: the person signed in again.
///
/// # Errors
///
/// The mark exists and could not be removed.
pub fn clear_signed_out(resolver: &PathResolver) -> Result<()> {
    match std::fs::remove_file(signed_out_path(resolver)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

// ── A computer PekoHub forgot (ADR-152 D8) ─────────────────────────────

/// The mark of a computer PekoHub no longer knows.
fn removed_path(resolver: &PathResolver) -> PathBuf {
    resolver.runtime_dir().join("removed.json")
}

/// How this computer learned PekoHub forgot it (ADR-152 D8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    /// `forgotten`: removed on PekoHub's website, still one of the
    /// person's devices (signing in again needs only the browser).
    /// `off_list`: another device took it off the list (signing in again
    /// asks the devices). `not_on_list` (ADR-151 §9): signed in, it found
    /// itself not on the account's devices. Each signs the folder out.
    pub how: String,
    /// RFC 3339.
    pub at: String,
}

/// What the mark says, when there is one.
#[must_use]
pub fn removed(resolver: &PathResolver) -> Option<Removed> {
    let text = std::fs::read_to_string(removed_path(resolver)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Mark this computer as forgotten by PekoHub, once.
///
/// # Errors
///
/// The mark could not be written.
pub fn mark_removed(resolver: &PathResolver, how: &str) -> Result<()> {
    if removed(resolver).is_some() {
        return Ok(());
    }
    let path = removed_path(resolver);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mark = Removed {
        how: how.to_string(),
        at: chrono::Utc::now().to_rfc3339(),
    };
    std::fs::write(&path, serde_json::to_vec_pretty(&mark)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// Clear the mark: the computer signed in again, or was removed here.
///
/// # Errors
///
/// The mark exists and could not be removed.
pub fn clear_removed(resolver: &PathResolver) -> Result<()> {
    match std::fs::remove_file(removed_path(resolver)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Whether a tunnel error is PekoHub refusing this computer as unknown.
#[must_use]
pub fn is_unknown_runtime(error: &str) -> bool {
    error.contains("unknown runtime")
}

/// The account a PekoHub token signs in as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubAccount {
    /// The account's UUID.
    pub id: String,
    /// Its handle (`miz`), when PekoHub gives one.
    pub handle: Option<String>,
}

impl HubAccount {
    /// How a sentence names it: `@miz`, else "this account".
    #[must_use]
    pub fn shown(&self) -> String {
        self.handle
            .as_deref()
            .map_or_else(|| "this account".to_string(), |h| format!("@{h}"))
    }
}

/// Ask PekoHub at `origin` whom `token` signs in as.
///
/// # Errors
///
/// PekoHub refused the token or answered without an account.
pub async fn account_of(origin: &str, token: &str) -> Result<HubAccount> {
    let me = reqwest::Client::new()
        .get(format!("{origin}/v1/auth/me"))
        .bearer_auth(token)
        .send()
        .await?;
    anyhow::ensure!(
        me.status().is_success(),
        "PekoHub did not take the sign-in: HTTP {}",
        me.status()
    );
    let me: serde_json::Value = me.json().await?;
    let id = me
        .get("id")
        .and_then(|v| v.as_str())
        .context("PekoHub returned no account ID")?
        .to_string();
    uuid::Uuid::parse_str(&id).context("PekoHub account IDs are UUIDs")?;
    let handle = me
        .get("namespace")
        .and_then(|v| v.as_str())
        .filter(|h| !h.trim().is_empty())
        .map(str::to_owned);
    Ok(HubAccount { id, handle })
}

/// Where a sign-in stands (D2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInState {
    /// Done: the computer is on the account's list and the folder is
    /// the account's.
    SignedIn,
    /// Registered, waiting for a code from a device already on the list.
    NeedsCode,
    /// ADR-151 §8 R2: the account's devices start over with this computer
    /// as the first, on `due_at` (RFC 3339), unless one of them stops it.
    /// The computer is not signed in until then.
    StartingOver { due_at: String },
    /// ADR-153: registered, waiting for a device already on the list to
    /// approve this computer by the number it shows.
    NeedsApproval {
        /// The number to enter on another device; `None` once `ended`.
        number: Option<String>,
        /// The account's devices that can approve: name and kind.
        devices: Vec<(String, String)>,
        /// The ask is over, and why.
        ended: Option<String>,
    },
    /// The folder is local and has pekos: the person decides first
    /// whether they come along (D5).
    NeedsDecision {
        /// How many pekos the folder has.
        pekos: u32,
    },
}

/// A sign-in's answer to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInAnswer {
    /// Where it stands.
    pub state: SignInState,
    /// The account signing in.
    pub account: HubAccount,
    /// The folder's pekos were paused: the engine should start again.
    pub restart: bool,
}

/// What this folder lets a sign-in do, before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// Go on.
    Proceed,
    /// Ask whether the folder's pekos come along (D5).
    Ask {
        /// How many pekos the folder has.
        pekos: u32,
    },
    /// The folder is another account's (D1): the sentence says whose.
    Refuse(String),
}

/// Whether `account` may sign in on a folder that belongs to `linked`
/// (its account's ID, `None` when the folder is local, with
/// `linked_handle` its handle as this folder last knew it) and holds
/// `pekos` pekos. `bring` is the person's answer to D5's question.
#[must_use]
pub fn admit(
    linked: Option<&str>,
    linked_handle: Option<&str>,
    account: &HubAccount,
    pekos: u32,
    bring: bool,
) -> Admission {
    match linked {
        Some(linked) if linked != account.id => {
            let owner = linked_handle.filter(|h| !h.trim().is_empty()).map_or_else(
                || "another PekoHub account".to_string(),
                |h| format!("@{h}"),
            );
            Admission::Refuse(format!(
                "[other_account] This place belongs to {owner}. Sign in as {owner} here, \
                 or log out in Peko Desktop and log in as {}.",
                account.shown()
            ))
        }
        Some(_) => Admission::Proceed,
        None if pekos > 0 && !bring => Admission::Ask { pekos },
        None => Admission::Proceed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn miz() -> HubAccount {
        HubAccount {
            id: "acct-miz".into(),
            handle: Some("miz".into()),
        }
    }

    #[test]
    fn a_forgotten_computer_is_marked_once() {
        let dir = tempfile::tempdir().unwrap();
        let resolver = PathResolver::with_dirs(
            dir.path().to_path_buf(),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        assert_eq!(removed(&resolver), None);
        mark_removed(&resolver, "forgotten").unwrap();
        mark_removed(&resolver, "off_list").unwrap();
        assert_eq!(
            removed(&resolver).unwrap().how,
            "forgotten",
            "the first word stands"
        );
        clear_removed(&resolver).unwrap();
        clear_removed(&resolver).unwrap();
        assert_eq!(removed(&resolver), None);
        assert!(is_unknown_runtime(
            "PekoHub rejected connection: unknown runtime"
        ));
        assert!(!is_unknown_runtime(
            "PekoHub rejected connection: account suspended"
        ));
    }

    #[test]
    fn a_folder_takes_only_its_own_account() {
        let said = match admit(Some("acct-rlsn"), Some("rlsn"), &miz(), 2, true) {
            Admission::Refuse(said) => said,
            other => panic!("{other:?}"),
        };
        assert!(said.starts_with("[other_account]"), "{said}");
        assert!(said.contains("belongs to @rlsn"), "{said}");
        assert!(said.contains("log in as @miz"), "{said}");
        assert_eq!(
            admit(Some("acct-miz"), Some("miz"), &miz(), 2, false),
            Admission::Proceed
        );
    }

    #[test]
    fn a_local_folder_with_pekos_asks_first() {
        assert_eq!(
            admit(None, None, &miz(), 3, false),
            Admission::Ask { pekos: 3 }
        );
        assert_eq!(admit(None, None, &miz(), 3, true), Admission::Proceed);
        assert_eq!(admit(None, None, &miz(), 0, false), Admission::Proceed);
    }

    #[test]
    fn the_signed_out_mark_comes_and_goes() {
        let dir = tempfile::tempdir().unwrap();
        let resolver = PathResolver::with_dirs(
            dir.path().to_path_buf(),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        assert!(!is_signed_out(&resolver));
        mark_signed_out(&resolver, "acct-miz").unwrap();
        assert!(is_signed_out(&resolver));
        clear_signed_out(&resolver).unwrap();
        clear_signed_out(&resolver).unwrap();
        assert!(!is_signed_out(&resolver));
    }
}
