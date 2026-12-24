//! Which pekos this runtime hosts and who owns each (ADR-134 `[mine]`,
//! `@everyone`): filled where the principal manager loads or changes a
//! peko, read where a column or an address needs "the owner's other
//! pekos".

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use peko_subject::ActorRef;

fn owners() -> &'static RwLock<HashMap<String, String>> {
    static OWNERS: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    OWNERS.get_or_init(Default::default)
}

/// Record that the peko `principal` (local id) is owned by `owner`.
pub fn register(principal: &str, owner: &ActorRef) {
    owners()
        .write()
        .expect("owners")
        .insert(principal.to_string(), owner.canonical_address());
}

/// Forget a peko that was removed.
pub fn forget(principal: &str) {
    owners().write().expect("owners").remove(principal);
    homes()
        .write()
        .expect("homes")
        .retain(|_, id| id != principal);
}

/// Which peko each workspace is, by its folder as the disk has it.
fn homes() -> &'static RwLock<HashMap<PathBuf, String>> {
    static HOMES: OnceLock<RwLock<HashMap<PathBuf, String>>> = OnceLock::new();
    HOMES.get_or_init(Default::default)
}

/// Record that `workspace` is the peko `principal`'s, so its `ACCESS.toml`
/// is read as that peko's.
pub fn settle(principal: &str, workspace: &Path) {
    homes()
        .write()
        .expect("homes")
        .insert(super::floor::resolve(workspace), principal.to_string());
}

/// The peko whose workspace is `workspace`.
#[must_use]
pub fn peko_at(workspace: &Path) -> Option<String> {
    homes()
        .read()
        .expect("homes")
        .get(&super::floor::resolve(workspace))
        .cloned()
}

/// The owner of the peko `principal`, as an address.
#[must_use]
pub fn owner_of(principal: &str) -> Option<String> {
    owners().read().expect("owners").get(principal).cloned()
}

/// A peko on another computer, as the directory last described it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Remote {
    owner: String,
    runtime: String,
}

fn remotes() -> &'static RwLock<HashMap<String, Remote>> {
    static REMOTES: OnceLock<RwLock<HashMap<String, Remote>>> = OnceLock::new();
    REMOTES.get_or_init(Default::default)
}

/// Where the remote table is kept between starts (`<runtime>/remote_owners.json`).
fn remote_store() -> &'static OnceLock<PathBuf> {
    static STORE: OnceLock<PathBuf> = OnceLock::new();
    &STORE
}

/// Keep the remote table at `path`, and load what it holds: after a
/// restart, the owner's pekos on other computers count as theirs before
/// the directory is asked again. Entries the directory has given since
/// start win over the file's.
pub fn set_remote_store(path: PathBuf) {
    if remote_store().set(path.clone()).is_err() {
        return;
    }
    merge_saved(&mut remotes().write().expect("remotes"), read_saved(&path));
}

fn read_saved(path: &std::path::Path) -> HashMap<String, Remote> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&text).unwrap_or_else(|_| {
        tracing::warn!(path = %path.display(), "remote owners file unreadable; starting empty");
        HashMap::new()
    })
}

fn merge_saved(table: &mut HashMap<String, Remote>, saved: HashMap<String, Remote>) {
    for (hub_id, remote) in saved {
        table.entry(hub_id).or_insert(remote);
    }
}

fn write_saved(path: &std::path::Path, table: &HashMap<String, Remote>) {
    let Ok(text) = serde_json::to_string_pretty(table) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)) {
        tracing::warn!(path = %path.display(), "could not keep remote owners: {e}");
    }
}

fn save_remotes(table: &HashMap<String, Remote>) {
    if let Some(path) = remote_store().get() {
        write_saved(path, table);
    }
}

/// Whether `runtime` is an approved computer of `account` (ADR-109).
type ApprovedCheck = dyn Fn(&str, &str) -> bool + Send + Sync;

