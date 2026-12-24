//! Filesystem tools
//!
//! Granular filesystem operations for agents:
//! - `Read`: Read file contents
//! - `Write`: Write file contents
//! - `glob`: Find files matching patterns
//! - `grep`: Search file contents
//! - `Edit`: Targeted string replacement in files

pub mod edit;
pub mod glob;
pub mod grep;
pub mod read;
pub mod write;

pub use edit::EditTool;
pub use glob::GlobTool;
pub use grep::GrepTool;
pub use read::ReadTool;
pub use write::WriteTool;

/// A compiled glob: `*` and `?` stay inside one path segment, `**` crosses
/// them, `{a,b}` is either.
pub(crate) fn glob_matcher(pattern: &str) -> Result<globset::GlobMatcher, globset::Error> {
    Ok(globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()?
        .compile_matcher())
}

/// `pattern` with its leading segments that name something below `root`
/// exactly, such as a folder called `[id]`, escaped: they stand for that
/// name. The first segment with a `*` or `?`, or that is not there, ends it;
/// from there on see [`class_or_name`].
pub(crate) fn escape_names(root: &std::path::Path, pattern: &str) -> String {
    let mut root = root.to_path_buf();
    let (mut escaped, mut done) = (String::new(), 0);
    for segment in pattern.split_inclusive(std::path::is_separator) {
        let name = segment.trim_end_matches(std::path::is_separator);
        root.push(name);
        if name.contains(['*', '?']) || !root.exists() {
            break;
        }
        escaped.push_str(&globset::escape(name));
        escaped.push_str(&segment[name.len()..]);
        done += segment.len();
    }
    escaped + &class_or_name(&pattern[done..])
}

/// `pattern` with every `[…]` in it also matching its own text: `[id]` is an
/// `i`, a `d`, or the name `[id]`. One that is no valid character class, such
/// as `[user-id]`, is only the name.
fn class_or_name(pattern: &str) -> String {
    use globset::{ErrorKind, Glob};
    let (mut out, mut rest) = (String::new(), pattern);
    while let Some(at) = rest.find(['[', '\\']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let taken = if rest.starts_with('\\') {
            // Where `\` is no separator it takes the next character as it is.
            let next = rest[1..].chars().next().map_or(0, char::len_utf8);
            let taken = if std::path::is_separator('\\') {
                1
            } else {
                1 + next
            };
            out.push_str(&rest[..taken]);
            taken
        } else {
            // The first `]` that ends a class for the glob parser.
            let bracketed = rest.match_indices(']').find_map(|(end, _)| {
                let text = &rest[..=end];
                match Glob::new(text) {
                    Err(e) if *e.kind() == ErrorKind::UnclosedClass => None,
                    parsed => Some((text, parsed.is_ok())),
                }
            });
            let Some((text, is_class)) = bracketed else {
                break;
            };
            if is_class {
                out.push_str(&format!("{{{text},"));
            }
            for c in text.chars() {
                if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | ',' | '\\') {
                    out.push_str(&format!("[{c}]"));
                } else {
                    out.push(c);
                }
            }
            if is_class {
                out.push('}');
            }
            text.len()
        };
        rest = &rest[taken..];
    }
    out + rest
}

