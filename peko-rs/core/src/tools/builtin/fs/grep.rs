//! Grep tool - Search file contents using regex
//!
//! Content-based file discovery and search for agents. The body of
//! every response is a plain-text `output` string in ripgrep-style
//! formatting, with shape driven by `output_mode`:
//! - `"content"` (default) — `path:line:content\n` per match and
//!   `path-line-content\n` per context line
//! - `"files_with_matches"` — one path per line for files that
//!   contain at least one match
//! - `"count"` — `path:count\n` per file

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use tokio::fs;

use super::read::MAX_CONTENT_BYTES;
use peko_tools_core::{Tool, ToolContext};

/// Bytes of a line shown before it is cut around its match.
const MAX_LINE_BYTES: usize = 1000;

/// The highest `limit` the schema takes.
const MAX_LIMIT: usize = 1000;

/// Grep tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrepArgs {
    /// Regex pattern to search for
    pub pattern: String,
    /// Path to search (file or directory, default: workspace)
    #[serde(default)]
    pub path: Option<String>,
    /// Glob that files found under `path` must match: by name, or by the
    /// path below `path` when it has a `/`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<String>,
    /// Maximum number of lines (`content`) or files (the other modes) to
    /// return (default: 100)
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Include line content in results (default: true). Only consulted
    /// when `output_mode == "content"`; ignored for `files_with_matches`
    /// and `count` modes.
    #[serde(default = "default_true")]
    pub include_content: bool,
    /// Number of context lines before each match (default: 0). Only
    /// consulted when `output_mode == "content"`.
    #[serde(default)]
    pub context_before: usize,
    /// Number of context lines after each match (default: 0). Only
    /// consulted when `output_mode == "content"`.
    #[serde(default)]
    pub context_after: usize,
    /// Number of context lines to show before AND after each match
    /// (shortcut for `context_before` + `context_after` to the same
    /// value). When set, takes precedence over the separate
    /// `context_before` / `context_after` parameters. Only consulted
    /// when `output_mode == "content"`.
    #[serde(default)]
    pub context: Option<usize>,
    /// Case insensitive search (default: false)
    #[serde(default)]
    pub case_insensitive: bool,
    /// Include hidden files (default: false)
    #[serde(default)]
    pub include_hidden: bool,
    /// Include files excluded by .gitignore / .ignore (default: false)
    #[serde(default)]
    pub include_ignored: bool,
    /// Output shape: `"content"` (default) returns per-match records
    /// with line numbers and (optionally) the matching line + context;
    /// `"files_with_matches"` returns just the unique file paths that
    /// contain at least one match; `"count"` returns a `{path: count}`
    /// map of match counts per file.
    #[serde(default = "default_output_mode")]
    pub output_mode: String,
    /// Set by the dispatcher on a search that may see only part of what is
    /// there (see [`super::walk`]). Never from the model.
    #[serde(default, rename = "__search_scope", skip_serializing)]
    pub scope: Option<super::Scope>,
}

fn default_output_mode() -> String {
    "content".to_string()
}

fn default_limit() -> usize {
    100
}

fn default_true() -> bool {
    true
}

/// Grep tool - Search file contents
pub struct GrepTool {
    /// Default workspace directory (for relative paths)
    workspace_dir: Option<PathBuf>,
}

impl GrepTool {
    /// Create a new Grep tool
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

    /// Execute grep search. Files are named from `workspace`.
    async fn grep(&self, args: &GrepArgs, workspace: Option<&Path>) -> Result<serde_json::Value> {
        let pattern = args.pattern.as_str();
        let output_mode = args.output_mode.as_str();
        if !matches!(output_mode, "content" | "files_with_matches" | "count") {
            return Err(anyhow::anyhow!(
                "Invalid output_mode '{output_mode}': expected 'content', 'files_with_matches', or 'count'"
            ));
        }

        // Compile regex
        let regex = if args.case_insensitive {
            Regex::new(&format!("(?i){pattern}"))
        } else {
            Regex::new(pattern)
        }
        .map_err(|e| anyhow::anyhow!("Invalid regex pattern: {e}"))?;

        // Determine search path
        let search_path = args.path.as_deref().map_or_else(
            || {
                self.workspace_dir
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("."))
            },
            |p| self.resolve_path(p),
        );
        let shown_root = super::shown_path(&search_path, workspace);

        let one_file = search_path.is_file();
        let files: Vec<PathBuf> = if one_file {
            vec![search_path.clone()]
        } else if search_path.is_dir() {
            files_under(&search_path, args).await?
        } else {
            return Err(anyhow::anyhow!(
                "Path does not exist: {}",
                search_path.display()
            ));
        };

