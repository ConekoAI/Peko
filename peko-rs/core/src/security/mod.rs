//! The trust floor and acting-for stamps (ADR-078).
//!
//! - [`stamps`] decides whom each run acts for, and at what trust.
//! - [`floor`] is the fixed floor every call passes: the shell and plans
//!   are the owner's, the runtime's own state is, and protected files are
//!   owner-only.
//! - [`access`] reads the owner's `ACCESS.toml`: what visitors reach (ADR-113).
//! - [`proposals`] files a non-owner's protected write for the owner.
//! - [`memory_gate`] holds back `MEMORY.md` and `CONVENTIONS.md` writes a
//!   scheduled owner run cannot source to the owner (ADR-080 D4, D8).
//! - [`policy`] reads the owner's `POLICY.md`.
//! - [`judge`] decides which calls a separate reviewer sees, and how.
//! - [`ledger`] is the per-principal tool ledger (ADR-079).
//!
//! The module never imports `principal/`, so `agents/` can depend on it;
//! the principal layer supplies trust through [`stamps::TrustSource`].

pub mod access;
mod access_compare;
pub mod access_edit;
mod access_give;
pub mod computers;
pub mod device_list;
pub mod floor;
pub mod identity_code;
pub mod join;
pub mod judge;
pub mod ledger;
pub mod matrix;
pub mod memory_gate;
pub mod owners;
pub mod path_rows;
pub mod peko_keys;
pub mod policy;
pub mod proposals;
pub mod recovery_key;
pub mod stamps;

pub use stamps::{
    compartment_of, err_out_of_reach, may_reach, trust_for, visible_metas, Driver, Stamps,
    TrustSource,
};

/// This runtime's identity comparison (ADR-081 D1): the actor registry
/// behind `port`, or canonical addresses when there is none.
#[must_use]
pub fn actor_keys(
    port: Option<&dyn peko_channel::ChannelPort>,
) -> Box<dyn peko_subject::ActorKeys + '_> {
    match port {
        Some(port) => Box::new(peko_channel::PortKeys(port)),
        None => Box::new(peko_subject::CanonicalKeys),
    }
}

/// [`actor_keys`] over a shared port.
#[must_use]
pub fn shared_actor_keys(
    port: Option<std::sync::Arc<dyn peko_channel::ChannelPort>>,
) -> Box<dyn peko_subject::ActorKeys> {
    struct SharedPortKeys(std::sync::Arc<dyn peko_channel::ChannelPort>);
    impl peko_subject::ActorKeys for SharedPortKeys {
        fn key_of(&self, subject: &peko_subject::ActorRef) -> peko_subject::ActorKey {
            self.0.key_of(subject)
        }
    }
    match port {
        Some(port) => Box::new(SharedPortKeys(port)),
        None => Box::new(peko_subject::CanonicalKeys),
    }
}

/// Whether two addresses are one actor's, as `keys` knows them.
#[must_use]
pub fn same_address(keys: &dyn peko_subject::ActorKeys, a: &str, b: &str) -> bool {
    use peko_subject::ActorRef;
    a == b
        || match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => keys.same_actor(&a, &b),
            _ => false,
        }
}

/// The state file a store that lives in memory is opened from, and where
/// it is saved. When the file is there but cannot be opened, the store
/// starts empty and is saved nowhere (`None`) until the engine starts
/// again, so the file is not replaced by less than it holds.
pub(crate) fn open_state<T: serde::de::DeserializeOwned + Default>(
    path: Option<std::path::PathBuf>,
) -> (Option<std::path::PathBuf>, T) {
    let Some(path) = path else {
        return (None, T::default());
    };
    match peko_fs_persistence::read_json_or_set_aside(&path) {
        Ok(state) => (Some(path), state),
        Err(e) => {
            tracing::error!(
                path = %path.display(),
                "cannot be opened ({e}); starting empty, and saving nothing to it until Peko restarts"
            );
            (None, T::default())
        }
    }
}

/// `save` opens the store at `path` and changes it. A file there that does
/// not parse is kept beside the new one; one that cannot be opened is not
/// replaced.
#[cfg(test)]
pub(crate) fn assert_a_broken_file_is_kept(path: &std::path::Path, mut save: impl FnMut()) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "{broken").unwrap();
    save();
    let mut aside = path.as_os_str().to_os_string();
    aside.push(".unreadable");
    assert_eq!(std::fs::read_to_string(aside).unwrap(), "{broken");
    let saved = std::fs::read(path).unwrap();
    serde_json::from_slice::<serde_json::Value>(&saved).unwrap();
    // A link to itself: it cannot be opened, but could be replaced.
    #[cfg(unix)]
    {
        std::fs::remove_file(path).unwrap();
        std::os::unix::fs::symlink(path, path).unwrap();
        save();
        assert!(path.is_symlink(), "{} was replaced", path.display());
    }
}

#[cfg(test)]
mod dispatch_tests;