/// How a search names `path` (its root, or a file it was given) to the
/// agent: relative to `workspace` when inside it, which is how Read takes
/// it, absolute otherwise. Either may arrive with symlinks resolved.
pub(crate) fn shown_path(
    path: &std::path::Path,
    workspace: Option<&std::path::Path>,
) -> std::path::PathBuf {
    let inside = |path: &std::path::Path, workspace: &std::path::Path| {
        path.strip_prefix(workspace)
            .ok()
            .filter(|rest| !rest.components().any(|c| c.as_os_str() == ".."))
            .map(std::path::Path::to_path_buf)
    };
    workspace
        .and_then(|workspace| {
            inside(path, workspace).or_else(|| {
                inside(
                    &std::fs::canonicalize(path).ok()?,
                    &std::fs::canonicalize(workspace).ok()?,
                )
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// `path` as text, with `/` between segments on every platform.
pub(crate) fn slashed(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// One entry found by [`walk`].
pub(crate) struct WalkEntry {
    pub path: std::path::PathBuf,
    /// Metadata of the entry itself (symlinks are not followed).
    pub metadata: std::fs::Metadata,
}

/// The entries under `root` in path order, the way an agent expects a
/// code search to see a project: names starting with `.` are skipped unless
/// `include_hidden`, and anything excluded by `.gitignore` / `.ignore` files
/// (or git's exclude and global ignore lists) is skipped unless
/// `include_ignored` — inside a git repository or not. `max_depth: Some(1)`
/// lists only `root`'s children; `root` itself is never returned.
pub(crate) async fn walk(
    root: std::path::PathBuf,
    max_depth: Option<usize>,
    include_hidden: bool,
    include_ignored: bool,
    scope: Option<Scope>,
) -> anyhow::Result<Vec<WalkEntry>> {
    use anyhow::Context as _;
    std::fs::read_dir(&root)
        .with_context(|| format!("Failed to read directory: {}", root.display()))?;
    tokio::task::spawn_blocking(move || {
        let respect = !include_ignored;
        let walker = ignore::WalkBuilder::new(&root)
            .hidden(!include_hidden)
            .ignore(respect)
            .git_ignore(respect)
            .git_global(respect)
            .git_exclude(respect)
            .parents(respect)
            .require_git(false)
            .follow_links(false)
            .max_depth(max_depth)
            .sort_by_file_path(|a, b| a.cmp(b))
            // A search that may see only part of what is there walks that
            // part and the folders leading to it (ADR-113, ADR-134 D6);
            // nothing else is listed or opened.
            .filter_entry({
                // A scope has resolved paths (`/private/var/…` on
                // macOS); entries are compared in the same form, below the
                // walk's own resolved start.
                let start = root.clone();
                let resolved_start = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
                move |entry| match &scope {
                    None => true,
                    Some(scope) => {
                        let path = entry.path().strip_prefix(&start).map_or_else(
                            |_| entry.path().to_path_buf(),
                            |rel| resolved_start.join(rel),
                        );
                        in_scope(scope, &path, entry.depth() == 0)
                    }
                }
            })
            .build();
        walker
            .filter_map(Result::ok)
            .filter(|entry| entry.depth() > 0)
            .filter_map(|entry| {
                let metadata = entry.metadata().ok()?;
                Some(WalkEntry {
                    path: entry.into_path(),
                    metadata,
                })
            })
            .collect()
    })
    .await
    .context("directory walk panicked")
}

/// What a limited walk may see: resolved paths, each with whether it and
/// what is below it is open, down to the next one listed.
pub(crate) type Scope = Vec<(std::path::PathBuf, bool)>;

/// Whether a walk limited to `scope` goes through `path`: the closest
/// listed path at or above it is open, or an open one lies below it.
/// `is_root` is the walk's own start, always entered.
fn in_scope(scope: &Scope, path: &std::path::Path, is_root: bool) -> bool {
    let closest = scope
        .iter()
        .filter(|(at, _)| path.starts_with(at))
        .max_by_key(|(at, _)| at.components().count());
    is_root
        || closest.is_some_and(|(_, open)| *open)
        || scope.iter().any(|(at, open)| *open && at.starts_with(path))
}

/// The parameter the dispatcher sets on a `Glob` / `Grep` to limit its walk
/// to a [`Scope`]. Never taken from the model.
pub(crate) const SEARCH_SCOPE_PARAM: &str = "__search_scope";

#[cfg(test)]
mod scope_tests {
    use super::*;

    /// A walk limited to `public/` and one conversation's folder lists
    /// those and the folders leading to them, and nothing else.
    #[tokio::test]
    async fn a_scoped_walk_lists_only_what_is_in_scope() {
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path();
        for (path, body) in [
            ("public/faq.md", "hours"),
            ("kb/MEMORY.md", "secret"),
            ("contacts/dm_a/notes.md", "mine"),
            ("contacts/dm_b/notes.md", "theirs"),
            ("public/pay.md", "not for them"),
            ("top.md", "x"),
        ] {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, body).unwrap();
        }
        // Scope roots come resolved, as the dispatcher sends them.
        let resolved = std::fs::canonicalize(root).unwrap();
        let scope = vec![
            (resolved.clone(), false),
            (resolved.join("public"), true),
            (resolved.join("public/pay.md"), false),
            (resolved.join("contacts/dm_a"), true),
        ];
        let found = walk(root.to_path_buf(), None, false, false, Some(scope))
            .await
            .unwrap();
        let mut names: Vec<String> = found
            .iter()
            .map(|e| {
                e.path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "contacts",
                "contacts/dm_a",
                "contacts/dm_a/notes.md",
                "public",
                "public/faq.md"
            ]
        );
    }
}
