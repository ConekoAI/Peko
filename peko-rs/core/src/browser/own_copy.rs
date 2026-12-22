//! macOS: a copy of the installed browser for pekos to run.
//!
//! macOS keeps one running instance per app. While a peko's hidden
//! browser runs from the owner's own Chrome, a link the owner opens in
//! another app goes to that hidden browser, and Chrome does not open from
//! the Dock. A copy at another path is another app to macOS, so the
//! owner's Chrome opens as it always does.
//!
//! The copy is an APFS clone: made in an instant and sharing the
//! original's storage. (On another volume it is an ordinary copy.) It is
//! named after what it was copied from, so an updated browser gets a new
//! copy the next time a peko's browser starts.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};

/// Folders in the browser folder that hold a copy.
const PREFIX: &str = "copy-";

/// The copy of the installed browser `executable`, made if there is none
/// of this version yet. Returns the executable inside the copy. One call
/// at a time per `browser_dir`.
pub async fn of(executable: &Path, browser_dir: &Path) -> Result<PathBuf> {
    let app = app_of(executable)?;
    let name = folder_for(app)?;
    let folder = browser_dir.join(&name);
    let copied = folder.join(executable.strip_prefix(app.parent().unwrap_or(app))?);
    if copied.is_file() {
        return Ok(copied);
    }

    // Copied beside its place and moved in whole, so a copy that was cut
    // short is never run.
    let partial = browser_dir.join(format!("{name}.part"));
    for old in [&partial, &folder] {
        let _ = std::fs::remove_dir_all(old);
    }
    std::fs::create_dir_all(&partial).with_context(|| format!("create {}", partial.display()))?;
    let made = copy_into(app, &partial).await.and_then(|()| {
        anyhow::ensure!(
            partial.join(copied.strip_prefix(&folder)?).is_file(),
            "{} has no executable",
            app.display()
        );
        std::fs::rename(&partial, &folder)
            .with_context(|| format!("move the copy to {}", folder.display()))
    });
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    made.map(|()| copied)
}

/// Remove every copy but the one `current` is in: older versions, and any
/// that were cut short. Only while no browser runs from one.
pub fn sweep(browser_dir: &Path, current: &Path) {
    for entry in std::fs::read_dir(browser_dir)
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let is_copy = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(PREFIX));
        if is_copy && !current.starts_with(&path) {
            if let Err(e) = std::fs::remove_dir_all(&path) {
                tracing::warn!("could not remove {}: {e}", path.display());
            }
        }
    }
}

/// `…/Name.app`, from `…/Name.app/Contents/MacOS/Name`.
fn app_of(executable: &Path) -> Result<&Path> {
    executable
        .ancestors()
        .nth(3)
        .filter(|app| app.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| anyhow!("{} is not inside an app", executable.display()))
}

/// The folder for a copy of `app`: its path and its `Info.plist`, which
/// names the version.
fn folder_for(app: &Path) -> Result<String> {
    let plist = app.join("Contents/Info.plist");
    let mut hash = Sha256::new();
    hash.update(app.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(std::fs::read(&plist).with_context(|| format!("read {}", plist.display()))?);
    Ok(format!("{PREFIX}{}", &hex::encode(hash.finalize())[..16]))
}

async fn copy_into(app: &Path, folder: &Path) -> Result<()> {
    // `-c` clones, and copies where the volume cannot.
    let output = tokio::process::Command::new("/bin/cp")
        .arg("-cR")
        .arg(app)
        .arg(folder)
        .output()
        .await
        .context("run cp")?;
    anyhow::ensure!(
        output.status.success(),
        "copy {}: {}",
        app.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app as a browser is laid out: a link, and an executable.
    fn app(root: &Path, version: &str) -> PathBuf {
        let contents = root.join("Some Browser.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(contents.join("Frameworks/1")).unwrap();
        std::fs::write(contents.join("Info.plist"), version).unwrap();
        let _ = std::os::unix::fs::symlink("1", contents.join("Frameworks/Current"));
        let executable = contents.join("MacOS/Some Browser");
        std::fs::write(&executable, version).unwrap();
        executable
    }

    fn copies(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn a_browser_is_copied_once_a_version_and_old_copies_are_swept() {
        let (installed, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let executable = app(installed.path(), "1");

        let first = of(&executable, dir.path()).await.unwrap();
        assert_eq!(first, of(&executable, dir.path()).await.unwrap());
        assert!(first.starts_with(dir.path()));
        assert!(first.ends_with("Some Browser.app/Contents/MacOS/Some Browser"));
        assert_eq!(copies(dir.path()), 1);
        let link = first.ancestors().nth(2).unwrap().join("Frameworks/Current");
        assert_eq!(std::fs::read_link(link).unwrap(), PathBuf::from("1"));

        // The browser updated itself: a new copy, the old one untouched
        // until nothing can be running from it.
        app(installed.path(), "2");
        let second = of(&executable, dir.path()).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "2");
        assert!(first.is_file());

        std::fs::create_dir_all(dir.path().join("view")).unwrap();
        sweep(dir.path(), &second);
        assert!(!first.exists());
        assert!(second.is_file());
        assert!(dir.path().join("view").is_dir());
    }

    #[tokio::test]
    async fn only_an_app_is_copied_and_a_failed_copy_leaves_nothing() {
        let (installed, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let bare = installed.path().join("chrome");
        std::fs::write(&bare, "").unwrap();
        assert!(of(&bare, dir.path()).await.is_err());

        // An app whose executable is gone.
        let executable = app(installed.path(), "1");
        std::fs::remove_file(&executable).unwrap();
        assert!(of(&executable, dir.path()).await.is_err());
        assert_eq!(copies(dir.path()), 0);
    }
}
