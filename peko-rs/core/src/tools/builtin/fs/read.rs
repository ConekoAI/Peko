//! `Read` tool - Read file contents with optional line ranges
//!
//! Granular read-only file access for agents. Matches Claude Code's `Read`
//! tool surface — output is in `cat -n` format (each line of `content` is
//! prefixed with `<line_number>\t<text>`), so the model can read line numbers
//! directly from the response without cross-referencing separate metadata
//! fields. peko extensions over the Claude Code surface are an explicit
//! `encoding: "base64"` request and media:
//! an image, audio, or video file comes back as a short description plus
//! a `media` reference the engine attaches for a model that takes that
//! kind (ADR-088), the way Claude Code's Read shows images.

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::PathBuf;
use tokio::fs;

use peko_tools_core::Tool;

/// Lines returned when `limit` is omitted.
pub const DEFAULT_LINE_LIMIT: usize = 2000;

/// Cap on the returned text (and on a binary file's size). Larger reads
/// come back `truncated` with a `next_offset` to continue from.
pub const MAX_CONTENT_BYTES: usize = 256 * 1024;

/// Marker appended to a single line too long for the content budget.
const LINE_CUT_MARKER: &str = "...(line truncated)";

/// `Read` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadArgs {
    /// Path to the file (relative to workspace or absolute)
    pub file_path: String,
    /// Starting line number (1-indexed, inclusive)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// Maximum number of lines to read
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Use base64 encoding for binary files
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
}

/// `Read` tool - Read file contents with granular control
pub struct ReadTool {
    /// Default workspace directory (for relative paths)
    workspace_dir: Option<PathBuf>,
}

