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

/// Whether `actor` is another peko of `me`'s owner hosted here, by
/// `same_actor` (the runtime's identity comparison, ADR-081 D1).
#[must_use]
pub fn is_mine(me: &str, actor: &str, same_actor: &dyn Fn(&str, &str) -> bool) -> bool {
    let Some(my_owner) = owner_of(me) else {
        return false;
    };
    owners().read().expect("owners").iter().any(|(id, owner)| {
        id != me
            && same_actor(owner, &my_owner)
            && same_actor(&format!("principal:local:{id}"), actor)
    })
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
