//! ADR-158. Theme mods are values, never executable CSS or engine clients.
//! Callers supply the open person's place. A link may only request a preview.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const MAX_BYTES: usize = 1024;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    kind: String,
    pub id: String,
    name: String,
    version: u32,
    light: String,
    dark: String,
    tint: u8,
}

fn valid_id(id: &str) -> bool {
    (1..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

// WCAG relative luminance. Keep foreground text legible on the button.
fn luminance(hex: &str) -> Result<f64> {
    ensure!(
        hex.len() == 7 && hex.starts_with('#') && hex[1..].bytes().all(|b| b.is_ascii_hexdigit()),
        "Expected #rrggbb"
    );
    let channel = |i| {
        let v = u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or_default() as f64 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    Ok(0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5))
}

pub fn preview(source: &str) -> Result<Theme> {
    ensure!(source.len() <= MAX_BYTES, "Theme exceeds 1 KiB");
    let theme: Theme = toml::from_str(source).context("Invalid theme manifest")?;
    ensure!(
        theme.kind == "theme" && valid_id(&theme.id) && theme.version > 0,
        "Invalid theme ID, kind or version"
    );
    ensure!(
        !theme.name.trim().is_empty()
            && theme.name.len() <= 64
            && theme
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || " -_".contains(c)),
        "Invalid theme name"
    );
    ensure!(
        theme.tint <= 10 && luminance(&theme.light)? <= 0.14 && luminance(&theme.dark)? >= 0.4,
        "Choose a darker light-mode accent, a brighter dark-mode accent and a tint from 0 to 10"
    );
    Ok(theme)
}

#[derive(Serialize, Debug)]
pub struct Library {
    pub installed: Vec<Theme>,
    pub active: Option<String>,
    pub broken: Vec<String>,
}

fn directory(path: &Path, create: bool) -> Result<bool> {
    if create && !path.try_exists()? {
        fs::create_dir(path)?;
    }
    if !path.try_exists()? {
        return Ok(false);
    }
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "Expected a mods directory"
    );
    Ok(true)
}

pub(crate) fn read(path: &Path) -> Result<Theme> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "Expected a regular file"
    );
    let mut source = String::new();
    fs::File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut source)?;
    preview(&source)
}

fn save(path: &Path, theme: &Theme) -> Result<()> {
    let mut file = NamedTempFile::new_in(path.parent().context("Missing mods folder")?)?;
    file.write_all(toml::to_string(theme)?.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

pub struct Store(PathBuf);

impl Store {
    pub fn new(place: &Path) -> Self {
        Self(place.join("mods"))
    }

    fn folder(&self, id: &str) -> Result<PathBuf> {
        ensure!(valid_id(id), "Invalid theme ID");
        Ok(self.0.join(format!("theme-{id}")))
    }

    fn active(&self) -> PathBuf {
        self.0.join("active.toml")
    }

    fn load(&self, id: &str) -> Result<Theme> {
        let dir = self.folder(id)?;
        ensure!(directory(&dir, false)?, "Theme missing");
        let theme = read(&dir.join("mod.toml"))?;
        ensure!(theme.id == id, "Theme ID mismatch");
        Ok(theme)
    }

    pub fn list(&self) -> Result<Library> {
        let mut library = Library {
            installed: vec![],
            active: None,
            broken: vec![],
        };
        if !directory(&self.0, false)? {
            return Ok(library);
        }
        // Pin the approved values. Editing a manifest never enables a new version.
        let active = read(&self.active()).ok();
        for entry in fs::read_dir(&self.0)? {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("theme-"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            match self.load(id) {
                Ok(theme) => {
                    if Some(&theme) == active.as_ref() {
                        library.active = Some(theme.id.clone());
                    }
                    library.installed.push(theme);
                }
                Err(_) => library.broken.push(id.to_owned()),
            }
        }
        library.installed.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(library)
    }

    pub fn install(&self, source: &str) -> Result<()> {
        let theme = preview(source)?;
        directory(&self.0, true)?;
        let dir = self.folder(&theme.id)?;
        directory(&dir, true)?;
        save(&dir.join("mod.toml"), &theme)?;
        save(&self.active(), &theme)
    }

    pub fn select(&self, id: Option<&str>) -> Result<()> {
        if !directory(&self.0, false)? {
            return Ok(());
        }
        if let Some(id) = id {
            save(&self.active(), &self.load(id)?)?;
        } else if self.active().try_exists()? {
            fs::remove_file(self.active())?;
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let dir = self.folder(id)?;
        ensure!(directory(&self.0, false)?, "Mods folder missing");
        if read(&self.active()).is_ok_and(|t| t.id == id) {
            self.select(None)?;
        }
        ensure!(directory(&dir, false)?, "Theme missing");
        let path = dir.join("mod.toml");
        if path.symlink_metadata().is_ok() {
            fs::remove_file(path)?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ONE: &str = include_str!("../../../mods/indigo/mod.toml");
    const TWO: &str = include_str!("../../../mods/clay/mod.toml");

    #[test]
    fn rejects_code_paths_permissions_and_unreadable_accents() {
        for bad in [
            ONE.replace("indigo", "../a"),
            ONE.replace("#5146ac", "url(x)"),
            ONE.replace("#5146ac", "#fffFFF"),
            ONE.to_owned() + "permissions = ['read']",
            "x".repeat(1025),
        ] {
            assert!(preview(&bad).is_err());
        }
    }

    #[test]
    fn isolated_switch_disable_repair_remove() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let store = Store::new(a.path());
        store.install(ONE)?;
        store.install(TWO)?;
        assert_eq!(Store::new(b.path()).list()?.installed.len(), 0);
        assert_eq!(store.list()?.active.as_deref(), Some("clay"));
        store.select(None)?;
        assert_eq!(store.list()?.active, None);
        store.select(Some("indigo"))?;
        assert!(store.remove("../").is_err());
        let file = store.folder("indigo")?.join("mod.toml");
        fs::write(&file, ONE.replace("version = 1", "version = 2"))?;
        assert_eq!(store.list()?.active, None);
        fs::write(file, "broken")?;
        assert_eq!(store.list()?.broken, ["indigo"]);
        store.install(ONE)?;
        store.remove("indigo")?;
        assert_eq!(store.list()?.active, None);
        assert_eq!(store.list()?.installed.len(), 1);
        Ok(())
    }
}
