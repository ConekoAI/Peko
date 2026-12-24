//! `Edit` tool - Targeted string replacement in files
//!
//! Granular file modification with exact matching. Safer than full file rewrites.

use anyhow::{Context, Result};
use async_trait::async_trait;
use peko_fs_persistence::{WorkspaceFileLock, DEFAULT_WORKSPACE_LOCK_TIMEOUT_MS};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use tokio::fs;

use peko_tools_core::Tool;

/// Longest text of the file quoted in an error.
const MAX_QUOTED_BYTES: usize = 2000;

/// `Edit` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditArgs {
    /// Path to the file
    pub file_path: String,
    /// The exact text to find (must match completely)
    pub old_string: String,
    /// The text to replace with
    pub new_string: String,
    /// Replace all occurrences instead of requiring a unique match
    #[serde(default)]
    pub replace_all: bool,
}

/// `Edit` tool - Targeted string replacement
pub struct EditTool {
    /// Default workspace directory (for relative paths)
    workspace_dir: Option<PathBuf>,
    /// Directory holding cross-agent workspace lock files (ADR-065).
    /// `None` disables locking (legacy/test construction sites); the
    /// daemon wiring passes `<data_dir>/locks`.
    lock_dir: Option<PathBuf>,
}

impl EditTool {
    /// Create a new `Edit` tool
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspace_dir: None,
            lock_dir: None,
        }
    }

    /// Configure workspace directory (default for relative paths)
    #[must_use]
    pub fn with_workspace(mut self, path: impl Into<PathBuf>) -> Self {
        self.workspace_dir = Some(path.into());
        self
    }

    /// Configure the workspace lock directory (ADR-065).
    ///
    /// When set, every edit acquires a fail-fast per-file lock keyed
    /// on the canonical target path. Because the lock is taken before
    /// the read-modify-write, a losing editor waits (or fails busy)
    /// and then re-reads fresh content — its stale view of the file
    /// never gets applied.
    #[must_use]
    pub fn with_lock_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.lock_dir = Some(path.into());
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

    /// Apply string replacements to a file
    async fn replace_in_file(
        &self,
        file_path: &str,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
    ) -> Result<serde_json::Value> {
        let resolved = self.resolve_path(file_path);

        // ADR-065: fail-fast cross-agent lock keyed on the canonical
        // target path. Taken before the read so the read-modify-write
        // is atomic with respect to other locked writers; held until
        // the end of this function (Drop).
        let _lock = match &self.lock_dir {
            Some(dir) => Some(
                WorkspaceFileLock::acquire_in(dir, &resolved, DEFAULT_WORKSPACE_LOCK_TIMEOUT_MS)
                    .await?,
            ),
            None => None,
        };

        // Check file exists
        if !resolved.exists() {
            return Err(anyhow::anyhow!(
                "File does not exist: {}",
                resolved.display()
            ));
        }

        // Read current content
        let content = fs::read_to_string(&resolved)
            .await
            .with_context(|| format!("Failed to read file: {}", resolved.display()))?;

        let (modified_content, occurrences) =
            apply_edit(&content, old_string, new_string, replace_all, &resolved)?;

        // Write modified content
        fs::write(&resolved, modified_content)
            .await
            .with_context(|| format!("Failed to write file: {}", resolved.display()))?;

        Ok(serde_json::json!({
            "path": resolved.display().to_string(),
            "replacements": occurrences,
        }))
    }
}

/// The text an `Edit` of `content`, the file at `path`, leaves, and how many
/// replacements it makes, or why it changes nothing. Checks that judge an
/// edit before it runs call this too, so they judge what will be written.
pub(crate) fn apply_edit(
    content: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
    path: &Path,
) -> Result<(String, usize)> {
    if old_string.is_empty() {
        return Err(anyhow::anyhow!(
            "`old_string` is empty; nothing changed. `Write` with `mode: \"append\"` adds to the \
             end of a file."
        ));
    }
    // Read shows no `\r`, so in a file with Windows line endings text
    // without one means those endings. In a file that has both kinds, only
    // text that is not there as given is tried with them.
    let windows = content.matches("\r\n").count();
    let throughout = windows > 0 && windows == content.matches('\n').count();
    let (mut old, mut new) = (Cow::Borrowed(old_string), Cow::Borrowed(new_string));
    if (throughout && !old_string.contains('\r')) || (windows > 0 && !content.contains(old_string))
    {
        old = with_crlf(old_string).into();
        new = with_crlf(new_string).into();
    }
    match content.matches(&*old).count() {
        0 => Err(not_found(content, old_string, path)),
        1 => Ok((content.replacen(&*old, &new, 1), 1)),
        times if replace_all => Ok((content.replace(&*old, &new), times)),
        times => Err(anyhow::anyhow!(
            "String found {times} times (must be unique). Use a more specific 'old_string' or set replace_all=true."
        )),
    }
}

