//! Whole-file writes that a crash or a second writer cannot leave half done,
//! and JSON state files that are kept when they cannot be read.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use tracing::error;

/// How a replaced file is written.
#[derive(Clone, Copy)]
struct Options {
    /// Only the owner may read it (mode 0600 from the moment it exists;
    /// Windows keeps the folder's permissions).
    private: bool,
    /// Flush to the disk before the rename. A full flush on macOS, so
    /// caches and hot paths leave it out.
    sync: bool,
}

/// Replace `path` with `bytes`: a temporary file of its own in the same
/// folder, flushed, then renamed over it. Makes the folder if it is missing.
/// A reader sees the old file or the new one, never part of either.
///
/// This does not order writers. One that reads, changes and writes back needs
/// a lock around all three.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(
        path,
        bytes,
        Options {
            private: false,
            sync: true,
        },
    )
}

/// [`atomic_write`], readable by the owner alone.
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(
        path,
        bytes,
        Options {
            private: true,
            sync: true,
        },
    )
}

/// [`atomic_write`] without the flush, for a file that is cheap to lose in a
/// power cut: a cache, or one written many times a minute.
pub fn atomic_write_unsynced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(
        path,
        bytes,
        Options {
            private: false,
            sync: false,
        },
    )
}

fn replace(path: &Path, bytes: &[u8], options: Options) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_beside(path)?;
    let written = write_new(&tmp, bytes, options).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// A name no other writer uses, in this process or another.
fn temp_beside(path: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path names no file"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut tmp = std::ffi::OsString::from(".");
    tmp.push(name);
    tmp.push(format!(
        ".{}-{nanos}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    Ok(path.with_file_name(tmp))
}

fn write_new(tmp: &Path, bytes: &[u8], options: Options) -> io::Result<()> {
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if options.private {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = options.private;
    let mut file = open.open(tmp)?;
    file.write_all(bytes)?;
    if options.sync {
        file.sync_all()?;
    }
    Ok(())
}

/// Read a JSON state file.
///
/// - Missing: the default.
/// - Not valid JSON for `T`: the file is renamed to `<name>.unreadable`, so
///   the next write does not erase it, the event is logged, and the default
///   is returned. An earlier `.unreadable` copy is kept; the new one gets a
///   number.
/// - Any other failure (permissions, I/O) is returned. The file may be
///   intact, so a caller that would write it back must not.
pub fn read_json_or_set_aside<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok(value),
        Err(e) => {
            let kept = set_aside(path)?;
            error!(
                "{} cannot be read ({e}); kept as {} and started empty",
                path.display(),
                kept.display()
            );
            Ok(T::default())
        }
    }
}

fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path names no file"))?;
    let mut n = 1u32;
    loop {
        let mut kept = name.to_os_string();
        kept.push(".unreadable");
        if n > 1 {
            kept.push(format!(".{n}"));
        }
        let kept = path.with_file_name(kept);
        if !kept.exists() {
            std::fs::rename(path, &kept)?;
            return Ok(kept);
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("made/state.json");
        atomic_write(&path, b"one").unwrap();
        atomic_write_unsynced(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(names(path.parent().unwrap()), ["state.json"]);
    }

    #[test]
    fn a_failed_write_keeps_what_was_there_and_removes_its_own() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should go: the rename fails.
        let path = dir.path().join("state.json");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("inside"), b"kept").unwrap();
        assert!(atomic_write(&path, b"new").is_err());
        assert_eq!(names(dir.path()), ["state.json"]);
        assert_eq!(std::fs::read(path.join("inside")).unwrap(), b"kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.json");
        // Also when it replaces one others could read.
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write_private(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // On Windows a rename onto a file another thread is replacing can be
    // refused; the loser gets an error, never a torn file.
    #[cfg(unix)]
    #[test]
    fn writers_at_the_same_time_each_write_a_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        std::thread::scope(|s| {
            for n in 0..8u8 {
                let path = &path;
                s.spawn(move || {
                    for _ in 0..25 {
                        atomic_write_unsynced(path, &[n; 4096]).unwrap();
                    }
                });
            }
        });
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 4096);
        assert!(bytes.iter().all(|b| *b == bytes[0]));
        assert_eq!(names(dir.path()), ["state"]);
    }

    #[test]
    fn a_file_that_does_not_parse_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let read = || read_json_or_set_aside::<BTreeMap<String, u8>>(&path);

        assert!(read().unwrap().is_empty());
        assert!(names(dir.path()).is_empty());

        std::fs::write(&path, br#"{"a":1}"#).unwrap();
        assert_eq!(read().unwrap()["a"], 1);

        std::fs::write(&path, b"{first").unwrap();
        assert!(read().unwrap().is_empty());
        std::fs::write(&path, b"{second").unwrap();
        assert!(read().unwrap().is_empty());
        assert_eq!(
            names(dir.path()),
            ["state.json.unreadable", "state.json.unreadable.2"]
        );
        assert_eq!(
            std::fs::read(dir.path().join("state.json.unreadable")).unwrap(),
            b"{first"
        );
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::create_dir(&path).unwrap();
        assert!(read_json_or_set_aside::<BTreeMap<String, u8>>(&path).is_err());
        assert_eq!(names(dir.path()), ["state.json"]);
    }
}