impl ReadTool {
    /// Create a new `Read` tool
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspace_dir: None,
        }
    }

    /// Configure workspace directory (default for relative paths)
    #[must_use]
    pub fn with_workspace(mut self, path: impl Into<PathBuf>) -> Self {
        self.workspace_dir = Some(path.into());
        self
    }

    /// Resolve a path - expands `~`, then converts relative paths to
    /// absolute using workspace.
    fn resolve_path(&self, path: &str) -> PathBuf {
        let path_buf = crate::tools::builtin::paths::expand_tilde(path);
        if path_buf.is_absolute() {
            path_buf
        } else if let Some(ref workspace) = self.workspace_dir {
            workspace.join(path_buf)
        } else {
            path_buf
        }
    }

    /// Read file contents with optional line range
    async fn read_file(
        &self,
        file_path: &str,
        offset: Option<usize>,
        limit: Option<usize>,
        encoding: Option<&str>,
    ) -> Result<serde_json::Value> {
        let resolved = self.resolve_path(file_path);

        // Verify it's a file
        let metadata = fs::metadata(&resolved)
            .await
            .with_context(|| format!("Failed to read file metadata: {}", resolved.display()))?;

        if metadata.is_dir() {
            return Err(anyhow::anyhow!(
                "{} is a folder, not a file: list it with Glob (pattern \"*\", path \"{}\"), \
                 then Read a file in it",
                resolved.display(),
                file_path
            ));
        }
        if !metadata.is_file() {
            return Err(anyhow::anyhow!(
                "Path is not a file: {}",
                resolved.display()
            ));
        }

        // ADR-088: media files go to the model itself, not as base64 text.
        if encoding != Some("base64") {
            let mime = crate::common::media::mime_of(&resolved).await;
            if let Some(kind) = peko_message::media::MediaKind::from_mime(&mime) {
                return Ok(media_result(&resolved, &mime, kind, metadata.len()));
            }
        }

        // Read file content
        let content = fs::read(&resolved)
            .await
            .with_context(|| format!("Failed to read file: {}", resolved.display()))?;

        // Determine encoding and process content
        let is_binary = encoding == Some("base64");
        let mut notes: Vec<String> = Vec::new();
        let content_str = if is_binary {
            if content.len() > MAX_CONTENT_BYTES {
                return Err(anyhow::anyhow!(
                    "{} is a {}-byte binary file, over Read's {MAX_CONTENT_BYTES}-byte limit for \
                     binary content; inspect it with Bash (e.g. `xxd FILE | head`, `head -c N FILE`)",
                    resolved.display(),
                    content.len()
                ));
            }
            base64_encode(&content)
        } else if let Some(text) = utf16_text(&content) {
            notes.push("the file is UTF-16, which Edit and Grep do not take".to_string());
            text
        } else {
            match String::from_utf8_lossy(&content) {
                Cow::Borrowed(text) => text.to_string(),
                Cow::Owned(_) if content.contains(&0) => {
                    return Err(anyhow::anyhow!(
                        "{} is a binary file ({}, {} bytes). `encoding: \"base64\"` returns its \
                         bytes, up to 256 KiB; Bash can inspect a larger one (e.g. `xxd FILE | \
                         head`).",
                        resolved.display(),
                        crate::common::media::mime_of(&resolved).await,
                        content.len()
                    ));
                }
                Cow::Owned(text) => {
                    notes.push(
                        "the file is not all UTF-8: bytes that are not are shown as U+FFFD, and \
                         Edit refuses it"
                            .to_string(),
                    );
                    text
                }
            }
        };

        // Apply line range if specified and text content. Text output is
        // formatted in `cat -n` style: each line is prefixed with its
        // 1-indexed line number and a tab, so the model can see line numbers
        // inline with the content (matching Claude Code's Read behavior).
        //
        // Output is bounded: at most `limit` lines (DEFAULT_LINE_LIMIT when
        // omitted) and MAX_CONTENT_BYTES of text, cut at a line boundary. A
        // bounded read reports `truncated` and the `next_offset` to pass back.
        let mut truncated = false;
        let (final_content, total_lines, start_line, end_line) = if is_binary {
            // For binary, line range doesn't apply
            (content_str, None, None, None)
        } else {
            let lines: Vec<&str> = content_str.lines().collect();
            let total = lines.len();

            let start = offset.map_or(0, |o| o.saturating_sub(1));
            let end = (start + limit.unwrap_or(DEFAULT_LINE_LIMIT)).min(total);

            let mut numbered = String::new();
            let mut last = start;
            for (i, line) in lines.get(start..end).unwrap_or(&[]).iter().enumerate() {
                let entry = format!("{}\t{}", start + i + 1, line);
                let sep = usize::from(!numbered.is_empty());
                if numbered.len() + sep + entry.len() > MAX_CONTENT_BYTES {
                    if numbered.is_empty() {
                        // One line alone exceeds the budget: cut it.
                        let budget = MAX_CONTENT_BYTES - LINE_CUT_MARKER.len();
                        numbered = format!(
                            "{}{LINE_CUT_MARKER}",
                            &entry[..floor_char_boundary(&entry, budget)]
                        );
                        last = start + i + 1;
                    }
                    truncated = true;
                    break;
                }
                if sep == 1 {
                    numbered.push('\n');
                }
                numbered.push_str(&entry);
                last = start + i + 1;
            }
            truncated |= last < total;
            if total == 0 {
                notes.push("the file is empty".to_string());
            } else if start >= total {
                notes.push(format!("no lines from {}; the file has {total}", start + 1));
            }

            (
                numbered,
                Some(total),
                Some(start + 1), // Convert back to 1-indexed
                Some(last),
            )
        };

        let mut result = serde_json::json!({
            "content": final_content,
            "path": resolved.display().to_string(),
            "size_bytes": content.len(),
            "encoding": if is_binary { "base64" } else { "utf8" },
        });

        // Add line info if applicable
        if let (Some(total), Some(start), Some(end)) = (total_lines, start_line, end_line) {
            let obj = result.as_object_mut().unwrap();
            obj.insert("total_lines".to_string(), total.into());
            obj.insert("start_line".to_string(), start.into());
            obj.insert("end_line".to_string(), end.into());
            obj.insert("truncated".to_string(), truncated.into());
            if end < total {
                obj.insert("next_offset".to_string(), (end + 1).into());
            }
        }
        if !notes.is_empty() {
            result["note"] = notes.join("; ").into();
        }

        Ok(result)
    }
}

impl Default for ReadTool {
    fn default() -> Self {
        Self::new()
    }
}

