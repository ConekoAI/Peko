//! Glob tool - List files matching patterns
//!
//! Granular directory listing with pattern matching support.

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use peko_tools_core::{Tool, ToolContext};

/// Glob tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobArgs {
    /// Pattern to match (glob syntax, e.g., "src/**/*.rs")
    pub pattern: String,
    /// Working directory for relative patterns; relative paths resolve
    /// against the agent's workspace, absolute paths are used as-is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Include hidden files (starting with .)
    #[serde(default)]
    pub include_hidden: bool,
    /// Include files excluded by .gitignore / .ignore
    #[serde(default)]
    pub include_ignored: bool,
    /// Include directories in results
    #[serde(default)]
    pub include_dirs: bool,
    /// Limit number of results (default: 1000)
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Set by the dispatcher on a search that may see only part of what is
    /// there (see [`super::walk`]). Never from the model.
    #[serde(default, rename = "__search_scope", skip_serializing)]
    pub scope: Option<super::Scope>,
}

fn default_limit() -> usize {
    1000
}

/// Glob tool - Find files matching patterns
pub struct GlobTool {
    /// Default workspace directory (for relative paths)
    workspace_dir: Option<PathBuf>,
}

impl GlobTool {
    /// Create a new Glob tool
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

    /// Resolve the search directory - expands `~`, then converts relative
    /// paths to absolute using workspace.
    fn resolve_directory(&self, path: Option<&str>) -> PathBuf {
        if let Some(dir) = path {
            let path = crate::tools::builtin::paths::expand_tilde(dir);
            if path.is_absolute() {
                path
            } else if let Some(ref workspace) = self.workspace_dir {
                workspace.join(path)
            } else {
                path
            }
        } else if let Some(ref workspace) = self.workspace_dir {
            workspace.clone()
        } else {
            PathBuf::from(".")
        }
    }

    /// Execute glob pattern matching. Entries are named from `workspace`.
    async fn glob(&self, args: GlobArgs, workspace: Option<&Path>) -> Result<serde_json::Value> {
        let base_dir = self.resolve_directory(args.path.as_deref());
        if !base_dir.exists() {
            anyhow::bail!("`path` {} does not exist", base_dir.display());
        }
        let search_root = start(&base_dir, &args.pattern);
        let (_, rest) = split_pattern(&args.pattern);
        let matcher =
            super::glob_matcher(&super::escape_names(&search_root, rest)).map_err(|e| {
                anyhow::anyhow!("Invalid glob pattern '{}': {}", args.pattern, e.kind())
            })?;
        let shown_root = super::shown_path(&search_root, workspace);
        if !search_root.exists() {
            return Ok(serde_json::json!({
                "entries": [],
                "total_matched": 0,
                "returned": 0,
                "truncated": false,
                "note": format!("`{}` does not exist", super::slashed(&shown_root)),
            }));
        }
        // Without `**` a match is exactly as deep as the pattern.
        let depth = (!rest.contains("**")).then(|| rest.split(std::path::is_separator).count());

        let found = super::walk(
            search_root.clone(),
            depth,
            args.include_hidden,
            args.include_ignored,
            args.scope,
        )
        .await?;

        let mut entries = Vec::new();
        let mut matched = 0usize;
        for found in found {
            let is_dir = found.metadata.is_dir();
            let below_root = found.path.strip_prefix(&search_root).unwrap_or(&found.path);
            // A directory counts as a match only when directories are
            // returned, so `total_matched` / `truncated` describe the
            // entries the caller can actually get.
            if (is_dir && !args.include_dirs) || !matcher.is_match(below_root) {
                continue;
            }
            matched += 1;
            if entries.len() < args.limit {
                let mut entry = serde_json::json!({
                    "path": super::slashed(&shown_root.join(below_root)),
                    "size_bytes": if is_dir { None } else { Some(found.metadata.len()) },
                    "modified_at": found.metadata.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| chrono::DateTime::from_timestamp(d.as_secs() as i64, 0))
                        .map(|dt| dt.map(|d| d.to_rfc3339()).unwrap_or_default()),
                });
                if args.include_dirs {
                    entry["type"] = if is_dir { "dir" } else { "file" }.into();
                }
                entries.push(entry);
            }
        }

        let truncated = matched > args.limit;

        Ok(serde_json::json!({
            "entries": entries,
            "total_matched": matched,
            "returned": entries.len(),
            "truncated": truncated,
        }))
    }
}

