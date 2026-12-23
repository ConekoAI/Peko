//! What the owner decided about their pekos' browser (ADR-163 D1, D4):
//! the sites they keep to themselves, and which pekos use a browser of
//! their own. Kept in `runtime/browser.json`, in the person's place.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

/// Which browser a peko uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Uses {
    /// The person's, with every other peko of theirs.
    Shared,
    /// A hidden one of its own.
    Own,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    kept_sites: BTreeSet<String>,
    /// Pekos the owner chose for, by id.
    #[serde(default)]
    pekos: BTreeMap<String, Uses>,
}

/// The owner's choices, read once and written on each change.
#[derive(Debug)]
pub struct Settings {
    path: PathBuf,
    saved: Mutex<Saved>,
    /// The file is there and cannot be read: which sites are kept back is
    /// not known, so no site is open to pekos until it is put right.
    unreadable: Option<String>,
}

impl Settings {
    pub fn load(runtime_dir: &Path) -> Self {
        let path = runtime_dir.join("browser.json");
        let (saved, unreadable) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => (saved, None),
                Err(e) => (Saved::default(), Some(e.to_string())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Saved::default(), None),
            Err(e) => (Saved::default(), Some(e.to_string())),
        };
        if let Some(error) = &unreadable {
            tracing::error!(
                "{} cannot be read, so pekos cannot use the browser: {error}",
                path.display()
            );
        }
        Self {
            path,
            saved: Mutex::new(saved),
            unreadable,
        }
    }

    fn change(&self, change: impl FnOnce(&mut Saved)) -> Result<()> {
        anyhow::ensure!(
            self.unreadable.is_none(),
            "{} cannot be read; put it right and restart Peko",
            self.path.display()
        );
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = saved.clone();
        change(&mut next);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(&next)?)
            .and_then(|()| std::fs::rename(&temp, &self.path))
            .with_context(|| format!("write {}", self.path.display()))?;
        *saved = next;
        Ok(())
    }

    /// The sites the owner keeps to themselves.
    pub fn kept_sites(&self) -> Vec<String> {
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        saved.kept_sites.iter().cloned().collect()
    }

    /// Keep `site` (an address or a name) back, or let pekos use it again.
    /// Returns the site as it is kept.
    pub fn keep(&self, site: &str, keep: bool) -> Result<String> {
        let typed = site.trim();
        let site = if typed.contains("://") {
            site_of(typed)
        } else {
            site_of(&format!("https://{typed}"))
        }
        .ok_or_else(|| anyhow!("`{typed}` is not a site; give its address, such as example.com"))?;
        self.change(|saved| {
            if keep {
                saved.kept_sites.insert(site.clone());
            } else {
                saved.kept_sites.remove(&site);
            }
        })?;
        Ok(site)
    }

    /// The kept site `url` is on, if it is on one.
    pub fn kept(&self, url: &str) -> Option<String> {
        let site = site_of(url)?;
        if self.unreadable.is_some() {
            return Some(site);
        }
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        saved.kept_sites.contains(&site).then_some(site)
    }

    /// Which browser the owner chose for a peko, if they did.
    pub fn uses(&self, peko: &str) -> Option<Uses> {
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        saved.pekos.get(peko).copied()
    }

    pub fn set_uses(&self, peko: &str, uses: Uses) -> Result<()> {
        self.change(|saved| {
            saved.pekos.insert(peko.to_string(), uses);
        })
    }
}

/// The site an address is on: the domain someone registered
/// (`mail.google.com` is on `google.com`), else the host itself. `None`
/// for an address that is on no site (`about:blank`).
pub fn site_of(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    // `blob:` and `view-source:` carry the page's address inside.
    if matches!(url.scheme(), "blob" | "view-source") {
        return site_of(url.path());
    }
    let host = match url.host()? {
        url::Host::Domain(name) => name.trim_end_matches('.').to_ascii_lowercase(),
        address => return Some(address.to_string()),
    };
    if host.is_empty() {
        return None;
    }
    let registered = psl::domain_str(&host).map(str::to_string);
    Some(registered.unwrap_or(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_the_domain_someone_registered() {
        for (url, site) in [
            ("https://mail.google.com/mail/u/0", Some("google.com")),
            ("https://WWW.Bank.co.uk./login", Some("bank.co.uk")),
            ("https://alice.github.io/x", Some("alice.github.io")),
            ("http://localhost:3000/", Some("localhost")),
            ("http://127.0.0.1:8080/", Some("127.0.0.1")),
            ("http://[::1]/", Some("[::1]")),
            ("blob:https://a.example.com/1-2", Some("example.com")),
            ("about:blank", None),
            ("not an address", None),
        ] {
            assert_eq!(site_of(url).as_deref(), site, "{url}");
        }
    }

    #[test]
    fn kept_sites_and_choices_last_and_a_broken_file_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        assert_eq!(
            settings.keep(" mail.google.com ", true).unwrap(),
            "google.com"
        );
        assert!(settings.keep("   ", true).is_err());
        settings.set_uses("p1", Uses::Own).unwrap();

        let settings = Settings::load(dir.path());
        assert_eq!(
            settings.kept("https://drive.google.com/x").as_deref(),
            Some("google.com")
        );
        assert_eq!(settings.kept("https://example.com"), None);
        assert_eq!(settings.uses("p1"), Some(Uses::Own));
        assert_eq!(settings.uses("p2"), None);
        settings.keep("https://google.com", false).unwrap();
        assert_eq!(settings.kept("https://drive.google.com/x"), None);

        std::fs::write(dir.path().join("browser.json"), "{").unwrap();
        let settings = Settings::load(dir.path());
        assert!(settings.kept("https://example.com").is_some());
        assert!(settings.keep("example.com", false).is_err());
    }
}
