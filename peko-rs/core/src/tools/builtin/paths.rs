//! Path helpers shared by the built-in filesystem tools.
//!
//! Phase 10a lifted [`expand_tilde`] out of root's `common::paths` so
//! `peko-tools-builtin` can offer `Read`/`Write`/`Edit`/`Glob`/`Grep`
//! without taking a dep on the root crate's `common` module. The
//! implementation is identical to the root copy — tilde-expansion is
//! purely lexical and the only external dep is `dirs::home_dir()`.

use std::path::{Path, PathBuf};

/// Whether the last name in `path` is in its folder spelled exactly so.
///
/// A disk may open a file under other spellings than its own: other letter
/// case or another Unicode form (macOS, Windows), a trailing dot or space or
/// a short name (Windows). An owner's rule for a name holds for that name, so
/// whatever is picked by name must be that name.
pub(crate) fn is_name_on_disk(path: &Path) -> bool {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    std::fs::read_dir(folder)
        .is_ok_and(|entries| entries.flatten().any(|entry| entry.file_name() == name))
}

/// Expand a leading `~` or `~/` to the user's home directory.
///
/// Falls back to the literal path (no expansion) if `dirs::home_dir()`
/// returns `None` (which happens on platforms without a HOME env var).
pub fn expand_tilde(path: impl AsRef<str>) -> PathBuf {
    let path = path.as_ref();
    if path == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let mut home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
        home.push(rest);
        return home;
    }
    PathBuf::from(path)
}
