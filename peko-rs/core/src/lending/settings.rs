//! What this computer lends, and to which of the owner's pekos
//! (ADR-145 D3).
//!
//! On disk: `<runtime>/lending.toml`, `0600`. Only the person at this
//! computer widens it ([`LendingFile::lend`], reached by a local terminal
//! caller); anyone of the owner's computers may narrow it
//! ([`LendingFile::withdraw`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The tools a computer may lend, in the order they are shown.
pub const LENDABLE: &[&str] = &["Read", "Glob", "Grep", "Write", "Edit", "Bash", "Computer"];

/// What this computer lends one peko.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lent {
    /// The peko's name when it was lent, for display.
    #[serde(default)]
    pub name: String,
    /// The runtime id of the computer that hosts it.
    pub host: String,
    /// The tools it may use here ([`LENDABLE`]).
    #[serde(default)]
    pub tools: Vec<String>,
    /// The folders its file tools and `Bash` work in, absolute.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Tools whose every call waits for the owner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
}

impl Lent {
    /// Whether this lends anything at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// The whole file: pekos by their key (`did:key:…`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lending {
    #[serde(default)]
    pub peko: BTreeMap<String, Lent>,
}

/// A narrowing: `None` everywhere takes back everything lent to the peko.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    /// The peko's key; `None`: every peko.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peko: Option<String>,
    /// Only these tools; `None`: all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Only these folders; `None`: none of them (tools are taken instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<String>>,
}

impl Withdrawal {
    fn takes_everything(&self) -> bool {
        self.tools.is_none() && self.roots.is_none()
    }
}