/// `Read` on an image, audio, or video file: a line describing it and,
/// within the kind's block limit, the `media` reference the engine
/// attaches (or replaces with a note when the model cannot take it).
fn media_result(
    path: &std::path::Path,
    mime: &str,
    kind: peko_message::media::MediaKind,
    size: u64,
) -> serde_json::Value {
    let path_str = path.display().to_string();
    let fits = size <= kind.max_block_bytes();
    let content = if fits {
        format!(
            "{} file ({mime}, {size} bytes); its content follows for you to {}.",
            kind.as_str(),
            if kind == peko_message::media::MediaKind::Image {
                "view"
            } else {
                "hear or watch"
            }
        )
    } else {
        format!(
            "{} file ({mime}, {size} bytes) is over the {}-byte limit for sending to the \
             model; inspect it with Bash instead.",
            kind.as_str(),
            kind.max_block_bytes()
        )
    };
    let mut result = serde_json::json!({
        "content": content,
        "path": path_str,
        "size_bytes": size,
        "mime": mime,
    });
    if fits {
        result["media"] = serde_json::json!({
            "kind": kind.as_str(),
            "mime": mime,
            "path": path_str,
        });
    }
    result
}

/// `bytes` as text when they are UTF-16 with a byte-order mark, which is
/// what Windows PowerShell's `>` writes.
fn utf16_text(bytes: &[u8]) -> Option<String> {
    let unit = match bytes.get(..2)? {
        [0xFF, 0xFE] => u16::from_le_bytes,
        [0xFE, 0xFF] => u16::from_be_bytes,
        _ => return None,
    };
    let units: Vec<u16> = bytes[2..]
        .chunks_exact(2)
        .map(|pair| unit([pair[0], pair[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units)).filter(|text| !text.contains('\0'))
}

/// The largest char boundary in `s` at or below `index`.
fn floor_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn base64_encode(input: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(input)
}

#[async_trait]
impl Tool for ReadTool {
    fn name(&self) -> &'static str {
        "Read"
    }

    fn description(&self) -> String {
        r#"Read a file. Text comes back with each line prefixed by its 1-indexed number and a tab, cut at 256 KiB on a line boundary; when lines remain, the result gives `next_offset`, the `offset` to go on from. A line over 256 KiB ends with `...(line truncated)`. Images (PNG, JPEG, GIF, WebP), audio (WAV, MP3, FLAC, M4A, OGG) and video (MP4, MOV, AVI, WMV, WebM) come back as media when the current model takes that kind; otherwise a note says so."#
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "file_path": {
                    "type": "string",
                    "description": "Path to the file (relative to the workspace, or absolute)"
                },
                "offset": {
                    "type": "integer",
                    "description": "First line to return (default 1)",
                    "minimum": 1
                },
                "limit": {
                    "type": "integer",
                    "description": "Most lines returned (default 2000)",
                    "minimum": 1
                },
                "encoding": {
                    "type": "string",
                    "description": "base64 returns the bytes of any file up to 256 KiB, media and binary included",
                    "enum": ["utf8", "base64"]
                }
            },
            "required": ["file_path"]
        })
    }

    async fn execute(&self, params: serde_json::Value) -> Result<serde_json::Value> {
        let args: ReadArgs = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;

        self.read_file(
            &args.file_path,
            args.offset,
            args.limit,
            args.encoding.as_deref(),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn lines(n: usize, width: usize) -> String {
        use std::fmt::Write as _;
        (1..=n).fold(String::new(), |mut out, i| {
            let _ = writeln!(out, "{i:0width$}");
            out
        })
    }

    /// ADR-088: an image, audio, or video file comes back as a line and a
    /// `media` reference for the engine to attach, not as base64 text —
    /// unless base64 is asked for.
    /// Reading a folder says how to list it.
    #[tokio::test]
    async fn reading_a_folder_points_to_glob() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        fs::create_dir_all(temp_dir.path().join("public"))
            .await
            .unwrap();
        let err = tool
            .execute(json!({"file_path": "public"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("is a folder") && err.contains("Glob"), "{err}");
    }

    #[tokio::test]
    async fn media_files_come_back_as_media() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("shot.png"), b"\x89PNG\r\n\x1a\n\0\0")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("memo.wav"), b"RIFF\x24\0\0\0WAVEfmt ")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("clip.mov"), b"\0\0\0\x14ftypqt  ")
            .await
            .unwrap();

        let image = tool
            .execute(json!({"file_path": "shot.png"}))
            .await
            .unwrap();
        assert_eq!(image["media"]["kind"], "image");
        assert_eq!(image["media"]["mime"], "image/png");
        assert!(image["media"]["path"]
            .as_str()
            .unwrap()
            .ends_with("shot.png"));
        assert!(image["content"].as_str().unwrap().starts_with("image file"));

        let audio = tool
            .execute(json!({"file_path": "memo.wav"}))
            .await
            .unwrap();
        assert_eq!(audio["media"]["kind"], "audio");
        let video = tool
            .execute(json!({"file_path": "clip.mov"}))
            .await
            .unwrap();
        assert_eq!(video["media"]["kind"], "video");

        let raw = tool
            .execute(json!({"file_path": "shot.png", "encoding": "base64"}))
            .await
            .unwrap();
        assert!(raw.get("media").is_none());
        assert_eq!(raw["encoding"], "base64");
    }

    #[test]
    fn media_over_the_block_limit_is_described_not_sent() {
        let result = media_result(
            std::path::Path::new("/w/big.png"),
            "image/png",
            peko_message::media::MediaKind::Image,
            6 * 1024 * 1024,
        );
        assert!(result.get("media").is_none());
        assert!(result["content"].as_str().unwrap().contains("over the"));
    }

    /// Without `limit`, a read stops at DEFAULT_LINE_LIMIT and points at
    /// the next line; continuing from there returns the rest.
    #[tokio::test]
    async fn omitted_limit_returns_the_first_2000_lines_then_pages() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("log.txt"), lines(2500, 4))
            .await
            .unwrap();

        let first = tool.execute(json!({"file_path": "log.txt"})).await.unwrap();
        assert_eq!(first["end_line"], 2000);
        assert_eq!(first["truncated"], true);
        assert_eq!(first["next_offset"], 2001);
        assert_eq!(first["total_lines"], 2500);

        let rest = tool
            .execute(json!({"file_path": "log.txt", "offset": 2001}))
            .await
            .unwrap();
        assert_eq!(rest["start_line"], 2001);
        assert_eq!(rest["end_line"], 2500);
        assert_eq!(rest["truncated"], false);
        assert!(rest.get("next_offset").is_none());

        // A smaller limit leaves lines too, and says where to go on.
        let some = tool
            .execute(json!({"file_path": "log.txt", "limit": 10}))
            .await
            .unwrap();
        assert_eq!(some["end_line"], 10);
        assert_eq!(some["truncated"], true);
        assert_eq!(some["next_offset"], 11);
    }

    /// Reading on in a file that grows is not an error when nothing was
    /// added yet; the answer says how long the file is.
    #[tokio::test]
    async fn an_offset_past_the_end_says_how_long_the_file_is() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("log.txt"), lines(120, 4))
            .await
            .unwrap();
        let past = tool
            .execute(json!({"file_path": "log.txt", "offset": 900}))
            .await
            .unwrap();
        assert_eq!(past["content"], "");
        assert_eq!(past["truncated"], false);
        assert!(past.get("next_offset").is_none(), "{past}");
        assert_eq!(past["note"], "no lines from 900; the file has 120");
    }

    /// One stray byte does not hide a text file: it is shown as U+FFFD and
    /// a note says so, however long the file is.
    #[tokio::test]
    async fn text_with_bytes_that_are_not_utf8_is_read_as_text() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        let mut body = b"caf\xE9,1\n".to_vec();
        body.extend(lines(MAX_CONTENT_BYTES / 100, 100).into_bytes());
        assert!(body.len() > MAX_CONTENT_BYTES);
        fs::write(temp_dir.path().join("list.csv"), body)
            .await
            .unwrap();
        let page = tool
            .execute(json!({"file_path": "list.csv", "limit": 1}))
            .await
            .unwrap();
        assert_eq!(page["content"], "1\tcaf\u{FFFD},1");
        assert_eq!(page["encoding"], "utf8");
        assert_eq!(page["next_offset"], 2);
        assert!(page["note"].as_str().unwrap().contains("U+FFFD"), "{page}");
    }

    /// UTF-16 text with a byte-order mark is read as text, in either byte
    /// order; other bytes that start the same way are binary.
    #[tokio::test]
    async fn utf16_text_is_read_as_text() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        let file = temp_dir.path().join("u16.txt");
        let units = || "\u{FEFF}héllo\r\n天气\r\n".encode_utf16();
        for bytes in [
            units().flat_map(u16::to_le_bytes).collect::<Vec<u8>>(),
            units().flat_map(u16::to_be_bytes).collect(),
        ] {
            fs::write(&file, bytes).await.unwrap();
            let page = tool.execute(json!({"file_path": "u16.txt"})).await.unwrap();
            assert_eq!(page["content"], "1\théllo\n2\t天气");
            assert!(page["note"].as_str().unwrap().contains("UTF-16"), "{page}");
        }
        fs::write(&file, b"\xFF\xFE\0\0a\0\0\0").await.unwrap();
        let error = tool
            .execute(json!({"file_path": "u16.txt"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("binary file"), "{error}");
    }

    /// Text is capped at MAX_CONTENT_BYTES at a line boundary; following
    /// `next_offset` returns every line exactly once.
    #[tokio::test]
    async fn byte_cap_pages_through_every_line_once() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("wide.txt"), lines(3000, 200))
            .await
            .unwrap();

        let mut offset = 1;
        let mut seen = 0;
        loop {
            let page = tool
                .execute(json!({"file_path": "wide.txt", "offset": offset, "limit": 3000}))
                .await
                .unwrap();
            let content = page["content"].as_str().unwrap();
            assert!(content.len() <= MAX_CONTENT_BYTES, "{}", content.len());
            for (i, line) in content.lines().enumerate() {
                let (number, text) = line.split_once('\t').unwrap();
                assert_eq!(number.parse::<usize>().unwrap(), offset + i);
                assert_eq!(text.len(), 200, "whole lines only");
            }
            seen += content.lines().count();
            if page["truncated"] == false {
                break;
            }
            offset = page["next_offset"].as_u64().unwrap() as usize;
        }
        assert_eq!(seen, 3000);
    }

    #[tokio::test]
    async fn a_line_longer_than_the_cap_is_cut_and_marked() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        let long = "é".repeat(MAX_CONTENT_BYTES);
        fs::write(temp_dir.path().join("min.js"), format!("{long}\nnext\n"))
            .await
            .unwrap();

        let page = tool.execute(json!({"file_path": "min.js"})).await.unwrap();
        let content = page["content"].as_str().unwrap();
        assert!(content.len() <= MAX_CONTENT_BYTES);
        assert!(content.ends_with(LINE_CUT_MARKER));
        assert_eq!(page["truncated"], true);
        assert_eq!(page["next_offset"], 2);
    }

    /// The byte budget is exact: content that fits exactly is returned
    /// whole, one byte more stops at the previous line, and a cut long
    /// line keeps as much as fits.
    #[tokio::test]
    async fn byte_budget_boundaries_are_exact() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        // One line whose numbered entry ("1\t" + text) is exactly the cap.
        let exact = "x".repeat(MAX_CONTENT_BYTES - 2);
        fs::write(temp_dir.path().join("exact.txt"), format!("{exact}\n"))
            .await
            .unwrap();
        let page = tool
            .execute(json!({"file_path": "exact.txt"}))
            .await
            .unwrap();
        assert_eq!(page["content"].as_str().unwrap().len(), MAX_CONTENT_BYTES);
        assert_eq!(page["truncated"], false);

        // Two lines totalling one byte over the cap: only the first fits.
        let first = "a".repeat(1000);
        let second = "b".repeat(MAX_CONTENT_BYTES - 1000 - 4);
        fs::write(
            temp_dir.path().join("over.txt"),
            format!("{first}\n{second}\n"),
        )
        .await
        .unwrap();
        let page = tool
            .execute(json!({"file_path": "over.txt"}))
            .await
            .unwrap();
        assert_eq!(page["content"], format!("1\t{first}"));
        assert_eq!(page["next_offset"], 2);

        // A long line that is not the first selected: cut close to the
        // budget, and paging continues after it.
        let long = "é".repeat(MAX_CONTENT_BYTES);
        fs::write(
            temp_dir.path().join("long.txt"),
            format!("short\n{long}\nend\n"),
        )
        .await
        .unwrap();
        let page = tool
            .execute(json!({"file_path": "long.txt", "offset": 2}))
            .await
            .unwrap();
        let content = page["content"].as_str().unwrap();
        assert!(content.starts_with("2\té"));
        assert!(content.ends_with(LINE_CUT_MARKER));
        assert!(content.len() > MAX_CONTENT_BYTES - 4, "{}", content.len());
        assert!(content.len() <= MAX_CONTENT_BYTES);
        assert_eq!(page["next_offset"], 3);
    }

    #[test]
    fn floor_char_boundary_steps_back_inside_a_character() {
        assert_eq!(floor_char_boundary("aé", 2), 1);
        assert_eq!(floor_char_boundary("aé", 3), 3);
        assert_eq!(floor_char_boundary("ab", 9), 2);
    }

    /// A binary file is described, not sent as base64 nobody asked for;
    /// asked for, it is sent up to the cap.
    #[tokio::test]
    async fn binary_files_come_back_only_when_asked_for() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());
        for (name, size) in [
            ("small.xlsx", 16),
            ("at_cap.bin", MAX_CONTENT_BYTES),
            ("big.bin", MAX_CONTENT_BYTES + 1),
        ] {
            let mut body = vec![0xFFu8; size];
            body[1] = 0;
            fs::write(temp_dir.path().join(name), body).await.unwrap();
            let error = tool
                .execute(json!({"file_path": name}))
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("is a binary file ("), "{error}");
            assert!(error.contains(&format!("{size} bytes")), "{error}");
            assert!(error.contains("`encoding: \"base64\"`"), "{error}");

            let asked = tool
                .execute(json!({"file_path": name, "encoding": "base64"}))
                .await;
            if size <= MAX_CONTENT_BYTES {
                let asked = asked.unwrap();
                assert_eq!(asked["encoding"], "base64");
                assert_eq!(asked["size_bytes"], size);
            } else {
                let error = asked.unwrap_err().to_string();
                assert!(error.contains("binary file"), "{error}");
                assert!(error.contains("Bash"), "{error}");
            }
        }
    }

    #[tokio::test]
    async fn test_read_file_basic() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        // Create test file
        fs::write(temp_dir.path().join("test.txt"), "Hello, World!")
            .await
            .unwrap();

        let params = json!({"file_path": "test.txt"});
        let result = tool.execute(params).await.unwrap();

        assert_eq!(result["content"], "1\tHello, World!");
        assert_eq!(result["encoding"], "utf8");
        assert_eq!(result["size_bytes"], 13);
    }

    #[tokio::test]
    async fn test_read_file_with_line_range() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        // Create test file with multiple lines
        let content = "line1\nline2\nline3\nline4\nline5";
        fs::write(temp_dir.path().join("lines.txt"), content)
            .await
            .unwrap();

        // Read lines 2-3
        let params = json!({
            "file_path": "lines.txt",
            "offset": 2,
            "limit": 2
        });
        let result = tool.execute(params).await.unwrap();

        // Content is in `cat -n` format: each line prefixed with its
        // 1-indexed line number and a tab.
        assert_eq!(result["content"], "2\tline2\n3\tline3");
        assert_eq!(result["start_line"], 2);
        assert_eq!(result["end_line"], 3);
        assert_eq!(result["total_lines"], 5);
    }

    #[tokio::test]
    async fn test_read_file_full_cat_n() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        let content = "alpha\nbeta\ngamma";
        fs::write(temp_dir.path().join("abc.txt"), content)
            .await
            .unwrap();

        let result = tool.execute(json!({"file_path": "abc.txt"})).await.unwrap();
        assert_eq!(result["content"], "1\talpha\n2\tbeta\n3\tgamma");
        assert_eq!(result["start_line"], 1);
        assert_eq!(result["end_line"], 3);
    }

    #[tokio::test]
    async fn test_read_file_binary() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        // Create binary file
        let binary_content = vec![0u8, 1, 2, 3, 255, 254, 253];
        fs::write(temp_dir.path().join("binary.bin"), &binary_content)
            .await
            .unwrap();

        let params = json!({"file_path": "binary.bin", "encoding": "base64"});
        let result = tool.execute(params).await.unwrap();

        assert_eq!(result["encoding"], "base64");

        // Verify we can decode it back
        let base64_content = result["content"].as_str().unwrap();
        use base64::Engine;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(base64_content)
            .unwrap();
        assert_eq!(decoded, binary_content);
    }

    #[tokio::test]
    async fn test_read_file_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        let params = json!({"file_path": "nonexistent.txt"});
        let result = tool.execute(params).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_read_file_directory() {
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        // Create a directory
        fs::create_dir(temp_dir.path().join("mydir")).await.unwrap();

        let params = json!({"file_path": "mydir"});
        let result = tool.execute(params).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not a file"));
    }

    #[tokio::test]
    async fn test_read_file_pages_field_dropped() {
        // The `pages` parameter was removed (it was a dead surface area —
        // declared in the schema but always errored at runtime). This test
        // pins that an unknown `pages` field is ignored without error.
        let temp_dir = TempDir::new().unwrap();
        let tool = ReadTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("doc.txt"), "text")
            .await
            .unwrap();

        let params = json!({"file_path": "doc.txt", "pages": "1-2"});
        let result = tool.execute(params).await.unwrap();
        assert_eq!(result["content"], "1\ttext");
    }
}
