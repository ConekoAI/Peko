//! Persistent storage modules for the desktop.
//!
//! - `remote_principals` — the `<Peko folder>/remote-principals.json` table
//!   that backs the "Connect to a remote principal" flow (PR #4). A
//!   remote peko's conversation is not stored here: it is the DM this
//!   computer's runtime holds with it (runtime ADR-090).

pub mod remote_principals;

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Replace `path` with `bytes`: a temporary file of its own in the same
/// folder, flushed, then renamed over it. A reader sees the old file or the
/// new one, never part of either. Makes the folder if it is missing.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("path names no file"))?;
    std::fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Rename a file that can't be parsed to `<name>.unreadable`, so the next
/// write doesn't erase it. An earlier copy is kept; this one gets a number.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("path names no file"))?;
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

    #[test]
    fn a_replaced_file_leaves_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("made/config.toml");
        replace_file(&path, b"one").unwrap();
        replace_file(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    /// Someone who opened the file before a write goes on reading the old
    /// one whole.
    #[cfg(unix)]
    #[test]
    fn a_reader_never_sees_part_of_a_write() {
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, b"the old file").unwrap();
        let mut reader = std::fs::File::open(&path).unwrap();
        replace_file(&path, b"new").unwrap();
        let mut seen = String::new();
        reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "the old file");
    }
}
