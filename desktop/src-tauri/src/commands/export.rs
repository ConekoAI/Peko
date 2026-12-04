//! Export messages picked in a chat as one file (issue #817). With no
//! attached files that file is the messages as JSON, nothing to unpack;
//! with files it is a zip holding the transcript, the same JSON, and each
//! attached file.
//!
//! The person picks where it goes in the system's save dialog, opened
//! here: the webview never names the path written to. Attached files are
//! read only from inside the pekos' folder, as for opening one
//! (`attachments.rs`), so this cannot be used to copy arbitrary files.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use tauri_plugin_dialog::DialogExt;

/// One attached file to put in the export.
#[derive(Debug, Clone, Deserialize)]
pub struct ExportFile {
    /// Its name inside the export's `files/` folder.
    pub name: String,
    /// The engine's copy of it, an absolute path.
    pub path: String,
}

/// A name safe as one path segment inside the zip.
fn entry_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim().trim_start_matches('.').to_string();
    if safe.is_empty() {
        "file".to_string()
    } else {
        safe
    }
}

/// `path`, resolved, when it is a file inside `root`.
fn confined(path: &str, root: &Path) -> Result<PathBuf, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot read the peko folder: {e}"))?;
    let resolved = Path::new(path)
        .canonicalize()
        .map_err(|e| format!("cannot find {path}: {e}"))?;
    if resolved.starts_with(&root) && resolved.is_file() {
        Ok(resolved)
    } else {
        Err("only files a peko keeps can be exported".to_string())
    }
}

/// Write the export to `dest`. Nothing is left there when it fails.
fn write_export(
    dest: &Path,
    transcript: &str,
    data: &str,
    files: &[ExportFile],
    root: &Path,
) -> Result<(), String> {
    // Every file is checked before anything is written.
    let sources = files
        .iter()
        .map(|f| confined(&f.path, root).map(|p| (entry_name(&f.name), p)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = std::collections::HashSet::new();
    for (name, _) in &sources {
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("two exported files are both named {name}"));
        }
    }

    let result = (|| -> Result<(), String> {
        let out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(out);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            // Attachments are up to 20 MB each; many of them pass 4 GB
            // only in theory, and this costs nothing.
            .large_file(true);
        let fail = |e: zip::result::ZipError| e.to_string();
        zip.start_file("messages.md", options).map_err(fail)?;
        zip.write_all(transcript.as_bytes())
            .map_err(|e| e.to_string())?;
        zip.start_file("messages.json", options).map_err(fail)?;
        zip.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        for (name, path) in &sources {
            zip.start_file(format!("files/{name}"), options)
                .map_err(fail)?;
            let mut src = std::fs::File::open(path).map_err(|e| e.to_string())?;
            std::io::copy(&mut src, &mut zip).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(fail)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// The messages alone, as the JSON file they are. Nothing is left at
/// `dest` when it fails.
fn write_json(dest: &Path, data: &str) -> Result<(), String> {
    let result = std::fs::write(dest, data).map_err(|e| e.to_string());
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// The file name offered in the save dialog: `suggested` with the
/// extension of what will be written.
fn offered_name(suggested: &str, extension: &str) -> String {
    let name = entry_name(suggested);
    let stem = [".zip", ".json"]
        .iter()
        .find_map(|known| {
            name.to_lowercase()
                .ends_with(known)
                .then(|| name[..name.len() - known.len()].to_string())
        })
        .unwrap_or(name);
    format!("{stem}.{extension}")
}

/// Ask where to save, then write the export there: one JSON file when
/// there are no attached files, else a zip. Resolves to the path written,
/// or `None` when the person cancelled.
#[tauri::command]
pub async fn messages_export(
    app: tauri::AppHandle,
    suggested_name: String,
    transcript: String,
    data: String,
    files: Vec<ExportFile>,
) -> Result<Option<String>, String> {
    let root = crate::commands::system::peko_home()
        .ok_or_else(|| "could not determine the peko folder".to_string())?;
    let (label, extension) = if files.is_empty() {
        ("JSON", "json")
    } else {
        ("Zip", "zip")
    };
    let name = offered_name(&suggested_name, extension);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_file_name(name)
            .add_filter(label, &[extension])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let dest = picked.into_path().map_err(|e| e.to_string())?;
        if files.is_empty() {
            write_json(&dest, &data)?;
        } else {
            write_export(&dest, &transcript, &data, &files, &root)?;
        }
        Ok(Some(dest.display().to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn read_entry(zip: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn the_export_holds_the_transcript_the_data_and_each_file() {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let photo = root.path().join("ab12-photo.png");
        std::fs::write(&photo, b"\x89PNG").unwrap();
        let notes = root.path().join("cd34-notes.txt");
        std::fs::write(&notes, b"hello").unwrap();
        let dest = out.path().join("messages.zip");

        write_export(
            &dest,
            "# transcript",
            "{\"messages\":[]}",
            &[
                ExportFile {
                    name: "photo.png".into(),
                    path: photo.display().to_string(),
                },
                ExportFile {
                    name: "notes.txt".into(),
                    path: notes.display().to_string(),
                },
            ],
            root.path(),
        )
        .unwrap();

        let mut zip = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        assert_eq!(zip.len(), 4);
        assert_eq!(read_entry(&mut zip, "messages.md"), b"# transcript");
        assert_eq!(read_entry(&mut zip, "messages.json"), b"{\"messages\":[]}");
        assert_eq!(read_entry(&mut zip, "files/photo.png"), b"\x89PNG");
        assert_eq!(read_entry(&mut zip, "files/notes.txt"), b"hello");
    }

    #[test]
    fn messages_with_no_files_are_one_json_file() {
        let out = tempfile::tempdir().unwrap();
        let dest = out.path().join("momo.json");
        write_json(&dest, "{\"messages\":[]}").unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "{\"messages\":[]}");

        // The offered name carries the extension of what is written.
        assert_eq!(
            offered_name("momo-2026-12-04", "json"),
            "momo-2026-12-04.json"
        );
        assert_eq!(
            offered_name("momo-2026-12-04.zip", "json"),
            "momo-2026-12-04.json"
        );
        assert_eq!(
            offered_name("momo-2026-12-04.JSON", "zip"),
            "momo-2026-12-04.zip"
        );
        assert_eq!(offered_name("../x", "json"), "_x.json");
    }

    #[test]
    fn a_file_outside_the_peko_folder_is_refused_and_nothing_is_written() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("id_rsa");
        std::fs::write(&secret, b"key").unwrap();
        let dest = outside.path().join("messages.zip");

        let err = write_export(
            &dest,
            "t",
            "{}",
            &[ExportFile {
                name: "id_rsa".into(),
                path: secret.display().to_string(),
            }],
            root.path(),
        )
        .unwrap_err();

        assert!(err.contains("only files a peko keeps"), "{err}");
        assert!(!dest.exists());
    }

    #[test]
    fn names_cannot_leave_the_files_folder_or_collide() {
        assert_eq!(entry_name("../../evil.sh"), "_.._evil.sh");
        assert_eq!(entry_name("a\\b:c"), "a_b_c");
        assert_eq!(entry_name("  "), "file");

        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a.txt");
        std::fs::write(&a, b"a").unwrap();
        let dest = root.path().join("out.zip");
        let twice = [
            ExportFile {
                name: "Same.txt".into(),
                path: a.display().to_string(),
            },
            ExportFile {
                name: "same.txt".into(),
                path: a.display().to_string(),
            },
        ];
        assert!(write_export(&dest, "t", "{}", &twice, root.path()).is_err());
        assert!(!dest.exists());
    }
}
