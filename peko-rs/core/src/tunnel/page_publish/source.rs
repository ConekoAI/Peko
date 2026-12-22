//! Validate every member and hash the exact bytes to be served. Archives
//! never touch the filesystem outside the original, read-only ZIP file.
use super::{simple, File, MIB};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Path};

pub(super) fn mime(path: &str) -> Option<&'static str> {
    Some(
        match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "html" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "json" => "application/json",
            "wasm" => "application/wasm",
            "txt" => "text/plain; charset=utf-8",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "avif" => "image/avif",
            "ico" => "image/x-icon",
            "svg" => "image/svg+xml",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            _ => return None,
        },
    )
}

fn validate(path: &str) -> Result<()> {
    ensure!(
        path.len() <= 240 && path.split('/').all(simple) && !path.starts_with("_peko/"),
        "Remove hidden or reserved paths and use simple file names"
    );
    Ok(())
}

/// What macOS adds to folders and to ZIPs made in Finder. Left out, not
/// refused: the author never chose it and cannot see it.
fn macos_metadata(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/').next() == Some("__MACOSX") || name == ".DS_Store" || name.starts_with("._")
}

#[derive(Default)]
struct Project {
    files: Vec<File>,
    total: usize,
}
impl Project {
    fn add(&mut self, path: String, reader: impl Read) -> Result<()> {
        validate(&path)?;
        ensure!(self.files.len() < 100, "Choose at most 100 files");
        let kind = mime(&path).with_context(|| format!("Unsupported file type for {path}"))?;
        let mut limit = 10 * MIB - self.total;
        if kind.starts_with("text/html") {
            limit = limit.min(2 * MIB)
        }
        let mut data = Vec::new();
        reader.take((limit + 1) as u64).read_to_end(&mut data)?;
        ensure!(
            data.len() <= limit,
            "Limit the page to 10 MiB and each HTML file to 2 MiB"
        );
        self.total += data.len();
        self.files.push(File {
            path,
            bytes: data.len(),
            sha256: hex::encode(Sha256::digest(&data)),
            data,
        });
        Ok(())
    }
    fn archive(&mut self, root: &Path) -> Result<()> {
        let file = fs::File::open(root)?;
        ensure!(
            file.metadata()?.len() <= 12 * MIB as u64,
            "ZIP exceeds 12 MiB"
        );
        let mut archive = zip::ZipArchive::new(file).context("Invalid ZIP project")?;
        ensure!(
            archive.len() <= 300
                && !archive.has_duplicate_names()
                && !archive.has_overlapping_entries()?,
            "Duplicate, overlapping or excessive ZIP entries"
        );
        for index in 0..archive.len() {
            let entry = archive.by_index(index)?;
            let name = std::str::from_utf8(entry.name_raw())?;
            let kind = entry.unix_mode().unwrap_or_default() & 0o170_000;
            ensure!(
                !entry.encrypted()
                    && !entry.is_symlink()
                    && matches!(kind, 0 | 0o100_000 | 0o040_000),
                "Only ordinary files and directories are supported in a ZIP"
            );
            if macos_metadata(name.trim_end_matches('/')) {
                continue;
            }
            if let Some(dir) = name.strip_suffix('/') {
                validate(dir)?;
                ensure!(entry.size() == 0, "Invalid directory");
                continue;
            }
            ensure!(entry.is_file() && kind != 0o040_000, "Invalid ZIP member");
            self.add(name.to_owned(), entry)?;
        }
        // Finder and other archivers commonly include one enclosing folder.
        if !self.files.iter().any(|f| f.path == "index.html") {
            let prefix = self
                .files
                .first()
                .and_then(|f| f.path.split_once('/'))
                .map(|(dir, _)| format!("{dir}/"))
                .context("Missing index.html")?;
            for file in &mut self.files {
                file.path = file
                    .path
                    .strip_prefix(&prefix)
                    .context("Expected a single project folder")?
                    .to_owned();
                validate(&file.path)?;
            }
        }
        Ok(())
    }
}

pub(super) fn collect(root: &Path, confined: bool) -> Result<Vec<File>> {
    let mut project = Project::default();
    if root.is_file() {
        match root
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("html" | "htm") => project.add("index.html".to_string(), fs::File::open(root)?)?,
            Some("zip") => project.archive(root)?,
            _ => anyhow::bail!("Choose HTML, a ZIP or a folder containing index.html"),
        }
    } else {
        ensure!(root.is_dir(), "Choose a regular file or folder");
        for entry in walkdir::WalkDir::new(root).min_depth(1).follow_links(false) {
            let entry = entry?;
            ensure!(
                !confined || !crate::security::floor::in_people_only(entry.path()),
                "Private conversations cannot be published"
            );
            let path = entry
                .path()
                .strip_prefix(root)?
                .to_str()
                .context("Use ASCII file names")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if macos_metadata(&path) {
                continue;
            }
            if entry.file_type().is_dir() {
                validate(&path)?;
                continue;
            }
            ensure!(
                entry.file_type().is_file(),
                "Choose regular files without links"
            );
            project.add(path, fs::File::open(entry.path())?)?;
        }
    }
    ensure!(
        project.files.iter().any(|f| f.path == "index.html"),
        "The project needs index.html at its root"
    );
    project.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(project.files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn zip(entries: &[(&str, &[u8])]) -> Result<Vec<File>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("project.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&path)?);
        for (name, data) in entries {
            writer.start_file(*name, zip::write::SimpleFileOptions::default())?;
            writer.write_all(data)?;
        }
        writer.finish()?;
        collect(&path, false)
    }
    #[test]
    fn zip_projects_use_the_same_limits_and_paths() {
        let files = zip(&[
            ("dist/index.html", b"game"),
            ("dist/lib/main.wasm", b"wasm"),
        ])
        .unwrap();
        assert_eq!(files[1].path, "lib/main.wasm");
        assert_eq!(files[1].data, b"wasm");
        for bad in [
            "../escape.js",
            ".env.json",
            "_peko/app.js",
            "/abs.txt",
            "other.exe",
            "js\\x.js",
        ] {
            assert!(
                zip(&[("index.html", b"ok"), (bad, b"bad")]).is_err(),
                "{bad}"
            );
        }
        assert!(zip(&[("index.html", &vec![0; 2 * MIB + 1])]).is_err());
        assert!(zip(&[("site/index.html", b"ok"), ("other/a.js", b"bad")]).is_err());
    }

    /// Every ZIP made with Finder's Compress carries `__MACOSX/`, and any
    /// folder opened in Finder may hold a `.DS_Store`.
    #[test]
    fn what_macos_adds_is_left_out_and_other_hidden_files_still_refused() {
        let files = zip(&[
            ("site/index.html", b"ok"),
            ("__MACOSX/site/._index.html", b"xattr"),
            ("site/.DS_Store", b"finder"),
            ("site/js/app.js", b"js"),
            ("__MACOSX/site/js/._app.js", b"xattr"),
        ])
        .unwrap();
        let paths = |files: &[File]| files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&files), ["index.html", "js/app.js"]);
        assert!(zip(&[("index.html", b"ok"), (".env", b"key")]).is_err());

        let dir = tempfile::Builder::new().prefix("site").tempdir().unwrap();
        std::fs::create_dir(dir.path().join("js")).unwrap();
        for name in ["index.html", ".DS_Store", "._index.html", "js/.DS_Store"] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        assert_eq!(paths(&collect(dir.path(), false).unwrap()), ["index.html"]);
        fs::write(dir.path().join(".env"), "key").unwrap();
        assert!(collect(dir.path(), false).is_err());
    }
}