fn with_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// Why `old_string` was not found: when one place in the file differs from
/// it only in whitespace, that place as the file has it.
fn not_found(content: &str, old_string: &str, path: &Path) -> anyhow::Error {
    let path = path.display();
    let words: Vec<String> = old_string.split_whitespace().map(regex::escape).collect();
    let loose = (!words.is_empty())
        .then(|| regex::Regex::new(&words.join(r"\s+")).ok())
        .flatten();
    let mut places = loose.iter().flat_map(|loose| loose.find_iter(content));
    let (Some(place), None) = (places.next(), places.next()) else {
        return anyhow::anyhow!(
            "`old_string` '{}' is not in {path}; nothing changed. Read shows the file's exact text.",
            truncate_str(old_string, 50)
        );
    };
    // Whole lines, so a difference in indentation shows.
    let start = content[..place.start()].rfind('\n').map_or(0, |i| i + 1);
    let end = content[place.end()..]
        .find('\n')
        .map_or(content.len(), |i| place.end() + i);
    let first = content[..start].matches('\n').count() + 1;
    let last = first + content[start..end].matches('\n').count();
    let lines = if first == last {
        format!("line {first}")
    } else {
        format!("lines {first}-{last}")
    };
    let text = content[start..end]
        .trim_end_matches('\r')
        .replace("\r\n", "\n");
    let quote = if text.len() <= MAX_QUOTED_BYTES {
        format!(" The file has:\n{text}")
    } else {
        " Read shows the file's exact text.".to_string()
    };
    anyhow::anyhow!(
        "`old_string` differs from {lines} of {path} only in spaces or line breaks; nothing \
         changed.{quote}"
    )
}

fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        format!("{}...", &s[..s.floor_char_boundary(max_len)])
    }
}

