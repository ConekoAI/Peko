//! *Show when I'm typing* (ADR-161 D3): whether this computer tells
//! others that its person is typing. One choice per person on this
//! computer, kept in `runtime/typing.json`; on unless they turned it off.
//! It covers Peko Chat's windows, its communities and the phones paired
//! here. Seeing others type does not depend on it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct Setting {
    enabled: bool,
}

/// The file holding the choice, in the person's place.
pub(crate) fn setting_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("typing.json")
}

/// What each file said when last read or written, so the many small
/// checks (each window's refresh, each phone's poll) read no disk.
static KNOWN: Mutex<Option<HashMap<PathBuf, bool>>> = Mutex::new(None);

/// Whether typing is shown. A missing or unreadable file reads as on.
pub(crate) fn enabled(path: &Path) -> bool {
    if let Some(known) = KNOWN
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|known| known.get(path))
    {
        return *known;
    }
    let enabled = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Setting>(&bytes).ok())
        .is_none_or(|setting| setting.enabled);
    KNOWN
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), enabled);
    enabled
}

/// Keep the choice.
///
/// # Errors
///
/// The file could not be written.
pub(crate) fn set_enabled(path: &Path, enabled: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec(&Setting { enabled })?)?;
    std::fs::rename(&temp, path)?;
    KNOWN
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), enabled);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_shown_until_the_person_turns_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = setting_path(dir.path());
        assert!(enabled(&path));
        set_enabled(&path, false).unwrap();
        assert!(!enabled(&path));
        set_enabled(&path, true).unwrap();
        assert!(enabled(&path));
        // Kept on disk, not only remembered.
        KNOWN.lock().unwrap().take();
        assert!(enabled(&path));
    }
}