fn approved() -> &'static OnceLock<Box<ApprovedCheck>> {
    static APPROVED: OnceLock<Box<ApprovedCheck>> = OnceLock::new();
    &APPROVED
}

/// Install how to ask whether a runtime is one of an account's approved
/// computers (the principal manager's `OwnComputers`).
pub fn set_approved_check(check: Box<ApprovedCheck>) {
    let _ = approved().set(check);
}

/// Record what the directory said of the peko `hub_id`: who owns it, and
/// the runtime its online copy is linked to.
pub fn note_remote(hub_id: &str, owner: &ActorRef, runtime: &str) {
    let remote = Remote {
        owner: owner.canonical_address(),
        runtime: runtime.to_string(),
    };
    let mut table = remotes().write().expect("remotes");
    if table.get(hub_id) != Some(&remote) {
        table.insert(hub_id.to_string(), remote);
        save_remotes(&table);
    }
}

/// Whether `actor` is another peko of `me`'s owner: hosted here, or on
/// another computer of the owner's that this one approved (ADR-109), by
/// `same_actor` (the runtime's identity comparison, ADR-081 D1).
#[must_use]
pub fn is_mine(me: &str, actor: &str, same_actor: &dyn Fn(&str, &str) -> bool) -> bool {
    let Some(my_owner) = owner_of(me) else {
        return false;
    };
    let local = owners().read().expect("owners").iter().any(|(id, owner)| {
        id != me
            && same_actor(owner, &my_owner)
            && same_actor(&format!("principal:local:{id}"), actor)
    });
    if local {
        return true;
    }
    let Some(hub_id) = actor.strip_prefix("principal:hub:") else {
        return false;
    };
    let Some(remote) = remotes().read().expect("remotes").get(hub_id).cloned() else {
        return false;
    };
    // The account comes from the remote peko's owner, once the runtime's
    // identity comparison says that owner is ours (a local owner linked to
    // the account counts).
    let Some(account) = remote.owner.strip_prefix("user:hub:") else {
        return false;
    };
    same_actor(&remote.owner, &my_owner)
        && approved()
            .get()
            .is_some_and(|check| check(account, &remote.runtime))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The remote table survives a restart; what the directory said since
    /// start wins over the file.
    #[test]
    fn the_remote_table_is_kept_between_starts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote_owners.json");
        let remote = |owner: &str, runtime: &str| Remote {
            owner: owner.into(),
            runtime: runtime.into(),
        };
        let mut before = HashMap::new();
        before.insert("ada".to_string(), remote("user:hub:me", "did:key:zLaptop"));
        before.insert("bo".to_string(), remote("user:hub:me", "did:key:zOld"));
        write_saved(&path, &before);

        let mut table = HashMap::new();
        table.insert("bo".to_string(), remote("user:hub:me", "did:key:zNew"));
        merge_saved(&mut table, read_saved(&path));
        assert_eq!(table["ada"].runtime, "did:key:zLaptop");
        assert_eq!(table["bo"].runtime, "did:key:zNew", "a fresh answer wins");

        std::fs::write(&path, "not json").unwrap();
        assert!(read_saved(&path).is_empty());
        assert!(read_saved(&dir.path().join("missing.json")).is_empty());
    }

    #[test]
    fn mine_is_the_same_owners_other_pekos() {
        let owner = ActorRef::User("local".into());
        register("prin_t_desk", &owner);
        register("prin_t_helper", &owner);
        register("prin_t_stranger", &ActorRef::User("hub:someone".into()));
        let same = |a: &str, b: &str| a == b;
        assert!(is_mine(
            "prin_t_desk",
            "principal:local:prin_t_helper",
            &same
        ));
        assert!(
            !is_mine("prin_t_desk", "principal:local:prin_t_desk", &same),
            "not itself"
        );
        assert!(!is_mine(
            "prin_t_desk",
            "principal:local:prin_t_stranger",
            &same
        ));
        forget("prin_t_helper");
        assert!(!is_mine(
            "prin_t_desk",
            "principal:local:prin_t_helper",
            &same
        ));
    }
}