        let mut output = String::new();
        let mut files_searched = 0usize;
        let mut files_with_matches = 0usize;
        // Lines in `content` mode, files in the others.
        let mut shown = 0usize;
        // What left something out, and what gets the rest.
        let mut cut: Option<&str> = None;
        let at_limit = if args.limit < MAX_LIMIT {
            "raise `limit` or narrow the search"
        } else {
            "`limit` is at its maximum: narrow the search"
        };

        for file in files {
            let text = match fs::read_to_string(&file).await {
                Ok(text) => text,
                Err(e) if one_file && e.kind() == std::io::ErrorKind::InvalidData => {
                    anyhow::bail!(
                        "{} is not UTF-8 text, so it was not searched",
                        file.display()
                    );
                }
                Err(e) if one_file => {
                    return Err(e).with_context(|| format!("Failed to read {}", file.display()));
                }
                // Binary and unreadable files under a folder.
                Err(_) => continue,
            };
            files_searched += 1;
            let lines: Vec<&str> = text.lines().collect();
            let mut hits = (0..lines.len()).filter(|&i| regex.is_match(lines[i]));
            // One file with a match says enough in `files_with_matches`.
            let hits: Vec<usize> = if output_mode == "files_with_matches" {
                hits.next().into_iter().collect()
            } else {
                hits.collect()
            };
            if hits.is_empty() {
                continue;
            }
            if shown == args.limit {
                cut = Some(at_limit);
                break;
            }
            files_with_matches += 1;
            let name = if one_file {
                super::slashed(&shown_root)
            } else {
                super::slashed(&shown_root.join(file.strip_prefix(&search_path).unwrap_or(&file)))
            };
            match output_mode {
                "files_with_matches" => {
                    let _ = writeln!(output, "{name}");
                    shown += 1;
                }
                "count" => {
                    let _ = writeln!(output, "{name}:{}", hits.len());
                    shown += 1;
                }
                _ => {
                    let room = (args.limit - shown).min(hits.len());
                    let whole = write_hits(&mut output, &name, &lines, &hits, room, &regex, args);
                    shown += room;
                    if !whole {
                        cut = Some("the output reached 256 KiB: narrow the search");
                        break;
                    }
                    if room < hits.len() {
                        cut = Some(at_limit);
                        break;
                    }
                }
            }
        }

        // The body of the response is a plain-text `output` string; the
        // JSON envelope keeps the metadata, so callers can drive
        // downstream behavior without re-parsing the output.
        let mut result = serde_json::json!({
            "pattern": pattern,
            "path": search_path.display().to_string(),
            "files_searched": files_searched,
            "files_with_matches": files_with_matches,
            "truncated": cut.is_some(),
            "output_mode": output_mode,
            "output": output,
        });
        if let Some(note) = cut {
            result["note"] = note.into();
        }
        Ok(result)
    }
}

/// The files under `dir` that `args` asks to search, in path order.
async fn files_under(dir: &Path, args: &GrepArgs) -> Result<Vec<PathBuf>> {
    let include = args
        .include
        .as_deref()
        .map(|include| {
            let mut below = include;
            while let Some(rest) = below.strip_prefix("./") {
                below = rest;
            }
            super::glob_matcher(&super::escape_names(dir, below))
                .map(|matcher| (matcher, include.contains('/')))
                .map_err(|e| anyhow::anyhow!("`include` is not a valid glob: {}", e.kind()))
        })
        .transpose()?;
    let found = super::walk(
        dir.to_path_buf(),
        None,
        args.include_hidden,
        args.include_ignored,
        args.scope.clone(),
    )
    .await?;
    Ok(found
        .into_iter()
        .filter(|found| found.metadata.is_file())
        .map(|found| found.path)
        .filter(|path| match &include {
            None => true,
            Some((matcher, true)) => matcher.is_match(path.strip_prefix(dir).unwrap_or(path)),
            Some((matcher, false)) => path.file_name().is_some_and(|name| matcher.is_match(name)),
        })
        .collect())
}