impl Default for EditTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &'static str {
        "Edit"
    }

    fn description(&self) -> String {
        "Replace text in a file. When `old_string` is missing, or there more than once without `replace_all`, nothing changes."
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
                "old_string": {
                    "type": "string",
                    "description": "Text to find, exactly as in the file (whitespace included) and without Read's line numbers"
                },
                "new_string": {
                    "type": "string",
                    "description": "Text to put in its place"
                },
                "replace_all": {
                    "type": "boolean",
                    "description": "Replace every occurrence",
                    "default": false
                }
            },
            "required": ["file_path", "old_string", "new_string"]
        })
    }

    /// F33: filesystem-mutating tool — opt out of parallel dispatch.
    /// Concurrent `Edit` calls on the same path would race on
    /// read-modify-write; mixed `Read + Edit` can observe torn state.
    /// (ADR-065 covers *cross-agent* contention via `WorkspaceFileLock`;
    /// this flag covers contention within one agent's runtime.)
    fn parallelizable(&self) -> bool {
        false
    }

    async fn execute(&self, params: serde_json::Value) -> Result<serde_json::Value> {
        let args: EditArgs = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;

        self.replace_in_file(
            &args.file_path,
            &args.old_string,
            &args.new_string,
            args.replace_all,
        )
        .await
    }

    /// Names the file to the call's change recorder (ADR-117) around
    /// the edit.
    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &peko_tools_core::ToolContext,
    ) -> Result<serde_json::Value> {
        let path = params
            .get("file_path")
            .and_then(serde_json::Value::as_str)
            .map(|p| self.resolve_path(p));
        if let Some(path) = &path {
            ctx.file_before(path);
        }
        let result = self.execute(params).await;
        if let Some(path) = &path {
            ctx.file_after(path);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    /// Text that is not in the file is quoted in the error, cut between
    /// characters.
    #[tokio::test]
    async fn missing_text_in_any_script_is_reported() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("test.txt"), "Hello")
            .await
            .unwrap();

        // Byte 50 falls inside a character.
        let old_string = "天".repeat(20);
        let error = tool
            .execute(json!({
                "file_path": "test.txt",
                "old_string": old_string,
                "new_string": "x"
            }))
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("is not in"), "{error}");
        assert!(
            error.contains(&format!("'{}...'", "天".repeat(16))),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_replace_single() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        // Create test file
        fs::write(temp_dir.path().join("test.txt"), "Hello, World!")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "World",
            "new_string": "Rust"
        });
        let result = tool.execute(params).await.unwrap();

        assert_eq!(result["replacements"], 1);
        // The model already knows old_string / new_string.
        assert_eq!(result.as_object().unwrap().len(), 2, "{result}");

        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "Hello, Rust!");
    }

    #[tokio::test]
    async fn test_replace_all() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "foo foo foo")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "foo",
            "new_string": "bar",
            "replace_all": true
        });
        let result = tool.execute(params).await.unwrap();

        assert_eq!(result["replacements"], 3);

        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "bar bar bar");
    }

    /// A missing `old_string` is previewed in the error, cut at 50 bytes.
    #[tokio::test]
    async fn not_found_error_previews_the_first_50_bytes() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("f.txt"), "content")
            .await
            .unwrap();
        let missing = format!("{}{}", "m".repeat(50), "TAIL-NOT-SHOWN");
        let error = tool
            .execute(json!({"file_path": "f.txt", "old_string": missing, "new_string": "x"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("'{}...'", "m".repeat(50))),
            "{error}"
        );
        assert!(!error.contains("TAIL"), "{error}");
    }

    #[tokio::test]
    async fn test_replace_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "Hello, World!")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "NonExistent",
            "new_string": "Replacement"
        });
        let result = tool.execute(params).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("is not in"));

        // Verify file was not modified
        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "Hello, World!");
    }

    /// Text that is there but wrapped or indented otherwise is shown as the
    /// file has it; nothing is guessed when it could be more than one place.
    #[tokio::test]
    async fn text_that_differs_only_in_whitespace_is_shown_as_the_file_has_it() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());
        let file = temp_dir.path().join("index.md");
        let error = |old: &'static str| {
            let tool = &tool;
            async move {
                tool.execute(json!({"file_path": "index.md", "old_string": old, "new_string": "x"}))
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };

        let body = "# Map\n\n  Areas at creation:\n  journal, people.\nEnd\n";
        fs::write(&file, body).await.unwrap();
        let wrapped = error("Areas at creation: journal, people.").await;
        assert!(wrapped.contains("differs from lines 3-4 of"), "{wrapped}");
        assert!(
            wrapped.ends_with("The file has:\n  Areas at creation:\n  journal, people."),
            "{wrapped}"
        );
        assert_eq!(fs::read_to_string(&file).await.unwrap(), body);

        fs::write(&file, "a  b\na\tb\n").await.unwrap();
        let twice = error("a b").await;
        assert!(twice.contains("'a b' is not in"), "{twice}");

        fs::write(&file, format!("{}\nend", "a  ".repeat(1000)))
            .await
            .unwrap();
        let long = error("a end").await;
        assert!(long.contains("differs from lines 1-2 of"), "{long}");
        assert!(long.len() < 1000, "{long}");
    }

    /// Text copied from Read, which shows no `\r`, edits a file with
    /// Windows line endings, and the file keeps them.
    #[tokio::test]
    async fn an_edit_across_lines_keeps_windows_line_endings() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());
        let file = temp_dir.path().join("win.txt");
        fs::write(&file, "a\r\nb\r\nc\r\n").await.unwrap();
        let edit = json!({"file_path": "win.txt", "old_string": "a\nb", "new_string": "x\ny\r\nz"});
        let result = tool.execute(edit.clone()).await.unwrap();
        assert_eq!(result["replacements"], 1);
        assert_eq!(
            fs::read_to_string(&file).await.unwrap(),
            "x\r\ny\r\nz\r\nc\r\n"
        );

        fs::write(&file, "a\r\nb\r\na\r\nb\r\n").await.unwrap();
        let error = tool.execute(edit).await.unwrap_err().to_string();
        assert!(error.contains("2 times"), "{error}");
    }

    /// New lines take the file's endings however `old_string` is written; a
    /// file with both kinds, and text that has `\r` itself, are taken as
    /// they are.
    #[test]
    fn new_lines_take_the_files_line_endings() {
        for (content, old, new, expected) in [
            ("a\r\nb\r\nc\r\n", "b", "b1\nb2", "a\r\nb1\r\nb2\r\nc\r\n"),
            ("a\r\nb\r\n", "\nb", "\nx\nb", "a\r\nx\r\nb\r\n"),
            ("a\r\nb\nc\n", "b", "b1\nb2", "a\r\nb1\nb2\nc\n"),
            ("a\r\nb\nc\n", "a\nb", "x\ny", "x\r\ny\nc\n"),
            ("a\r\nb\r\n", "a\r\nb", "a\nb", "a\nb\r\n"),
            ("a\nb\n", "b", "b1\nb2", "a\nb1\nb2\n"),
        ] {
            let edited = apply_edit(content, old, new, false, Path::new("f.txt"));
            assert_eq!(edited.unwrap(), (expected.to_string(), 1), "{content:?}");
        }
    }

    #[tokio::test]
    async fn test_replace_not_unique() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        // Create file with duplicate content
        fs::write(temp_dir.path().join("test.txt"), "foo foo foo")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "foo",
            "new_string": "bar"
        });
        let result = tool.execute(params).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("3 times"));

        // Verify file was not modified
        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "foo foo foo");
    }

    #[tokio::test]
    async fn test_replace_multiline() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "line1\nline2\nline3")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "line1\nline2",
            "new_string": "replaced"
        });
        let result = tool.execute(params).await.unwrap();

        assert_eq!(result["replacements"], 1);

        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "replaced\nline3");
    }

    #[tokio::test]
    async fn test_replace_file_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        let params = json!({
            "file_path": "nonexistent.txt",
            "old_string": "old",
            "new_string": "new"
        });
        let result = tool.execute(params).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("does not exist"));
    }

    #[tokio::test]
    async fn test_edit_lock_dir_busy_error_on_contended_file() {
        // ADR-065: with a lock dir configured, an Edit targeting a file
        // whose workspace lock is already held must fail fast with a
        // "file busy" error. Because the lock is taken before the
        // read, the loser's stale view never gets applied.
        let temp_dir = TempDir::new().unwrap();
        let lock_dir = temp_dir.path().join("locks");
        let target = temp_dir.path().join("shared.txt");
        fs::write(&target, "line one\nline two\n").await.unwrap();

        let tool = EditTool::new()
            .with_workspace(temp_dir.path())
            .with_lock_dir(&lock_dir);

        let held = WorkspaceFileLock::acquire_in(&lock_dir, &target, 1_000)
            .await
            .unwrap();

        let params = json!({
            "file_path": "shared.txt",
            "old_string": "line two",
            "new_string": "line TWO (racing edit)"
        });
        let err = tool.execute(params.clone()).await.unwrap_err().to_string();
        assert!(err.contains("file busy"), "unexpected error: {err}");

        // The contended edit must not have touched the file.
        let content = fs::read_to_string(&target).await.unwrap();
        assert_eq!(content, "line one\nline two\n");

        // After the holder releases, the same edit succeeds.
        held.release().await.unwrap();
        tool.execute(params).await.unwrap();
        let content = fs::read_to_string(&target).await.unwrap();
        assert_eq!(content, "line one\nline TWO (racing edit)\n");
    }

    #[tokio::test]
    async fn test_replace_empty_old_string() {
        let temp_dir = TempDir::new().unwrap();
        let tool = EditTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "Hello, World!")
            .await
            .unwrap();

        let params = json!({
            "file_path": "test.txt",
            "old_string": "",
            "new_string": "replacement"
        });
        let result = tool.execute(params).await;

        assert!(result.is_err());
        let error = result.unwrap_err().to_string();
        assert!(error.contains("`mode: \"append\"`"), "{error}");

        // Verify file was not modified
        let content = fs::read_to_string(temp_dir.path().join("test.txt"))
            .await
            .unwrap();
        assert_eq!(content, "Hello, World!");
    }
}