/// Where a search for `pattern` in `base` starts: the folder the pattern
/// names outright.
pub(crate) fn start(base: &Path, pattern: &str) -> PathBuf {
    match split_pattern(pattern) {
        ("", _) => base.to_path_buf(),
        (folder, _) => base.join(folder),
    }
}

/// Split a pattern into the folder it names outright and the part to match
/// below that folder: `skills/*/SKILL.md` is `skills/` and `*/SKILL.md`.
/// The last segment is always matched, wildcard or not. A segment with
/// braces is never part of the folder, so a `..` inside them climbs nowhere.
fn split_pattern(pattern: &str) -> (&str, &str) {
    let pattern = pattern.trim_end_matches(std::path::is_separator);
    let wildcard = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    let split = pattern[..wildcard]
        .rfind(std::path::is_separator)
        .map_or(0, |i| i + 1);
    match pattern.split_at(split) {
        (folder, "" | ".") => (folder, "*"),
        parts => parts,
    }
}

impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &'static str {
        "Glob"
    }

    fn description(&self) -> String {
        r#"Find files by glob pattern.

`*` and `?` match within one path segment, `{a,b}` either alternative, `**` any number of folders: `*.toml` (that folder only), `skills/*/SKILL.md`, `src/**/*.{ts,tsx}`. Like ripgrep, the search skips hidden names and anything `.gitignore` / `.ignore` files exclude.

Returns `{entries, total_matched, returned, truncated}` in path order; each entry has `path` (relative to the workspace when inside it, absolute otherwise; Read takes it as it is), `size_bytes` and `modified_at`."#
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern, relative to `path`"
                },
                "path": {
                    "type": "string",
                    "description": "Folder to search (default: the workspace)"
                },
                "include_hidden": {
                    "type": "boolean",
                    "description": "Include names starting with `.`",
                    "default": false
                },
                "include_ignored": {
                    "type": "boolean",
                    "description": "Include files excluded by .gitignore / .ignore",
                    "default": false
                },
                "include_dirs": {
                    "type": "boolean",
                    "description": "Include folders; each entry then has a `type`, file or dir",
                    "default": false
                },
                "limit": {
                    "type": "integer",
                    "description": "Most entries returned",
                    "default": 1000,
                    "minimum": 1,
                    "maximum": 10000
                }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, params: serde_json::Value) -> Result<serde_json::Value> {
        let args = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;
        self.glob(args, self.workspace_dir.as_deref()).await
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<serde_json::Value> {
        let args = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;
        let workspace = ctx.workspace.as_deref().map(Path::new);
        self.glob(args, workspace.or(self.workspace_dir.as_deref()))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio::fs;

    #[tokio::test]
    async fn test_glob_simple_pattern() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());

        // Create test files
        fs::write(temp_dir.path().join("file1.rs"), "")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("file2.rs"), "")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("file.txt"), "")
            .await
            .unwrap();

        let params = json!({"pattern": "*.rs"});
        let result = tool.execute(params).await.unwrap();

        let entries = result["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);

        let names: Vec<&str> = entries
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"file1.rs"));
        assert!(names.contains(&"file2.rs"));
    }

    #[tokio::test]
    async fn test_glob_recursive_pattern() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());

        // Create nested files
        fs::create_dir_all(temp_dir.path().join("src/components"))
            .await
            .unwrap();
        fs::write(temp_dir.path().join("src/main.rs"), "")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("src/lib.rs"), "")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("src/components/mod.rs"), "")
            .await
            .unwrap();

        let params = json!({"pattern": "src/**/*.rs"});
        let result = tool.execute(params).await.unwrap();

        let entries = result["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
    }

    /// A directory that itself matches a `**` pattern is searched too, and
    /// counts as a match only when directories are returned.
    #[tokio::test]
    async fn test_glob_recurses_into_matching_directories() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        fs::create_dir_all(temp_dir.path().join("a/tests"))
            .await
            .unwrap();
        fs::write(temp_dir.path().join("a/tests/test_x.rs"), "")
            .await
            .unwrap();
        fs::write(temp_dir.path().join("test_y.rs"), "")
            .await
            .unwrap();

        let files = tool.execute(json!({"pattern": "**/test*"})).await.unwrap();
        let paths: Vec<_> = files["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap().replace('\\', "/"))
            .collect();
        assert_eq!(paths, ["a/tests/test_x.rs", "test_y.rs"], "{files}");
        assert_eq!(files["total_matched"], 2, "{files}");

        let with_dirs = tool
            .execute(json!({"pattern": "**/test*", "include_dirs": true}))
            .await
            .unwrap();
        assert_eq!(with_dirs["returned"], 3, "{with_dirs}");
        assert_eq!(with_dirs["total_matched"], 3, "{with_dirs}");
    }

    /// Exactly `limit` matches is a complete result, not a truncated one.
    #[tokio::test]
    async fn exactly_limit_matches_is_not_truncated() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        for name in ["a.rs", "b.rs"] {
            fs::write(temp_dir.path().join(name), "").await.unwrap();
        }
        let exact = tool
            .execute(json!({"pattern": "*.rs", "limit": 2}))
            .await
            .unwrap();
        assert_eq!(exact["truncated"], false, "{exact}");
        let over = tool
            .execute(json!({"pattern": "*.rs", "limit": 1}))
            .await
            .unwrap();
        assert_eq!(over["truncated"], true, "{over}");
    }

    fn touch(root: &std::path::Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn paths(result: &serde_json::Value) -> Vec<String> {
        result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_string())
            .collect()
    }

    /// After `**`, the pattern matches each path below the search root, so
    /// a directory segment narrows the match; every `**` counts.
    #[tokio::test]
    async fn recursive_patterns_match_paths_below_the_root() {
        let temp_dir = TempDir::new().unwrap();
        for file in [
            "tests/a.py",
            "pkg/tests/b.py",
            "pkg/tests/deep/c.py",
            "pkg/src/d.py",
            "a/b/c/e.rs",
            "a/x/f.rs",
        ] {
            touch(temp_dir.path(), file, "");
        }
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        let result = tool
            .execute(json!({"pattern": "**/tests/*.py"}))
            .await
            .unwrap();
        assert_eq!(paths(&result), ["pkg/tests/b.py", "tests/a.py"]);
        let result = tool
            .execute(json!({"pattern": "a/**/b/**/*.rs"}))
            .await
            .unwrap();
        assert_eq!(
            paths(&result),
            ["a/b/c/e.rs"],
            "paths start at the base directory"
        );
        let result = tool
            .execute(json!({"pattern": "**/b/**/*.rs"}))
            .await
            .unwrap();
        assert_eq!(paths(&result), ["a/b/c/e.rs"]);
        let error = tool
            .execute(json!({"pattern": "**/[.py"}))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Invalid glob pattern"),
            "{error}"
        );
    }

    /// Files excluded by .gitignore / .ignore stay out of results — in or
    /// out of a git repository — unless `include_ignored` asks for them.
    #[tokio::test]
    async fn ignored_files_are_skipped_unless_requested() {
        let temp_dir = TempDir::new().unwrap();
        touch(temp_dir.path(), ".gitignore", "target/\n*.log\n");
        touch(temp_dir.path(), "sub/.ignore", "generated.rs\n");
        for file in [
            "src/main.rs",
            "target/debug/build.rs",
            "app.log",
            "sub/generated.rs",
            "sub/kept.rs",
        ] {
            touch(temp_dir.path(), file, "");
        }
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        let result = tool.execute(json!({"pattern": "**/*"})).await.unwrap();
        assert_eq!(paths(&result), ["src/main.rs", "sub/kept.rs"]);
        let result = tool
            .execute(json!({"pattern": "**/*", "include_ignored": true}))
            .await
            .unwrap();
        assert_eq!(
            paths(&result),
            [
                "app.log",
                "src/main.rs",
                "sub/generated.rs",
                "sub/kept.rs",
                "target/debug/build.rs"
            ]
        );
    }

    #[tokio::test]
    async fn test_glob_include_hidden() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());

        // Create hidden and normal files
        fs::write(temp_dir.path().join("visible.txt"), "")
            .await
            .unwrap();
        #[cfg(unix)]
        fs::write(temp_dir.path().join(".hidden"), "")
            .await
            .unwrap();

        // Without include_hidden
        let params = json!({"pattern": "*"});
        let result = tool.execute(params).await.unwrap();
        let entries = result["entries"].as_array().unwrap();

        // On Unix: 1 file (excluding .hidden), on Windows: depends
        if cfg!(unix) {
            assert_eq!(entries.len(), 1);
        }

        // With include_hidden
        #[cfg(unix)]
        {
            let params = json!({"pattern": "*", "include_hidden": true});
            let result = tool.execute(params).await.unwrap();
            let entries = result["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 2);
        }
    }

    #[tokio::test]
    async fn test_glob_limit() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());

        // Create many files
        for i in 0..10 {
            fs::write(temp_dir.path().join(format!("file{i}.txt")), "")
                .await
                .unwrap();
        }

        let params = json!({"pattern": "*.txt", "limit": 5});
        let result = tool.execute(params).await.unwrap();

        let entries = result["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 5);
        assert_eq!(result["total_matched"], 10);
        assert_eq!(result["truncated"], true);
    }

    #[tokio::test]
    async fn test_glob_nonexistent_directory() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());

        // A folder the pattern names may simply not be there yet.
        let result = tool.execute(json!({"pattern": "hooks/**"})).await.unwrap();
        assert_eq!(result["total_matched"], 0);
        assert_eq!(result["note"], "`hooks` does not exist");

        let error = tool
            .execute(json!({"pattern": "*", "path": "nonexistent"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("`path`") && error.contains("does not exist"),
            "{error}"
        );
    }

    /// Wildcards work in any segment, with braces, and match no deeper
    /// than the pattern unless it has `**`.
    #[tokio::test]
    async fn wildcards_work_in_any_segment() {
        let temp_dir = TempDir::new().unwrap();
        let workspace = temp_dir.path().join("ws");
        for file in [
            "skills/a/SKILL.md",
            "skills/b/SKILL.md",
            "skills/b/pages/SKILL.md",
            "src/x.ts",
            "src/y.tsx",
            "src/z.rs",
            "src/deep/w.ts",
        ] {
            touch(&workspace, file, "");
        }
        touch(temp_dir.path(), "outside/x.md", "");
        let tool = GlobTool::new().with_workspace(&workspace);
        for (pattern, expected) in [
            (
                "skills/*/SKILL.md",
                vec!["skills/a/SKILL.md", "skills/b/SKILL.md"],
            ),
            ("*/a/SKILL.md", vec!["skills/a/SKILL.md"]),
            ("src/*.{ts,tsx}", vec!["src/x.ts", "src/y.tsx"]),
            ("{src,skills}/*.rs", vec!["src/z.rs"]),
            ("src/{deep/w,x}.ts", vec!["src/deep/w.ts", "src/x.ts"]),
            ("./src/z.rs", vec!["src/z.rs"]),
            ("src/deep/**", vec!["src/deep/w.ts"]),
            ("{..,skills}/outside/*.md", vec![]),
        ] {
            let result = tool.execute(json!({"pattern": pattern})).await.unwrap();
            assert_eq!(paths(&result), expected, "{pattern}");
        }
        let result = tool
            .execute(json!({"pattern": "*.ts", "path": "src"}))
            .await
            .unwrap();
        assert_eq!(paths(&result), ["src/x.ts"]);
    }

    /// A name with brackets or braces that is there is that name, not a
    /// wildcard.
    #[tokio::test]
    async fn names_with_brackets_are_found_as_they_are_written() {
        let temp_dir = TempDir::new().unwrap();
        for file in [
            "app/[id]/page.tsx",
            "app/[id]/{x}/deep.tsx",
            "app/i/other.tsx",
            "posts/[slug].tsx",
            "posts/s.tsx",
        ] {
            touch(temp_dir.path(), file, "");
        }
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        for (pattern, expected) in [
            ("app/[id]/*.tsx", vec!["app/[id]/page.tsx"]),
            ("app/[id]/page.tsx", vec!["app/[id]/page.tsx"]),
            (
                "app/[id]/**/*.tsx",
                vec!["app/[id]/page.tsx", "app/[id]/{x}/deep.tsx"],
            ),
            ("app/[id]/{x}/*", vec!["app/[id]/{x}/deep.tsx"]),
            ("posts/[slug].tsx", vec!["posts/[slug].tsx"]),
            ("app/[hij]/*.tsx", vec!["app/i/other.tsx"]),
        ] {
            let result = tool.execute(json!({"pattern": pattern})).await.unwrap();
            assert_eq!(paths(&result), expected, "{pattern}");
        }
    }

    /// Behind a wildcard, or inside braces, brackets are the characters they
    /// list and the name they spell.
    #[tokio::test]
    async fn brackets_behind_a_wildcard_match_the_name_and_the_class() {
        let temp_dir = TempDir::new().unwrap();
        for file in [
            "app/[id]/page.tsx",
            "app/i/page.tsx",
            "app/x/page.tsx",
            "app/[[...all]]/page.tsx",
            "app/[user-id]/page.tsx",
            "app/[a,b]/page.tsx",
            "src/7.ts",
        ] {
            touch(temp_dir.path(), file, "");
        }
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        for (pattern, expected) in [
            (
                "**/[id]/page.tsx",
                vec!["app/[id]/page.tsx", "app/i/page.tsx"],
            ),
            ("**/[[...all]]/*", vec!["app/[[...all]]/page.tsx"]),
            ("*/[user-id]/*", vec!["app/[user-id]/page.tsx"]),
            ("**/[a,b]/*", vec!["app/[a,b]/page.tsx"]),
            (
                "{app/[id],src}/*",
                vec!["app/[id]/page.tsx", "app/i/page.tsx", "src/7.ts"],
            ),
            ("**/[!a-w]/page.tsx", vec!["app/x/page.tsx"]),
            ("**/[[:digit:]].ts", vec!["src/7.ts"]),
            #[cfg(unix)]
            (r"**/\[id\]/page.tsx", vec!["app/[id]/page.tsx"]),
        ] {
            let result = tool.execute(json!({"pattern": pattern})).await.unwrap();
            assert_eq!(paths(&result), expected, "{pattern}");
        }
        let error = tool.execute(json!({"pattern": "**/[id"})).await;
        assert!(error.unwrap_err().to_string().contains("unclosed"));
        // Said of the pattern as it was given.
        let error = tool.execute(json!({"pattern": "**/[id]/*.{ts"})).await;
        let error = error.unwrap_err().to_string();
        assert!(
            error.starts_with("Invalid glob pattern '**/[id]/*.{ts': unclosed alternate group"),
            "{error}"
        );
    }

    /// Each entry's `path` goes to Read as it is, wherever the search
    /// started.
    #[tokio::test]
    async fn entries_are_named_from_the_callers_workspace() {
        let shared = TempDir::new().unwrap();
        let peko = TempDir::new().unwrap();
        touch(peko.path(), "public/faq.md", "");
        touch(shared.path(), "other.md", "");
        let tool = GlobTool::new().with_workspace(shared.path());
        let ctx = ToolContext::default_for_tool("Glob")
            .with_workspace(peko.path().to_string_lossy().into_owned());
        for path in [
            peko.path().join("public"),
            peko.path().canonicalize().unwrap().join("public"),
        ] {
            let result = tool
                .execute_with_context(json!({"pattern": "**/*", "path": path}), &ctx)
                .await
                .unwrap();
            assert_eq!(paths(&result), ["public/faq.md"], "{}", path.display());
        }
        let result = tool
            .execute_with_context(json!({"pattern": "*", "path": shared.path()}), &ctx)
            .await
            .unwrap();
        let other = super::super::slashed(&shared.path().join("other.md"));
        assert_eq!(paths(&result), [other]);
    }

    #[tokio::test]
    async fn test_glob_include_dirs_adds_directory_entries() {
        let temp_dir = TempDir::new().unwrap();
        let tool = GlobTool::new().with_workspace(temp_dir.path());
        fs::create_dir_all(temp_dir.path().join("sub"))
            .await
            .unwrap();
        fs::write(temp_dir.path().join("a.txt"), "").await.unwrap();

        let kinds = |result: serde_json::Value| -> Vec<(String, String)> {
            let mut kinds: Vec<_> = result["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    (
                        e["path"].as_str().unwrap().to_string(),
                        e["type"].as_str().unwrap_or("-").to_string(),
                    )
                })
                .collect();
            kinds.sort();
            kinds
        };
        let files_only = tool.execute(json!({"pattern": "*"})).await.unwrap();
        assert_eq!(kinds(files_only), vec![("a.txt".into(), "-".into())]);
        let with_dirs = tool
            .execute(json!({"pattern": "*", "include_dirs": true}))
            .await
            .unwrap();
        assert_eq!(
            kinds(with_dirs),
            vec![
                ("a.txt".into(), "file".into()),
                ("sub".into(), "dir".into())
            ]
        );
    }
}
