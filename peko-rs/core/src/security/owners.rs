//! Which pekos this runtime hosts and who owns each (ADR-134 `[mine]`,
//! `@everyone`): filled where the principal manager loads or changes a
//! peko, read where a column or an address needs "the owner's other
//! pekos".

use std::collections::HashMap;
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
}

/// The owner of the peko `principal`, as an address.
#[must_use]
pub fn owner_of(principal: &str) -> Option<String> {
    owners().read().expect("owners").get(principal).cloned()
}

/// A peko on another computer, as the directory last described it.
#[derive(Debug, Clone)]
struct Remote {
    owner: String,
    runtime: String,
}

fn remotes() -> &'static RwLock<HashMap<String, Remote>> {
    static REMOTES: OnceLock<RwLock<HashMap<String, Remote>>> = OnceLock::new();
    REMOTES.get_or_init(Default::default)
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
    remotes().write().expect("remotes").insert(
        hub_id.to_string(),
        Remote {
            owner: owner.canonical_address(),
            runtime: runtime.to_string(),
        },
    );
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