/// `~/x` and `~` read as the home folder; anything else must be absolute.
///
/// # Errors
///
/// A relative path, or a folder that does not exist.
pub fn resolve_root(raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let expanded = if raw == "~" {
        dirs::home_dir().ok_or("no home folder")?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        dirs::home_dir().ok_or("no home folder")?.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if !expanded.is_absolute() {
        return Err(format!("{raw}: give a full path (or one starting with ~/)"));
    }
    let canonical = expanded
        .canonicalize()
        .map_err(|e| format!("{}: {e}", expanded.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{}: not a folder", canonical.display()));
    }
    Ok(canonical)
}

/// Check tool names against [`LENDABLE`], returning them in its order.
///
/// # Errors
///
/// A name that is not lendable.
pub fn lendable_tools(names: &[String]) -> Result<Vec<String>, String> {
    for name in names {
        if !LENDABLE.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            return Err(format!(
                "`{name}` cannot be lent; lendable tools are {}",
                LENDABLE.join(", ")
            ));
        }
    }
    Ok(LENDABLE
        .iter()
        .filter(|t| names.iter().any(|n| n.eq_ignore_ascii_case(t)))
        .map(|t| (*t).to_string())
        .collect())
}

/// The file, read through on every use so a hand edit counts at once.
pub struct LendingFile {
    path: PathBuf,
    lock: Mutex<()>,
}

impl LendingFile {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What is lent now. An unreadable file lends nothing.
    #[must_use]
    pub fn read(&self) -> Lending {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read_unlocked()
    }

    fn read_unlocked(&self) -> Lending {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!(path = %self.path.display(), "lending.toml is unreadable; nothing is lent: {e}");
                Lending::default()
            }),
            Err(_) => Lending::default(),
        }
    }

    fn write_unlocked(&self, lending: &Lending) -> Result<(), String> {
        let text = toml::to_string_pretty(lending).map_err(|e| e.to_string())?;
        let header = "# What this computer lends to the owner's pekos (ADR-145).\n\
                      # Change it with `peko computer lend` or in Peko Desktop's Settings.\n\n";
        crate::security::computers::write_private(&self.path, format!("{header}{text}").as_bytes())
            .map_err(|e| format!("could not save {}: {e}", self.path.display()))
    }

    /// Lend `lent` to `peko`, replacing what it was lent before. An empty
    /// tool list takes everything back.
    ///
    /// # Errors
    ///
    /// A tool that cannot be lent, a folder that does not exist, file
    /// tools or `Bash` with no folder, or the file cannot be written.
    pub fn lend(&self, peko: &str, mut lent: Lent) -> Result<Lending, String> {
        lent.tools = lendable_tools(&lent.tools)?;
        lent.ask = lendable_tools(&lent.ask)?
            .into_iter()
            .filter(|t| lent.tools.contains(t))
            .collect();
        let mut roots = Vec::new();
        for raw in &lent.roots {
            let root = resolve_root(raw)?.to_string_lossy().into_owned();
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        lent.roots = roots;
        if lent.roots.is_empty() && lent.tools.iter().any(|t| t != "Computer") {
            return Err("give at least one folder (--root) for the file tools and Bash".into());
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut lending = self.read_unlocked();
        if lent.is_empty() {
            lending.peko.remove(peko);
        } else {
            lending.peko.insert(peko.to_string(), lent);
        }
        self.write_unlocked(&lending)?;
        Ok(lending)
    }

    /// Take back what `withdrawal` names. Never widens anything.
    ///
    /// # Errors
    ///
    /// The file cannot be written.
    pub fn withdraw(&self, withdrawal: &Withdrawal) -> Result<Lending, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut lending = self.read_unlocked();
        let before = lending.clone();
        lending.peko.retain(|peko, lent| {
            if withdrawal.peko.as_deref().is_some_and(|p| p != peko) {
                return true;
            }
            if withdrawal.takes_everything() {
                return false;
            }
            if let Some(tools) = &withdrawal.tools {
                lent.tools
                    .retain(|t| !tools.iter().any(|w| w.eq_ignore_ascii_case(t)));
                lent.ask.retain(|t| lent.tools.contains(t));
            }
            if let Some(roots) = &withdrawal.roots {
                let gone: Vec<String> = roots
                    .iter()
                    .map(|r| {
                        resolve_root(r)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| r.clone())
                    })
                    .collect();
                lent.roots.retain(|r| !gone.contains(r));
                if lent.roots.is_empty() {
                    lent.tools.retain(|t| t == "Computer");
                }
            }
            !lent.is_empty()
        });
        if lending != before {
            self.write_unlocked(&lending)?;
        }
        Ok(lending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, LendingFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lending.toml");
        (dir, LendingFile::new(path))
    }

    fn lent(dir: &Path, tools: &[&str]) -> Lent {
        Lent {
            name: "ada".into(),
            host: "did:key:host".into(),
            tools: tools.iter().map(|t| (*t).to_string()).collect(),
            roots: vec![dir.to_string_lossy().into_owned()],
            ask: vec![],
        }
    }

    #[test]
    fn nothing_is_lent_without_a_file() {
        let (_dir, file) = file();
        assert!(file.read().peko.is_empty());
    }

    #[test]
    fn lend_orders_tools_and_resolves_roots() {
        let (dir, file) = file();
        let saved = file
            .lend("did:key:ada", lent(dir.path(), &["bash", "Read"]))
            .unwrap();
        let ada = &saved.peko["did:key:ada"];
        assert_eq!(ada.tools, vec!["Read", "Bash"]);
        assert_eq!(
            ada.roots,
            vec![dir.path().canonicalize().unwrap().to_string_lossy()]
        );
        assert_eq!(file.read(), saved);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn lend_refuses_what_cannot_be_lent() {
        let (dir, file) = file();
        let err = file
            .lend("did:key:ada", lent(dir.path(), &["Session"]))
            .unwrap_err();
        assert!(err.contains("cannot be lent"), "{err}");
        let mut no_root = lent(dir.path(), &["Read"]);
        no_root.roots.clear();
        assert!(file.lend("did:key:ada", no_root).is_err());
        let mut screen_only = lent(dir.path(), &["Computer"]);
        screen_only.roots.clear();
        assert!(file.lend("did:key:ada", screen_only).is_ok());
        let mut missing = lent(dir.path(), &["Read"]);
        missing.roots = vec![dir.path().join("nope").to_string_lossy().into_owned()];
        assert!(file.lend("did:key:ada", missing).is_err());
    }

    #[test]
    fn withdraw_only_narrows() {
        let (dir, file) = file();
        let mut both = lent(dir.path(), &["Read", "Bash"]);
        both.ask = vec!["Bash".into()];
        file.lend("did:key:ada", both).unwrap();
        file.lend("did:key:bo", lent(dir.path(), &["Read"]))
            .unwrap();

        let after = file
            .withdraw(&Withdrawal {
                peko: Some("did:key:ada".into()),
                tools: Some(vec!["bash".into()]),
                roots: None,
            })
            .unwrap();
        assert_eq!(after.peko["did:key:ada"].tools, vec!["Read"]);
        assert!(after.peko["did:key:ada"].ask.is_empty());
        assert_eq!(after.peko["did:key:bo"].tools, vec!["Read"]);

        let after = file
            .withdraw(&Withdrawal {
                peko: Some("did:key:ada".into()),
                tools: None,
                roots: Some(vec![dir.path().to_string_lossy().into_owned()]),
            })
            .unwrap();
        assert!(!after.peko.contains_key("did:key:ada"));

        let after = file.withdraw(&Withdrawal::default()).unwrap();
        assert!(after.peko.is_empty());
    }
}