/// Write the first `room` of a file's matching lines (`hits`, by index)
/// with the context `args` asks for, the way ripgrep does: each line once,
/// matches as `path:line:text`, context as `path-line-text`, and `--`
/// between groups that do not touch. False when the output is full.
fn write_hits(
    out: &mut String,
    name: &str,
    lines: &[&str],
    hits: &[usize],
    room: usize,
    regex: &Regex,
    args: &GrepArgs,
) -> bool {
    let (before, after) = args
        .context
        .map_or((args.context_before, args.context_after), |both| {
            (both, both)
        });
    // The first line not written yet; `None` before this file's first.
    let mut next: Option<usize> = None;
    for (n, &hit) in hits[..room].iter().enumerate() {
        let from = hit.saturating_sub(before);
        let start = next.map_or(from, |next| next.max(from));
        // Up to the next match, which writes its own line, shown or not.
        let end = (hit + after + 1)
            .min(hits.get(n + 1).copied().unwrap_or(lines.len()))
            .min(lines.len());
        if before + after > 0 && !out.is_empty() && next != Some(start) {
            out.push_str("--\n");
        }
        for (i, &line) in lines.iter().enumerate().take(end).skip(start) {
            let (mark, text) = if i != hit {
                ('-', cut_line(line, 0))
            } else if args.include_content {
                let at = regex.find(line).map_or(0, |found| found.start());
                (':', cut_line(line, at))
            } else {
                (':', String::new())
            };
            let line = format!("{name}{mark}{}{mark}{text}\n", i + 1);
            if out.len() + line.len() > MAX_CONTENT_BYTES {
                return false;
            }
            out.push_str(&line);
        }
        next = Some(end);
    }
    true
}

/// `line`, or the [`MAX_LINE_BYTES`] of it around byte `at` when it is
/// longer, with `…` at each cut.
fn cut_line(line: &str, at: usize) -> String {
    if line.len() <= MAX_LINE_BYTES {
        return line.to_string();
    }
    let start = at
        .saturating_sub(MAX_LINE_BYTES / 2)
        .min(line.len() - MAX_LINE_BYTES);
    let start = line.floor_char_boundary(start);
    let end = line.floor_char_boundary(start + MAX_LINE_BYTES);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        &line[start..end],
        if end < line.len() { "…" } else { "" }
    )
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &'static str {
        "Grep"
    }

    fn description(&self) -> String {
        r#"Search file contents with a regular expression, line by line. Like ripgrep, hidden files and anything `.gitignore` / `.ignore` files exclude are skipped, and so are files that are not UTF-8 text.

Paths come back relative to the workspace when inside it, absolute otherwise; Read takes them as they are. The result says when `limit` or a 256 KiB cap left something out."#
        .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Regex (Rust syntax: no look-around or backreferences)"
                },
                "path": {
                    "type": "string",
                    "description": "File or folder to search (default: the workspace)"
                },
                "include": {
                    "type": "string",
                    "description": "Glob for the files to search: matches names (`*.{ts,tsx}`), or with a `/` the path below `path` (`src/**/*.rs`). Ignored when `path` is a file"
                },
                "limit": {
                    "type": "integer",
                    "description": "Most lines (`content`) or files (other modes) returned",
                    "default": 100,
                    "minimum": 1,
                    "maximum": MAX_LIMIT
                },
                "include_content": {
                    "type": "boolean",
                    "description": "`content` mode: false gives only path and line number",
                    "default": true
                },
                "context_before": {
                    "type": "integer",
                    "description": "Lines shown before each match",
                    "default": 0,
                    "minimum": 0,
                    "maximum": 10
                },
                "context_after": {
                    "type": "integer",
                    "description": "Lines shown after each match",
                    "default": 0,
                    "minimum": 0,
                    "maximum": 10
                },
                "context": {
                    "type": "integer",
                    "description": "Lines shown before and after each match; overrides context_before and context_after",
                    "minimum": 0,
                    "maximum": 10
                },
                "case_insensitive": {
                    "type": "boolean",
                    "description": "Case-insensitive search",
                    "default": false
                },
                "include_hidden": {
                    "type": "boolean",
                    "description": "Search hidden files too",
                    "default": false
                },
                "include_ignored": {
                    "type": "boolean",
                    "description": "Search files excluded by .gitignore / .ignore",
                    "default": false
                },
                "output_mode": {
                    "type": "string",
                    "description": "content: `path:line:text` per match, `path-line-text` per context line, `--` between groups, a line over 1000 bytes cut around its match. files_with_matches: a path per line. count: `path:matching lines`",
                    "enum": ["content", "files_with_matches", "count"],
                    "default": "content"
                }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, params: serde_json::Value) -> Result<serde_json::Value> {
        let args: GrepArgs = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;

        self.grep(&args, self.workspace_dir.as_deref()).await
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<serde_json::Value> {
        let args: GrepArgs = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;
        let workspace = ctx.workspace.as_deref().map(Path::new);
        self.grep(&args, workspace.or(self.workspace_dir.as_deref()))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    /// Parse a ripgrep-style `output` string into `(path, line, content)`
    /// tuples. Skips blank lines.
    ///
    /// Context lines (`path-line-content`) are read the same way.
    ///
    /// Handles Windows absolute paths (`C:/...` or `C:\...`) so the
    /// drive-letter colon is not mistaken for the field separator.
    fn parse_ripgrep_output(s: &str) -> Vec<(String, u64, String)> {
        fn split_one_line(l: &str) -> (String, u64, String) {
            // Strip a leading Windows drive letter (e.g. `C:`) before
            // looking for the path/line separator, then put it back.
            let (prefix, rest) =
                if l.len() >= 2 && l.as_bytes()[1] == b':' && l.as_bytes()[0].is_ascii_alphabetic()
                {
                    (&l[..2], if l.len() == 2 { "" } else { &l[2..] })
                } else {
                    ("", l)
                };

            // The tests' paths have no `-` or `:` of their own.
            if let Some(sep) = rest.find([':', '-']) {
                let path = format!("{}{}", prefix, &rest[..sep]);
                let rest = &rest[sep + 1..];
                if let Some(sep2) = rest.find([':', '-']) {
                    let line = rest[..sep2].parse().unwrap_or(0);
                    let content = rest[sep2 + 1..].to_string();
                    return (path, line, content);
                }
            }
            (l.to_string(), 0, String::new())
        }

        s.lines()
            .filter(|l| !l.is_empty())
            .map(split_one_line)
            .collect()
    }

    /// Matches come back ordered by file, then line, and the limit holds
    /// across files.
    #[tokio::test]
    async fn matches_order_by_file_then_line_and_limit_spans_files() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("a.txt"), "x\nx\nhit a3\nhit a4\n")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("b.txt"), "hit b1\nhit b2\nhit b3\n")
            .await
            .unwrap();

        let all = tool.execute(json!({"pattern": "hit"})).await.unwrap();
        let entries = parse_ripgrep_output(all["output"].as_str().unwrap());
        let order: Vec<_> = entries
            .iter()
            .map(|(path, line, _)| (path.rsplit('/').next().unwrap().to_string(), *line))
            .collect();
        assert_eq!(
            order,
            [
                ("a.txt".into(), 3),
                ("a.txt".into(), 4),
                ("b.txt".into(), 1),
                ("b.txt".into(), 2),
                ("b.txt".into(), 3)
            ]
        );

        let limited = tool
            .execute(json!({"pattern": "hit", "limit": 3}))
            .await
            .unwrap();
        assert_eq!(
            parse_ripgrep_output(limited["output"].as_str().unwrap()).len(),
            3
        );
    }

    #[tokio::test]
    async fn test_grep_single_file() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        // Create test file
        fs::write(
            temp_dir.path().join("test.txt"),
            "Hello, World!\nHello, Rust!\nGoodbye!",
        )
        .await
        .unwrap();

        let params = json!({
            "pattern": "Hello",
            "path": "test.txt"
        });
        let result = tool.execute(params).await.unwrap();

        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 2);
        assert!(entries[0].0.ends_with("test.txt"));
        assert_eq!(entries[0].1, 1);
        assert_eq!(entries[0].2, "Hello, World!");
        assert_eq!(entries[1].1, 2);
    }

    #[tokio::test]
    async fn test_grep_directory() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        // Create test files
        fs::write(temp_dir.path().join("file1.rs"), "fn main() {}")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("file2.rs"), "fn helper() {}")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("file.txt"), "fn not searched")
            .await
            .unwrap();

        let params = json!({
            "pattern": "fn ",
            "include": "*.rs"
        });
        let result = tool.execute(params).await.unwrap();

        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 2);
        assert_eq!(result["files_searched"], 2);
        assert_eq!(result["files_with_matches"], 2);
    }

    #[tokio::test]
    async fn test_grep_case_insensitive() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "HELLO\nhello\nHello")
            .await
            .unwrap();

        // Case sensitive (default)
        let params = json!({
            "pattern": "hello",
            "path": "test.txt"
        });
        let result = tool.execute(params).await.unwrap();
        assert_eq!(
            parse_ripgrep_output(result["output"].as_str().unwrap()).len(),
            1
        );

        // Case insensitive
        let params = json!({
            "pattern": "hello",
            "path": "test.txt",
            "case_insensitive": true
        });
        let result = tool.execute(params).await.unwrap();
        assert_eq!(
            parse_ripgrep_output(result["output"].as_str().unwrap()).len(),
            3
        );
    }

    #[tokio::test]
    async fn test_grep_with_context() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(
            temp_dir.path().join("test.txt"),
            "line1\nline2\nline3\nline4\nline5",
        )
        .await
        .unwrap();

        let params = json!({
            "pattern": "line3",
            "path": "test.txt",
            "context_before": 1,
            "context_after": 1
        });
        let result = tool.execute(params).await.unwrap();

        // Output is 3 ripgrep lines: the context_before line, the
        // match line, and the context_after line.
        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].1, 2);
        assert_eq!(entries[0].2, "line2");
        assert_eq!(entries[1].1, 3);
        assert_eq!(entries[1].2, "line3");
        assert_eq!(entries[2].1, 4);
        assert_eq!(entries[2].2, "line4");
    }

    #[tokio::test]
    async fn test_grep_regex() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(
            temp_dir.path().join("test.txt"),
            "fn foo()\nfn bar()\nstruct Baz",
        )
        .await
        .unwrap();

        let params = json!({
            "pattern": "^fn ",
            "path": "test.txt"
        });
        let result = tool.execute(params).await.unwrap();

        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 2);
    }

    #[tokio::test]
    async fn test_grep_limit() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        // Create file with many matches
        let content: String = (0..100).fold(String::new(), |mut acc, i| {
            use std::fmt::Write;
            let _ = writeln!(acc, "line{i}");
            acc
        });
        fs::write(temp_dir.path().join("test.txt"), content)
            .await
            .unwrap();

        let params = json!({
            "pattern": "line",
            "path": "test.txt",
            "limit": 10
        });
        let result = tool.execute(params).await.unwrap();

        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 10);
        assert_eq!(result["truncated"], true);
    }

    #[tokio::test]
    async fn test_grep_invalid_regex() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        let params = json!({"pattern": "[invalid"});
        let result = tool.execute(params).await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Invalid regex"));
    }

    #[tokio::test]
    async fn test_grep_context_param_sets_both_sides() {
        // The combined `context` parameter:
        // it sets both before and after to the same value. When
        // `context` is set, it takes precedence over the separate
        // `context_before` / `context_after` fields.
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(
            temp_dir.path().join("test.txt"),
            "line1\nline2\nTARGET\nline4\nline5",
        )
        .await
        .unwrap();

        let result = tool
            .execute(json!({
                "pattern": "TARGET",
                "path": "test.txt",
                "context": 1
            }))
            .await
            .unwrap();

        // Output should be 3 ripgrep lines: line2 (before), TARGET
        // (match), line4 (after).
        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].1, 2);
        assert_eq!(entries[0].2, "line2");
        assert_eq!(entries[1].1, 3);
        assert_eq!(entries[1].2, "TARGET");
        assert_eq!(entries[2].1, 4);
        assert_eq!(entries[2].2, "line4");
    }

    #[tokio::test]
    async fn test_grep_context_param_overrides_separate() {
        // When `context` is set, the separate `context_before` /
        // `context_after` values must be ignored.
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("test.txt"), "a\nb\nTARGET\nd\ne")
            .await
            .unwrap();

        let result = tool
            .execute(json!({
                "pattern": "TARGET",
                "path": "test.txt",
                "context": 1,
                "context_before": 5,
                "context_after": 5,
            }))
            .await
            .unwrap();

        let entries = parse_ripgrep_output(result["output"].as_str().unwrap());
        assert_eq!(entries.len(), 3);
        // 'b' and 'd' — one line of context each side, not five.
        assert_eq!(entries[0].2, "b");
        assert_eq!(entries[2].2, "d");
    }

    fn seed(dir: &std::path::Path, files: &[(&str, &str)]) {
        for (file, contents) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    /// A cut search names what cut it, and advises raising `limit` only
    /// when that would show more.
    #[tokio::test]
    async fn a_cut_search_says_what_to_do_next() {
        let temp_dir = TempDir::new().unwrap();
        let wide = format!("hit {}\n", "x".repeat(900)).repeat(600);
        let many = "hit\n".repeat(1001);
        seed(temp_dir.path(), &[("wide.txt", &wide), ("many.txt", &many)]);
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        for (file, limit, expected) in [
            ("many.txt", 10, Some("raise `limit`")),
            ("many.txt", 1000, Some("`limit` is at its maximum")),
            ("wide.txt", 1000, Some("256 KiB: narrow the search")),
            ("wide.txt", 500, Some("256 KiB: narrow the search")),
        ] {
            let result = tool
                .execute(json!({"pattern": "hit", "path": file, "limit": limit}))
                .await
                .unwrap();
            assert_eq!(result["truncated"], true, "{file} {limit}");
            let note = result["note"].as_str().unwrap();
            assert!(
                expected.is_some_and(|e| note.contains(e)),
                "{file} {limit}: {note}"
            );
        }
        let whole = tool
            .execute(json!({"pattern": "hit x", "path": "wide.txt", "output_mode": "count"}))
            .await
            .unwrap();
        assert_eq!(whole["truncated"], false);
        assert!(whole.get("note").is_none(), "{whole}");
    }

    /// `include` takes braces and paths, and a pattern that cannot be read
    /// is an error rather than an empty result.
    #[tokio::test]
    async fn include_takes_braces_and_paths_and_refuses_a_bad_glob() {
        let temp_dir = TempDir::new().unwrap();
        seed(
            temp_dir.path(),
            &[
                ("a.ts", "hit\n"),
                ("src/b.tsx", "hit\n"),
                ("src/deep/c.rs", "hit\n"),
                ("d.rs", "hit\n"),
                ("web/[id]/e.ts", "hit\n"),
                ("web/[id]/[slug].vue", "hit\n"),
                ("web/s.vue", "hit\n"),
            ],
        );
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        for (include, expected) in [
            ("*.{ts,tsx}", "a.ts\nsrc/b.tsx\nweb/[id]/e.ts\n"),
            ("./src/**/*.rs", "src/deep/c.rs\n"),
            ("./*.rs", "d.rs\n"),
            ("web/[id]/*.ts", "web/[id]/e.ts\n"),
            ("[slug].vue", "web/[id]/[slug].vue\nweb/s.vue\n"),
            ("**/[id]/[slug].vue", "web/[id]/[slug].vue\n"),
            ("src/**/*.rs", "src/deep/c.rs\n"),
            ("src/*", "src/b.tsx\n"),
            ("**/*.rs", "d.rs\nsrc/deep/c.rs\n"),
        ] {
            let result = tool
                .execute(json!({"pattern": "hit", "include": include, "output_mode": "files_with_matches"}))
                .await
                .unwrap();
            assert_eq!(result["output"], expected, "{include}");
        }
        let error = tool
            .execute(json!({"pattern": "hit", "include": "[id].{ts"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("`include` is not a valid glob: unclosed alternate group"),
            "{error}"
        );
    }

    /// `limit` counts files in the two file modes: a file with many matches
    /// hides no other, and its count is complete.
    #[tokio::test]
    async fn limit_counts_files_outside_content_mode() {
        let temp_dir = TempDir::new().unwrap();
        let many = "hit\n".repeat(50);
        seed(
            temp_dir.path(),
            &[("a", &many), ("b", "hit\n"), ("c", "hit\n")],
        );
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        for (mode, limit, output, truncated) in [
            ("files_with_matches", 3, "a\nb\nc\n", false),
            ("files_with_matches", 2, "a\nb\n", true),
            ("count", 3, "a:50\nb:1\nc:1\n", false),
            ("count", 1, "a:50\n", true),
        ] {
            let result = tool
                .execute(json!({"pattern": "hit", "output_mode": mode, "limit": limit}))
                .await
                .unwrap();
            assert_eq!(result["output"], output, "{mode} {limit}");
            assert_eq!(result["truncated"], truncated, "{mode} {limit}");
        }
        // Exactly `limit` lines is everything there is.
        for (limit, truncated) in [(52, false), (51, true)] {
            let result = tool
                .execute(json!({"pattern": "hit", "limit": limit}))
                .await
                .unwrap();
            assert_eq!(result["output"].as_str().unwrap().lines().count(), limit);
            assert_eq!(result["truncated"], truncated, "{limit}");
        }
    }

    /// Every line once, matches told from context, and a break between
    /// groups that do not touch.
    #[tokio::test]
    async fn context_is_merged_and_marked() {
        let temp_dir = TempDir::new().unwrap();
        seed(
            temp_dir.path(),
            &[("f", "1\nhit 2\nhit 3\n4\n5\n6\nhit 7\n"), ("g", "hit\n")],
        );
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        let result = tool
            .execute(json!({"pattern": "hit", "context": 1}))
            .await
            .unwrap();
        assert_eq!(
            result["output"],
            "f-1-1\nf:2:hit 2\nf:3:hit 3\nf-4-4\n--\nf-6-6\nf:7:hit 7\n--\ng:1:hit\n"
        );
        // A match left out by `limit` is not passed off as context.
        let result = tool
            .execute(json!({"pattern": "hit", "context": 2, "limit": 1}))
            .await
            .unwrap();
        assert_eq!(result["output"], "f-1-1\nf:2:hit 2\n");
        assert_eq!(result["truncated"], true);
    }

    /// A long line is cut around its match, and the whole output stops at
    /// Read's cap.
    #[tokio::test]
    async fn long_lines_and_long_output_are_cut() {
        let temp_dir = TempDir::new().unwrap();
        let long = format!("{}needle{}", "é".repeat(5000), "x".repeat(5000));
        seed(temp_dir.path(), &[("min.js", &format!("{long}\nafter\n"))]);
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        let result = tool
            .execute(json!({"pattern": "needle", "context": 1}))
            .await
            .unwrap();
        let output = result["output"].as_str().unwrap();
        assert!(output.starts_with("min.js:1:…é"), "{output}");
        assert!(output.contains("éneedlex"), "{output}");
        assert!(output.ends_with("x…\nmin.js-2-after\n"), "{output}");
        assert!(output.len() < 1100, "{}", output.len());
        assert_eq!(result["truncated"], false);

        seed(
            temp_dir.path(),
            &[("min.js", &format!("{long}\n").repeat(400))],
        );
        let result = tool
            .execute(json!({"pattern": "needle", "limit": 1000}))
            .await
            .unwrap();
        let output = result["output"].as_str().unwrap();
        assert!(output.len() <= MAX_CONTENT_BYTES, "{}", output.len());
        assert!(output.len() > MAX_CONTENT_BYTES - 2000, "{}", output.len());
        assert_eq!(result["truncated"], true);
    }

    /// A file named outright that cannot be searched is an error, not "no
    /// match"; under a folder it is skipped and not counted.
    #[tokio::test]
    async fn a_file_that_is_not_text_is_not_reported_as_searched() {
        let temp_dir = TempDir::new().unwrap();
        seed(temp_dir.path(), &[("a.txt", "total\n")]);
        std::fs::write(temp_dir.path().join("data.xlsx"), b"PK\xFF\0total").unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        let error = tool
            .execute(json!({"pattern": "total", "path": "data.xlsx"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("data.xlsx is not UTF-8 text"), "{error}");
        let result = tool.execute(json!({"pattern": "total"})).await.unwrap();
        assert_eq!(result["files_searched"], 1, "{result}");
        assert_eq!(result["output"], "a.txt:1:total\n");
    }

    /// Files in the caller's workspace are named relative to it, wherever
    /// the search starts; others are absolute.
    #[tokio::test]
    async fn files_are_named_from_the_callers_workspace() {
        let shared = TempDir::new().unwrap();
        let peko = TempDir::new().unwrap();
        seed(peko.path(), &[("kb/MEMORY.md", "hit\n")]);
        seed(shared.path(), &[("other.md", "hit\n")]);
        let tool = GrepTool::new().with_workspace(shared.path());
        let ctx = ToolContext::default_for_tool("Grep")
            .with_workspace(peko.path().to_string_lossy().into_owned());
        let resolved = peko.path().canonicalize().unwrap();
        for path in [
            peko.path().to_path_buf(),
            peko.path().join("kb"),
            peko.path().join("kb/MEMORY.md"),
            // A path checked by the floor may arrive resolved.
            resolved.join("kb"),
        ] {
            let result = tool
                .execute_with_context(json!({"pattern": "hit", "path": path}), &ctx)
                .await
                .unwrap();
            assert_eq!(
                result["output"],
                "kb/MEMORY.md:1:hit\n",
                "{}",
                path.display()
            );
        }
        let result = tool
            .execute_with_context(json!({"pattern": "hit", "path": shared.path()}), &ctx)
            .await
            .unwrap();
        let other = super::super::slashed(&shared.path().join("other.md"));
        assert_eq!(result["output"], format!("{other}:1:hit\n"));
    }

    #[tokio::test]
    async fn test_grep_output_mode_files_with_matches() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(temp_dir.path().join("a.rs"), "fn alpha() {}\nfn beta() {}")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("b.rs"), "fn gamma() {}")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("c.txt"), "no match here")
            .await
            .unwrap();

        let result = tool
            .execute(json!({
                "pattern": "fn ",
                "include": "*.rs",
                "output_mode": "files_with_matches"
            }))
            .await
            .unwrap();

        let out = result["output"].as_str().unwrap();
        let lines: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(result["files_with_matches"], 2);
        // No line-level fields when in files_with_matches mode.
        assert!(result.get("matches").is_none());
        assert!(result.get("files").is_none());
    }

    #[tokio::test]
    async fn test_grep_output_mode_count() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());

        fs::write(
            temp_dir.path().join("a.rs"),
            "fn a() {}\nfn b() {}\nfn c() {}",
        )
        .await
        .unwrap();
        fs::write(temp_dir.path().join("b.rs"), "fn d() {}")
            .await
            .unwrap();

        let result = tool
            .execute(json!({
                "pattern": "fn ",
                "include": "*.rs",
                "output_mode": "count"
            }))
            .await
            .unwrap();

        // Output is two lines, each `path:count\n`.
        let out = result["output"].as_str().unwrap();
        let entries: Vec<(String, u64)> = out
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let (p, c) = l.rsplit_once(':').unwrap();
                (p.to_string(), c.parse().unwrap())
            })
            .collect();
        assert_eq!(entries.len(), 2);
        let a = entries.iter().find(|(p, _)| p.ends_with("a.rs")).unwrap();
        let b = entries.iter().find(|(p, _)| p.ends_with("b.rs")).unwrap();
        assert_eq!(a.1, 3);
        assert_eq!(b.1, 1);
        assert!(result.get("counts").is_none());
    }

    #[tokio::test]
    async fn test_grep_output_mode_invalid() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        let result = tool
            .execute(json!({"pattern": "x", "output_mode": "bogus"}))
            .await;
        assert!(result.is_err());
    }

    /// Like ripgrep: files excluded by .gitignore / .ignore are not
    /// searched — in or out of a git repository — unless asked for.
    #[tokio::test]
    async fn ignored_files_are_not_searched_unless_requested() {
        let temp_dir = TempDir::new().unwrap();
        for (file, contents) in [
            (".gitignore", "node_modules/\n"),
            ("src/app.js", "needle\n"),
            ("node_modules/lib/index.js", "needle\n"),
            ("vendor/.ignore", "copy.js\n"),
            ("vendor/copy.js", "needle\n"),
        ] {
            let path = temp_dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        let result = tool
            .execute(json!({"pattern": "needle", "output_mode": "files_with_matches"}))
            .await
            .unwrap();
        // Workspace-relative, ready for Read.
        assert_eq!(result["output"], "src/app.js\n", "{result}");

        let result = tool
            .execute(json!({"pattern": "needle", "output_mode": "files_with_matches", "include_ignored": true}))
            .await
            .unwrap();
        assert_eq!(result["files_with_matches"], 3, "{result}");
    }

    #[tokio::test]
    async fn test_grep_include_hidden_searches_dotfiles_and_dot_dirs() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        fs::create_dir_all(temp_dir.path().join(".git"))
            .await
            .unwrap();
        fs::write(temp_dir.path().join("visible.txt"), "TOKEN")
            .await
            .unwrap();
        fs::write(temp_dir.path().join(".env"), "TOKEN")
            .await
            .unwrap();
        fs::write(temp_dir.path().join(".git").join("config"), "TOKEN")
            .await
            .unwrap();

        let files = |result: serde_json::Value| result["files_with_matches"].clone();
        let default = tool
            .execute(json!({"pattern": "TOKEN", "output_mode": "files_with_matches"}))
            .await
            .unwrap();
        assert_eq!(
            files(default),
            1,
            "dotfiles and dot-dirs skipped by default"
        );
        let hidden = tool
            .execute(json!({
                "pattern": "TOKEN",
                "output_mode": "files_with_matches",
                "include_hidden": true
            }))
            .await
            .unwrap();
        assert_eq!(files(hidden), 3);
    }

    #[tokio::test]
    async fn test_grep_include_content_false_omits_line_text() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GrepTool::new().with_workspace(temp_dir.path());
        fs::write(temp_dir.path().join("a.txt"), "first\nsecret line\n")
            .await
            .unwrap();

        let with = tool.execute(json!({"pattern": "secret"})).await.unwrap();
        let with = with["output"].as_str().unwrap().to_string();
        assert!(with.ends_with("a.txt:2:secret line\n"), "{with}");

        let without = tool
            .execute(json!({"pattern": "secret", "include_content": false}))
            .await
            .unwrap();
        let without = without["output"].as_str().unwrap().to_string();
        assert!(without.ends_with("a.txt:2:\n"), "location only: {without}");
        assert!(!without.contains("secret"), "{without}");
    }
}
