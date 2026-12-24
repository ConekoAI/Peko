//! Hooks at a turn's edges (ADR-143).
//!
//! Three points:
//! - `Incoming`: a post that would reach the peko has arrived. The hook
//!   answers `allow`, `note` or `hold` (D6); a held post is kept and starts
//!   nothing until the owner lets it through (`Access lift { post }`).
//! - `BeforeTurn`: a turn has started; the hook's stdout becomes a section
//!   of the turn's context (D7).
//! - `AfterTurn`: a turn has ended, however it ended; it runs in the
//!   background and changes nothing (D8).
//!
//! A hook on these points is a `workflow` (`workflows/<name>.py`) or a
//! `command`, run with the workflow runner's minimal environment and a run
//! token minted with the stamp it acts for: the turn's, or for `Incoming`
//! the post author's (D4). Its token reaches only the tools its bind lists
//! (none by default), and calls made with it fire no hooks (D10). Its
//! payload is one JSON object on stdin (D5). Whom a hook runs for is a
//! `hook:<id>` cell and its `for` tags (ADR-144 D8). Every run is a ledger
//! entry under that stamp (D9).
//!
//! Hooks are read from `hooks/<id>/hook.toml` at each turn's edges, so a
//! hook written now takes effect at the next turn. A hook written by a run
//! whose context holds others' words, or one that acts for the owner with
//! tools, waits for the owner's Confirm before it loads (D12). The six older
//! points (`PreToolUse`, `PostToolUse`, `Stop`, `AfterAgent`,
//! `PromptSection`, `SessionContextBuild`) were retired: a manifest naming
//! one loads nothing and says what replaces it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use peko_tools_core::ActingFor;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::principal::Principal;

tokio::task_local! {
    /// Set while a turn hook's calls run (ADR-143 D10): they fire no
    /// hooks of this peko.
    pub static IN_HOOK: bool;
}

/// Whether the current task runs a turn hook's call.
#[must_use]
pub fn in_hook() -> bool {
    IN_HOOK.try_with(|v| *v).unwrap_or(false)
}

/// The three points (D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Point {
    Incoming,
    BeforeTurn,
    AfterTurn,
}

impl Point {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "Incoming" => Some(Self::Incoming),
            "BeforeTurn" => Some(Self::BeforeTurn),
            "AfterTurn" => Some(Self::AfterTurn),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incoming => "Incoming",
            Self::BeforeTurn => "BeforeTurn",
            Self::AfterTurn => "AfterTurn",
        }
    }

    /// The default time limit (D9).
    fn default_timeout(self) -> Duration {
        match self {
            Self::Incoming | Self::BeforeTurn => Duration::from_secs(30),
            Self::AfterTurn => Duration::from_mins(2),
        }
    }
}

/// What a hook runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    /// `workflows/<name>.py`.
    Workflow(String),
    /// A program, relative to the hook's folder or on `PATH`.
    Command { program: String, args: Vec<String> },
}

/// One bind of a hook on a turn point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnHook {
    pub id: String,
    pub dir: PathBuf,
    pub point: Point,
    /// ADR-144 D8: the tags it runs for; empty runs for everyone.
    pub for_: Vec<String>,
    /// D4: the tools its token may call.
    pub tools: Vec<String>,
    pub timeout: Duration,
    /// D9: a failed `Incoming` hook holds the post instead of allowing it.
    pub hold_on_error: bool,
    /// D7: the context section a `BeforeTurn` hook fills.
    pub section: Option<String>,
    pub run: Run,
    pub env: HashMap<String, String>,
}

/// The binds of one `hook.toml`, or why it is refused. A retired point
/// refuses the manifest, saying what replaces it.
pub fn parse_manifest(id: &str, dir: &Path, text: &str) -> Result<Vec<TurnHook>, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let string =
        |t: &toml::Table, key: &str| t.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let list = |t: &toml::Table, key: &str| -> Result<Option<Vec<String>>, String> {
        match t.get(key) {
            None => Ok(None),
            Some(toml::Value::String(s)) => Ok(Some(vec![s.clone()])),
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("`{key}` holds strings"))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some),
            Some(_) => Err(format!("`{key}` is a string or a list of strings")),
        }
    };
    let run = match (string(&doc, "workflow"), string(&doc, "command")) {
        (Some(name), None) => {
            let name = name.trim_end_matches(".py").to_string();
            if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
                return Err(format!(
                    "`workflow` names a file in workflows/ (not `{name}`)"
                ));
            }
            Run::Workflow(name)
        }
        (None, Some(program)) => Run::Command {
            program,
            args: list(&doc, "args")?.unwrap_or_default(),
        },
        (Some(_), Some(_)) => return Err("give `workflow` or `command`, not both".into()),
        (None, None) => return Err("a hook runs a `workflow` or a `command`".into()),
    };
    let env: HashMap<String, String> = doc
        .get("env")
        .and_then(toml::Value::as_table)
        .map(|t| {
            t.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let top_for = list(&doc, "for")?;
    let top_tools = list(&doc, "tools")?;
    let top_timeout = doc.get("timeout_secs").and_then(toml::Value::as_integer);
    let top_on_error = string(&doc, "on_error");
    let binds = doc
        .get("binds")
        .and_then(toml::Value::as_array)
        .ok_or("`binds` lists the points it binds")?;
    let mut out = Vec::new();
    for bind in binds {
        let bind = bind.as_table().ok_or("each bind is a table")?;
        let point = string(bind, "point").ok_or("each bind names a `point`")?;
        let Some(point) = Point::parse(&point) else {
            return Err(retired(&point));
        };
        let on_error = string(bind, "on_error").or_else(|| top_on_error.clone());
        let hold_on_error = match on_error.as_deref() {
            None | Some("allow") => false,
            Some("hold") => true,
            Some(other) => return Err(format!("`on_error` is allow or hold (not `{other}`)")),
        };
        let timeout = bind
            .get("timeout_secs")
            .and_then(toml::Value::as_integer)
            .or(top_timeout)
            .filter(|s| *s > 0)
            .map_or(point.default_timeout(), |s| {
                Duration::from_secs(u64::try_from(s).unwrap_or(30))
            });
        let section = string(bind, "section");
        if let Some(section) = &section {
            if section.is_empty() || section.chars().any(char::is_control) {
                return Err("`section` is a plain name".into());
            }
        }
        out.push(TurnHook {
            id: id.to_string(),
            dir: dir.to_path_buf(),
            point,
            for_: list(bind, "for")?
                .or_else(|| top_for.clone())
                .unwrap_or_default(),
            tools: list(bind, "tools")?
                .or_else(|| top_tools.clone())
                .unwrap_or_default(),
            timeout,
            hold_on_error,
            section,
            run: run.clone(),
            env: env.clone(),
        });
    }
    Ok(out)
}

/// Why a bind names no point that runs, with what replaces a retired one
/// (ADR-143: the six older points were retired).
fn retired(point: &str) -> String {
    let instead = match point {
        "Stop" | "AfterAgent" => "use `AfterTurn`: it runs after every turn, failures included, with the outcome on stdin",
        "PromptSection" | "SessionContextBuild" => "use `BeforeTurn` with `section`: its output joins the turn's context once",
        "PreToolUse" | "PostToolUse" => "tool-call hooks are gone; `AfterTurn` sees what the turn did, and `ToolLog` lists its calls",
        _ => return format!(
            "`{point}` is not a hook point; use Incoming, BeforeTurn or AfterTurn"
        ),
    };
    format!("`{point}` was retired: {instead}")
}

// ── Where hooks are found, and which wait for the owner ────────────────

/// `(id, path, mtime)` of every `hooks/*/hook.toml`, sorted by id.
fn manifests(workspace: &Path) -> Vec<(String, PathBuf, Option<SystemTime>)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(workspace.join("hooks")) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("hook.toml");
        if path.is_file() {
            let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            out.push((
                entry.file_name().to_string_lossy().into_owned(),
                path,
                mtime,
            ));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The digest a Confirm is for: the manifest and the workflow it runs.
#[must_use]
pub fn digest(workspace: &Path, id: &str) -> Option<String> {
    use sha2::{Digest as _, Sha256};
    let dir = workspace.join("hooks").join(id);
    let text = std::fs::read_to_string(dir.join("hook.toml")).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    if let Ok(doc) = toml::from_str::<toml::Table>(&text) {
        if let Some(name) = doc.get("workflow").and_then(toml::Value::as_str) {
            let file = workspace
                .join("workflows")
                .join(format!("{}.py", name.trim_end_matches(".py")));
            if let Ok(body) = std::fs::read(file) {
                hasher.update(b"\0");
                hasher.update(&body);
            }
        }
    }
    Some(hex::encode(&hasher.finalize()[..8]))
}

/// Hooks written but waiting for the owner's Confirm (D12), id → digest.
const PENDING_FILE: &str = "hooks_pending.json";
/// Held posts (D6).
const HELD_FILE: &str = "held.json";
/// Hooks that failed lately (D9).
const FAILURES_FILE: &str = "hook_failures.json";

fn local_file(sessions: &Path, file: &str) -> PathBuf {
    sessions
        .parent()
        .map_or_else(|| sessions.join(file), |local| local.join(file))
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    peko_fs_persistence::atomic_write(path, &serde_json::to_vec_pretty(value)?)
}

/// [`write_json`] where nothing more can be done about a failure.
fn write_json_or_warn<T: Serialize>(path: &Path, value: &T) {
    if let Err(e) = write_json(path, value) {
        tracing::warn!(path = %path.display(), "not written: {e}");
    }
}

/// Which hooks of a peko wait for Confirm.
#[derive(Debug, Default)]
struct Waiting {
    /// id → digest.
    hooks: BTreeMap<String, String>,
    /// The list is there but cannot be read, so it does not say which of
    /// the hooks it holds back.
    unreadable: bool,
}

impl Waiting {
    /// Whether hook `id`, as it is now, waits. While the list cannot be
    /// read, one that acts for the owner with tools does.
    fn holds(&self, workspace: &Path, id: &str) -> bool {
        self.hooks
            .get(id)
            .is_some_and(|d| digest(workspace, id).as_deref() == Some(d.as_str()))
            || (self.unreadable && acts_for_owner_with_tools(workspace, id))
    }
}

/// Waits that could not be written to disk, by list and hook id. Every
/// change of a list happens under this lock.
fn unsaved_waits() -> std::sync::MutexGuard<'static, BTreeMap<(PathBuf, String), String>> {
    static UNSAVED: Mutex<BTreeMap<(PathBuf, String), String>> = Mutex::new(BTreeMap::new());
    UNSAVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The list on disk. One that does not parse stays where it is: set
/// aside, it would read as nothing waiting.
fn saved_waits(path: &Path) -> std::io::Result<BTreeMap<String, String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

/// Hooks waiting for Confirm.
fn waiting(sessions: &Path) -> Waiting {
    let path = local_file(sessions, PENDING_FILE);
    let unsaved = unsaved_waits();
    let (mut hooks, unreadable) = match saved_waits(&path) {
        Ok(hooks) => (hooks, false),
        Err(e) => {
            tracing::error!(
                path = %path.display(),
                "the hooks waiting for Confirm cannot be read ({e}); hooks that act for the \
                 owner with tools do not load until the file is repaired or removed"
            );
            (BTreeMap::new(), true)
        }
    };
    for ((list, id), digest) in unsaved.iter() {
        if *list == path {
            hooks.insert(id.clone(), digest.clone());
        }
    }
    Waiting { hooks, unreadable }
}

/// Mark hook `id` (as it is now) as waiting for Confirm, or clear it.
///
/// # Errors
///
/// The list could not be read or written. A hook marked as waiting still
/// waits until the engine stops; one to clear goes on waiting.
pub fn set_pending(sessions: &Path, id: &str, digest: Option<&str>) -> std::io::Result<()> {
    let path = local_file(sessions, PENDING_FILE);
    let mut unsaved = unsaved_waits();
    let saved = saved_waits(&path)
        .and_then(|mut all| {
            let before = match digest {
                Some(d) => all.insert(id.to_string(), d.to_string()),
                None => all.remove(id),
            };
            if before.as_deref() == digest {
                return Ok(());
            }
            write_json(&path, &all)
        })
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())));
    let key = (path, id.to_string());
    match (&saved, digest) {
        (Ok(()), _) => {
            unsaved.remove(&key);
        }
        (Err(e), Some(d)) => {
            tracing::error!(hook = %id, "a hook's wait was not saved: {e}");
            unsaved.insert(key, d.to_string());
        }
        (Err(_), None) => {}
    }
    saved
}

/// The turn hooks of a workspace that are loaded: every valid manifest,
/// except one that waits for Confirm as it is now.
#[must_use]
pub fn load(workspace: &Path) -> Vec<TurnHook> {
    let waiting = sessions_of(workspace)
        .map(|s| waiting(&s))
        .unwrap_or_default();
    let mut out = Vec::new();
    for (id, path, _) in manifests(workspace) {
        if waiting.holds(workspace, &id) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_manifest(&id, path.parent().unwrap_or(workspace), &text) {
            Ok(hooks) => out.extend(hooks),
            Err(e) => tracing::warn!(hook = %id, "turn hook refused: {e}"),
        }
    }
    out
}

/// The sessions folder of the peko whose workspace this is: the loaded
/// peko's own, else found from the workspace's name.
fn sessions_of(workspace: &Path) -> Option<PathBuf> {
    let loaded = principals()
        .lock()
        .expect("turn hooks lock")
        .values()
        .filter_map(Weak::upgrade)
        .find(|p| p.workspace_path == workspace);
    match loaded {
        Some(peko) => Some(peko.memory.sessions_dir()),
        None => {
            crate::principal::child_turns::sessions_dir_for_workspace(&workspace.to_string_lossy())
        }
    }
}

/// What a write to `hooks/<id>/hook.toml` loaded, for the writer (D12).
#[must_use]
pub fn report(workspace: &Path, id: &str) -> Value {
    let path = workspace.join("hooks").join(id).join("hook.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return json!({"hook": id, "loaded": false, "error": "no hook.toml"});
    };
    match parse_manifest(id, path.parent().unwrap_or(workspace), &text) {
        Err(e) => json!({"hook": id, "loaded": false, "error": e}),
        Ok(hooks) => {
            let mut issues = Vec::new();
            for hook in &hooks {
                if let Run::Workflow(name) = &hook.run {
                    if crate::tools::builtin::workflow::resolve_workflow_path(
                        workspace,
                        &format!("{name}.py"),
                    )
                    .is_err()
                    {
                        issues.push(format!("workflows/{name}.py does not exist yet"));
                    }
                }
            }
            json!({
                "hook": id,
                "loaded": issues.is_empty(),
                "binds": hooks.iter().map(|h| json!({
                    "point": h.point.as_str(),
                    "for": if h.for_.is_empty() { json!("everyone") } else { json!(h.for_) },
                    "tools": h.tools,
                    "timeout_secs": h.timeout.as_secs(),
                    "on_error": if h.hold_on_error { "hold" } else { "allow" },
                })).collect::<Vec<_>>(),
                "issues": issues,
            })
        }
    }
}

/// Whether a hook change needs the owner's Confirm (D12): it acts for the
/// owner (no `for`, or `for` naming `owner`) with tools.
#[must_use]
pub fn acts_for_owner_with_tools(workspace: &Path, id: &str) -> bool {
    let path = workspace.join("hooks").join(id).join("hook.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    parse_manifest(id, workspace, &text).is_ok_and(|hooks| {
        hooks.iter().any(|h| {
            !h.tools.is_empty() && (h.for_.is_empty() || h.for_.iter().any(|f| f == "owner"))
        })
    })
}

// ── What the runtime hands hooks ───────────────────────────────────────

fn principals() -> &'static Mutex<HashMap<String, Weak<Principal>>> {
    static P: OnceLock<Mutex<HashMap<String, Weak<Principal>>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Make `principal` reachable by id for its hooks.
pub fn register(principal: &Arc<Principal>) {
    principals()
        .lock()
        .expect("turn hooks lock")
        .insert(principal.id.0.clone(), Arc::downgrade(principal));
}

fn principal(id: &str) -> Option<Arc<Principal>> {
    principals()
        .lock()
        .expect("turn hooks lock")
        .get(id)
        .and_then(Weak::upgrade)
}

static RUN_TOKENS: OnceLock<Arc<crate::ipc::run_tokens::RunTokenRegistry>> = OnceLock::new();

/// The engine's run-token registry, so a hook's calls are attributed.
pub fn set_run_tokens(tokens: Arc<crate::ipc::run_tokens::RunTokenRegistry>) {
    let _ = RUN_TOKENS.set(tokens);
}

fn run_tokens() -> Arc<crate::ipc::run_tokens::RunTokenRegistry> {
    RUN_TOKENS
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(crate::ipc::run_tokens::RunTokenRegistry::new()))
}

fn tooling_slot() -> &'static Mutex<Option<Weak<crate::tools::runtime::ToolingRuntime>>> {
    static T: OnceLock<Mutex<Option<Weak<crate::tools::runtime::ToolingRuntime>>>> =
        OnceLock::new();
    T.get_or_init(Default::default)
}

/// The engine's tooling, for the ledger and the actor registry.
pub fn set_tooling(tooling: &Arc<crate::tools::runtime::ToolingRuntime>) {
    *tooling_slot().lock().expect("turn hooks lock") = Some(Arc::downgrade(tooling));
}

fn tooling() -> Option<Arc<crate::tools::runtime::ToolingRuntime>> {
    tooling_slot()
        .lock()
        .expect("turn hooks lock")
        .as_ref()
        .and_then(Weak::upgrade)
}

fn same_actor() -> impl Fn(&str, &str) -> bool {
    let port = tooling().and_then(|t| t.services().channel_port());
    move |a: &str, b: &str| {
        let keys = crate::security::actor_keys(port.as_deref());
        match (
            a.parse::<peko_subject::ActorRef>(),
            b.parse::<peko_subject::ActorRef>(),
        ) {
            (Ok(a), Ok(b)) => keys.same_actor(&a, &b),
            _ => a == b,
        }
    }
}

// ── A run wrote a hook (D12) ───────────────────────────────────────────

/// The hooks whose `hook.toml`, or the workflow they run, is the file just
/// written at `path`, whatever way the call spelled it or links lead to it.
fn hooks_touched(workspace: &Path, path: &Path) -> Vec<String> {
    let Ok(written) = path.canonicalize() else {
        return Vec::new();
    };
    let is_it = |file: &Path| file.canonicalize().is_ok_and(|file| file == written);
    let runs_it = |manifest: &Path| {
        let text = std::fs::read_to_string(manifest).ok()?;
        let doc = toml::from_str::<toml::Table>(&text).ok()?;
        let name = doc.get("workflow")?.as_str()?.trim_end_matches(".py");
        Some(is_it(
            &workspace.join("workflows").join(format!("{name}.py")),
        ))
    };
    manifests(workspace)
        .into_iter()
        .filter(|(_, manifest, _)| is_it(manifest) || runs_it(manifest) == Some(true))
        .map(|(id, _, _)| id)
        .collect()
}

/// An owner run wrote `path`. For each hook it changes: whether it loads
/// at the next turn, or waits for the owner's Confirm because the run's
/// context holds others' words or the hook acts for the owner with tools;
/// and what loaded, for the writer. `None` when no hook changed.
pub async fn written(
    workspace: &Path,
    path: &Path,
    stamp: &ActingFor,
    principal_id: Option<&str>,
    session_id: Option<&str>,
) -> Option<Value> {
    let ids = hooks_touched(workspace, path);
    if ids.is_empty() {
        return None;
    }
    let sessions = sessions_of(workspace)?;
    let port = tooling().and_then(|t| t.services().channel_port());
    let mark = match &port {
        Some(port) => {
            crate::tools::builtin::access::context_mark_for(
                port,
                workspace,
                &sessions,
                stamp,
                principal_id,
                session_id,
            )
            .await
        }
        None => None,
    };
    let mut out = Vec::new();
    for id in ids {
        let mut report = report(workspace, &id);
        let why = match (&mark, acts_for_owner_with_tools(workspace, &id)) {
            (Some(mark), _) => Some(mark.clone()),
            (None, true) => Some("it acts for your owner and calls tools".to_string()),
            (None, false) => None,
        };
        match (why, digest(workspace, &id)) {
            (Some(why), Some(digest)) => {
                let saved = set_pending(&sessions, &id, Some(&digest));
                let card = crate::security::access_edit::hold(
                    &crate::security::access_edit::local_file(
                        &sessions,
                        crate::security::access_edit::PENDING_FILE,
                    ),
                    crate::security::access_edit::Pending {
                        id: String::new(),
                        kind: crate::security::access_edit::PendingKind::Hook,
                        at: Utc::now(),
                        by: stamp.actor.clone(),
                        by_name: stamp.name.clone(),
                        conversation: stamp.compartment.channel().map(str::to_string),
                        changes: Vec::new(),
                        summary: format!("load the hook `{id}`"),
                        risks: vec![format!(
                            "Hook `{id}` runs on its own at every turn it binds: {}.",
                            report["binds"]
                        )],
                        why: why.clone(),
                        text: Some(id.clone()),
                        words: None,
                    },
                );
                let mut note =
                    format!("Written, but not loaded until your owner confirms it, because {why}.");
                if let Err(e) = saved {
                    note.push_str(&format!(
                        " That it waits could not be saved ({e}), so it holds only until Peko \
                         restarts."
                    ));
                }
                if let Err(e) = &card {
                    note.push_str(&format!(
                        " No card could be filed for your owner to confirm it on ({e}); write \
                         the hook again to file one."
                    ));
                }
                report["loaded"] = json!(false);
                report["waiting_for_confirm"] = json!(card.ok());
                report["note"] = json!(note);
            }
            _ => match set_pending(&sessions, &id, None) {
                Err(e) if waiting(&sessions).holds(workspace, &id) => {
                    report["loaded"] = json!(false);
                    report["note"] = json!(format!(
                        "Written, but it still waits for your owner's Confirm: the list of \
                         waiting hooks could not be changed ({e})."
                    ));
                }
                _ => {
                    report["note"] =
                        json!("It takes effect at the next turn. Your owner can undo it.");
                }
            },
        }
        out.push(report);
    }
    Some(json!(out))
}

// ── Whom a hook runs for ───────────────────────────────────────────────

/// Whether `hook` runs for `actor` (ADR-144 D8), in `conversation`.
fn applies(
    hook: &TurnHook,
    workspace: &Path,
    actor: &str,
    actor_is_owner: bool,
    conversation: Option<&str>,
) -> bool {
    let access = crate::security::access::Access::load(workspace);
    let same = same_actor();
    let who = access.matrix.who(actor, conversation, &same);
    access
        .matrix
        .hook_runs(&who, actor_is_owner, &hook.id, &hook.for_, Utc::now())
}

fn is_owner(principal_id: &str, actor: &str) -> bool {
    let same = same_actor();
    crate::security::owners::owner_of(principal_id).is_some_and(|owner| same(&owner, actor))
}

// ── Running one ────────────────────────────────────────────────────────

/// What one run of a hook came to.
#[derive(Debug, Clone)]
pub struct HookRun {
    pub ok: bool,
    pub stdout: String,
    pub error: Option<String>,
    pub duration_ms: u64,
}

const OUTPUT_CAP: usize = 64 * 1024;

/// Run `hook` for `principal`, acting for `stamp`, with `payload` on
/// stdin. Its calls back into the engine act for `stamp` and reach only
/// its `tools` (D4); the run is one ledger entry (D9).
pub async fn run(
    principal: &Principal,
    hook: &TurnHook,
    stamp: &ActingFor,
    session_id: Option<&str>,
    payload: &Value,
) -> HookRun {
    let started = std::time::Instant::now();
    let call_id = format!("hook_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    ledger_start(principal, hook, stamp, session_id, &call_id).await;
    let outcome = spawn(principal, hook, stamp, session_id, payload, &call_id).await;
    let duration_ms = started.elapsed().as_millis() as u64;
    let run = match outcome {
        Ok((true, stdout)) => HookRun {
            ok: true,
            stdout,
            error: None,
            duration_ms,
        },
        Ok((false, stdout)) => HookRun {
            ok: false,
            error: Some(format!(
                "exited with an error{}",
                if stdout.trim().is_empty() {
                    String::new()
                } else {
                    format!(
                        ": {}",
                        crate::security::ledger::redact::head(stdout.trim(), 300)
                    )
                }
            )),
            stdout,
            duration_ms,
        },
        Err(e) => HookRun {
            ok: false,
            stdout: String::new(),
            error: Some(e),
            duration_ms,
        },
    };
    ledger_end(principal, &call_id, &run).await;
    if let Some(error) = &run.error {
        note_failure(principal, &hook.id, error);
    }
    run
}

async fn spawn(
    principal: &Principal,
    hook: &TurnHook,
    stamp: &ActingFor,
    session_id: Option<&str>,
    payload: &Value,
    call_id: &str,
) -> Result<(bool, String), String> {
    let workspace = &principal.workspace_path;
    let name = principal.name().await;
    let mut command = match &hook.run {
        Run::Workflow(file) => {
            let script = crate::tools::builtin::workflow::resolve_workflow_path(
                workspace,
                &format!("{file}.py"),
            )
            .map_err(|e| e.to_string())?;
            let (python, args) = crate::tools::builtin::workflow::find_python()
                .await
                .map_err(|e| e.to_string())?;
            let mut c = tokio::process::Command::new(python);
            c.args(args).arg(script).current_dir(workspace);
            c
        }
        Run::Command { program, args } => {
            let local = hook.dir.join(program);
            let program = if local.is_file() {
                local
            } else {
                PathBuf::from(program)
            };
            let mut c = tokio::process::Command::new(program);
            c.args(args).current_dir(&hook.dir);
            c
        }
    };
    let session_key = format!(
        "agent:{name}:hook:{}",
        session_id.filter(|s| !s.is_empty()).unwrap_or("none")
    );
    let tokens = run_tokens();
    let token = tokens.mint(
        &name,
        &session_key,
        1,
        session_id
            .filter(|s| uuid::Uuid::parse_str(s).is_ok())
            .map(str::to_string),
        Some(stamp.clone()),
        Some(call_id.to_string()),
        hook.timeout + Duration::from_mins(1),
    );
    tokens.scope_to_hook(&token, &hook.id, hook.tools.clone());
    let _revoke = Revoke(&tokens, token.clone());
    let mut env = crate::tools::builtin::workflow::build_workflow_env(
        workspace,
        principal,
        &session_key,
        &token,
        1,
        stamp,
    );
    env.insert("PEKO_HOOK_ID".into(), hook.id.clone());
    env.insert("PEKO_HOOK_POINT".into(), hook.point.as_str().into());
    if let Some(session) = session_id {
        env.insert("PEKO_SESSION_ID".into(), session.to_string());
    }
    env.extend(hook.env.clone());
    command
        .env_clear()
        .envs(&env)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let (mut child, tree) = crate::tools::builtin::process::spawn_group_with_stdin(
        &mut command,
        std::process::Stdio::piped(),
    )
    .map_err(|e| format!("could not start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let body = serde_json::to_vec(payload).unwrap_or_default();
        tokio::spawn(async move {
            let _ = stdin.write_all(&body).await;
            let _ = stdin.shutdown().await;
        });
    }
    let mut stdout = child.stdout.take();
    let reader = tokio::spawn(async move {
        match stdout.as_mut() {
            Some(pipe) => crate::tools::builtin::workflow::read_tail(pipe, OUTPUT_CAP).await,
            None => (Vec::new(), false),
        }
    });
    let mut stderr = child.stderr.take();
    let err_reader = tokio::spawn(async move {
        match stderr.as_mut() {
            Some(pipe) => crate::tools::builtin::workflow::read_tail(pipe, 4096).await,
            None => (Vec::new(), false),
        }
    });
    match tokio::time::timeout(hook.timeout, child.wait()).await {
        Ok(Ok(status)) => {
            tree.disarm();
            let (out, _) = reader.await.unwrap_or_default();
            let (err, _) = err_reader.await.unwrap_or_default();
            let out = String::from_utf8_lossy(&out).into_owned();
            if status.success() {
                Ok((true, out))
            } else {
                let err = String::from_utf8_lossy(&err).into_owned();
                Ok((false, if err.trim().is_empty() { out } else { err }))
            }
        }
        Ok(Err(e)) => Err(format!("could not wait for it: {e}")),
        Err(_) => {
            drop(tree);
            let _ = child.kill().await;
            Err(format!("timed out after {}s", hook.timeout.as_secs()))
        }
    }
}

struct Revoke<'a>(&'a crate::ipc::run_tokens::RunTokenRegistry, String);

impl Drop for Revoke<'_> {
    fn drop(&mut self) {
        self.0.revoke(&self.1);
    }
}

async fn ledger_start(
    principal: &Principal,
    hook: &TurnHook,
    stamp: &ActingFor,
    session_id: Option<&str>,
    call_id: &str,
) {
    let Some(tooling) = tooling() else {
        return;
    };
    let Some(ledger) = tooling.dispatcher().ledger(&principal.id) else {
        return;
    };
    let mut spec = peko_engine::ToolCallSpec::new(
        format!("hook:{}", hook.id),
        json!({"point": hook.point.as_str(), "for": hook.for_, "tools": hook.tools}),
    );
    spec.principal_id = Some(principal.id.0.clone());
    spec.session_id = session_id.map(str::to_string);
    spec.acting_for = Some(stamp.clone());
    let record = crate::security::ledger::start_record(
        &crate::security::ledger::Start {
            call_id,
            spec: &spec,
            action: Some(hook.point.as_str()),
            source: Some("hook"),
            params_digest: "",
        },
        tooling.dispatcher().redactor(),
    );
    if let Err(e) = ledger.append(record).await {
        tracing::warn!("turn hook ledger start: {e:#}");
    }
}

async fn ledger_end(principal: &Principal, call_id: &str, run: &HookRun) {
    let Some(tooling) = tooling() else {
        return;
    };
    let Some(ledger) = tooling.dispatcher().ledger(&principal.id) else {
        return;
    };
    let text = run.error.clone().unwrap_or_else(|| run.stdout.clone());
    let record = crate::security::ledger::end_record(
        call_id,
        &crate::security::ledger::End {
            outcome: if run.ok {
                crate::security::ledger::Outcome::Ok
            } else {
                crate::security::ledger::Outcome::Error
            },
            duration_ms: Some(run.duration_ms),
            exit_code: None,
            task_id: None,
            result: Some(crate::security::ledger::excerpt(
                &text,
                &Value::Null,
                tooling.dispatcher().redactor(),
            )),
            late: false,
        },
    );
    if let Err(e) = ledger.append(record).await {
        tracing::warn!("turn hook ledger end: {e:#}");
    }
}

// ── Failures the owner is told about (D9) ──────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Failure {
    at: DateTime<Utc>,
    error: String,
    #[serde(default)]
    count: u32,
}

fn note_failure(principal: &Principal, id: &str, error: &str) {
    tracing::warn!(peko = %principal.id, hook = %id, "turn hook failed: {error}");
    let path = local_file(&principal.memory.sessions_dir(), FAILURES_FILE);
    let mut all: BTreeMap<String, Failure> = read_json(&path);
    let entry = all.entry(id.to_string()).or_default();
    entry.at = Utc::now();
    entry.error = error.to_string();
    entry.count += 1;
    write_json_or_warn(&path, &all);
}

/// For the owner's runs: held posts waiting, and hooks that failed in the
/// last day, one line each (D6, D9). `None` when there is nothing.
#[must_use]
pub fn owner_lines(workspace: &Path) -> Option<String> {
    let sessions = sessions_of(workspace)?;
    let held = held(&sessions).into_iter().filter(|h| !h.released).count();
    let since = Utc::now() - chrono::Duration::days(1);
    let failures: BTreeMap<String, Failure> = read_json(&local_file(&sessions, FAILURES_FILE));
    let failing: Vec<String> = failures
        .iter()
        .filter(|(_, f)| f.at > since)
        .map(|(id, f)| {
            format!(
                "`{id}` ({}, last at {})",
                crate::security::ledger::redact::head(&f.error, 120),
                f.at.format("%H:%M UTC")
            )
        })
        .collect();
    let waiting = waiting(&sessions);
    let mut lines = Vec::new();
    if held > 0 {
        lines.push(format!(
            "{held} post(s) held by your owner's hooks wait for them: `Access show` lists them, \
             `Access lift` with `post` lets one through."
        ));
    }
    if !failing.is_empty() {
        lines.push(format!(
            "Hooks that failed in the last day: {}.",
            failing.join("; ")
        ));
    }
    if !waiting.hooks.is_empty() {
        lines.push(format!(
            "Hooks written but not loaded until your owner confirms them: {}.",
            waiting.hooks.keys().cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if waiting.unreadable {
        lines.push(format!(
            "The list of hooks waiting for your owner's Confirm ({}) cannot be read, so hooks \
             that act for your owner with tools do not load; your owner repairs or removes it.",
            local_file(&sessions, PENDING_FILE).display()
        ));
    }
    (!lines.is_empty()).then(|| format!("{}\n", lines.join(" ")))
}

// ── Incoming (D6) ──────────────────────────────────────────────────────

/// A held post.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub id: String,
    pub at: DateTime<Utc>,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    pub author: String,
    pub text: String,
    pub hook: String,
    pub reason: String,
    #[serde(default)]
    pub released: bool,
}

/// Held posts, oldest first.
#[must_use]
pub fn held(sessions: &Path) -> Vec<Held> {
    read_json(&local_file(sessions, HELD_FILE))
}

/// What `Incoming` decided about a post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// The post goes on, with the hooks' notes beside it.
    Note(String),
    /// The post is kept and starts nothing.
    Hold,
}

impl Verdict {
    /// The turn text with the notes beside it, marked as the hooks'.
    #[must_use]
    pub fn noted(&self, text: &str) -> String {
        match self {
            Self::Note(note) => format!("{text}\n\n<hook-note>\n{note}\n</hook-note>"),
            _ => text.to_string(),
        }
    }
}

fn released_ids() -> &'static Mutex<HashSet<String>> {
    static R: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn conversation_locks() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Run the `Incoming` hooks of `principal_id` on a post by `author` in
/// `channel`. A post the owner let through, a post by the owner (never
/// held), and a call inside a hook pass through unchanged. Posts in one
/// conversation are checked one at a time, in order.
pub async fn incoming(
    principal_id: &str,
    author: &str,
    channel: &str,
    post: Option<&str>,
    text: &str,
) -> Verdict {
    if in_hook() {
        return Verdict::Allow;
    }
    if let Some(post) = post {
        if released_ids()
            .lock()
            .expect("turn hooks lock")
            .remove(&format!("{principal_id}/{post}"))
        {
            return Verdict::Allow;
        }
    }
    let Some(peko) = principal(principal_id) else {
        return Verdict::Allow;
    };
    let hooks: Vec<TurnHook> = load(&peko.workspace_path)
        .into_iter()
        .filter(|h| h.point == Point::Incoming)
        .collect();
    if hooks.is_empty() {
        return Verdict::Allow;
    }
    let owner = is_owner(principal_id, author);
    let applying: Vec<TurnHook> = hooks
        .into_iter()
        .filter(|h| applies(h, &peko.workspace_path, author, owner, Some(channel)))
        .collect();
    if applying.is_empty() {
        return Verdict::Allow;
    }
    let lock = Arc::clone(
        conversation_locks()
            .lock()
            .expect("turn hooks lock")
            .entry(format!("{principal_id}/{channel}"))
            .or_default(),
    );
    let _in_order = lock.lock().await;
    let stamp = author_stamp(author, owner, channel);
    let payload = json!({
        "point": "Incoming",
        "kind": "conversation",
        "channel": channel,
        "acting_for": author,
        "trust": stamp.trust.as_str(),
        "post": {"id": post, "author": author, "text": text},
    });
    let mut notes = Vec::new();
    for hook in &applying {
        let mut payload = payload.clone();
        payload["hook"] = json!(hook.id);
        let run = run(&peko, hook, &stamp, None, &payload).await;
        let verdict = if run.ok {
            parse_verdict(&run.stdout)
        } else {
            Err(run.error.clone().unwrap_or_default())
        };
        let verdict = match verdict {
            Ok(v) => v,
            Err(error) => {
                if hook.hold_on_error && !owner {
                    (
                        Verdict::Hold,
                        format!("the hook failed ({error}), and it holds on errors"),
                    )
                } else {
                    continue;
                }
            }
        };
        match verdict {
            (Verdict::Hold, reason) if owner => {
                // D6: the owner is never held; that counts as an error.
                note_failure(
                    &peko,
                    &hook.id,
                    &format!("it tried to hold your own post ({reason})"),
                );
            }
            (Verdict::Hold, reason) => {
                record_hold(&peko, channel, post, author, text, &hook.id, &reason);
                return Verdict::Hold;
            }
            (Verdict::Note(note), _) => notes.push(format!("[{}] {note}", hook.id)),
            (Verdict::Allow, _) => {}
        }
    }
    if notes.is_empty() {
        Verdict::Allow
    } else {
        Verdict::Note(notes.join("\n"))
    }
}

fn author_stamp(author: &str, owner: bool, channel: &str) -> ActingFor {
    ActingFor {
        origin_actor: None,
        actor: author.to_string(),
        name: None,
        trust: if owner {
            peko_tools_core::Trust::Owner
        } else {
            peko_tools_core::Trust::Untrusted
        },
        compartment: peko_tools_core::Compartment::Conversation {
            channel: channel.to_string(),
        },
        origin: peko_tools_core::Origin::Ingress {
            channel: Some(channel.to_string()),
        },
        owner_request: false,
    }
}

/// Read a verdict: nothing at all is `allow`; otherwise one JSON object
/// with `verdict` allow / note / hold. Anything else is an error (D11).
fn parse_verdict(stdout: &str) -> Result<(Verdict, String), String> {
    let text = stdout.trim();
    if text.is_empty() {
        return Ok((Verdict::Allow, String::new()));
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|_| "its output is not a verdict (one JSON object)".to_string())?;
    let reason = value["reason"].as_str().unwrap_or_default().to_string();
    match value["verdict"].as_str() {
        Some("allow") => Ok((Verdict::Allow, reason)),
        Some("note") => {
            let note = value["note"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .ok_or("a `note` verdict carries a `note`")?;
            Ok((Verdict::Note(note.to_string()), reason))
        }
        Some("hold") => Ok((Verdict::Hold, reason)),
        _ => Err("`verdict` is allow, note or hold".into()),
    }
}

fn record_hold(
    principal: &Principal,
    channel: &str,
    post: Option<&str>,
    author: &str,
    text: &str,
    hook: &str,
    reason: &str,
) {
    let path = local_file(&principal.memory.sessions_dir(), HELD_FILE);
    let mut all: Vec<Held> = read_json(&path);
    all.push(Held {
        id: format!("held_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        at: Utc::now(),
        channel: channel.to_string(),
        post: post.map(str::to_string),
        author: author.to_string(),
        text: text.to_string(),
        hook: hook.to_string(),
        reason: reason.to_string(),
        released: false,
    });
    // Keep the most recent 500.
    let excess = all.len().saturating_sub(500);
    all.drain(..excess);
    write_json_or_warn(&path, &all);
}

/// How a released post reaches the peko again.
pub type Releaser =
    Arc<dyn Fn(Held, String) -> futures::future::BoxFuture<'static, bool> + Send + Sync>;

static RELEASER: OnceLock<Releaser> = OnceLock::new();

/// Set by the engine: delivers a released post as though it had just
/// arrived (`principal_id` second).
pub fn set_releaser(releaser: Releaser) {
    let _ = RELEASER.set(releaser);
}

/// The owner lets held post `id` through (D6): it is delivered as though it
/// had just arrived, without `Incoming` running again.
pub async fn release(principal_id: &str, sessions: &Path, id: &str) -> Result<Held, String> {
    let path = local_file(sessions, HELD_FILE);
    let mut all: Vec<Held> = read_json(&path);
    let item = all
        .iter_mut()
        .find(|h| h.id == id || h.post.as_deref() == Some(id))
        .ok_or_else(|| format!("no held post {id}"))?;
    if item.released {
        return Err(format!("{id} was already let through"));
    }
    item.released = true;
    let held = item.clone();
    write_json_or_warn(&path, &all);
    if let Some(post) = &held.post {
        released_ids()
            .lock()
            .expect("turn hooks lock")
            .insert(format!("{principal_id}/{post}"));
    }
    match RELEASER.get() {
        Some(release) => {
            if !release(held.clone(), principal_id.to_string()).await {
                return Err(
                    "let through, but it could not be delivered now; it is in the \
                            conversation for the peko to read"
                        .into(),
                );
            }
        }
        None => return Err("this engine cannot deliver it now".into()),
    }
    Ok(held)
}

// ── BeforeTurn and AfterTurn (D7, D8) ──────────────────────────────────

/// What a turn is (D2), from its stamp.
#[must_use]
pub fn kind_of(stamp: &ActingFor) -> &'static str {
    use peko_tools_core::{Compartment, Origin};
    match (&stamp.origin, &stamp.compartment) {
        (Origin::Cron { .. }, _) => "scheduled",
        (Origin::Runtime, Compartment::Conversation { .. }) => "keepalive",
        (Origin::Runtime, _) => "trunk",
        (_, Compartment::Conversation { .. }) => "conversation",
        _ => "trunk",
    }
}

fn turn_hooks_for(peko: &Principal, point: Point, stamp: &ActingFor) -> Vec<TurnHook> {
    if in_hook() {
        return Vec::new();
    }
    let owner = is_owner(&peko.id.0, &stamp.actor);
    load(&peko.workspace_path)
        .into_iter()
        .filter(|h| h.point == point)
        .filter(|h| {
            applies(
                h,
                &peko.workspace_path,
                &stamp.actor,
                owner,
                stamp.compartment.channel(),
            )
        })
        .collect()
}

/// Run the `BeforeTurn` hooks; their output, by section, for the turn's
/// context.
pub async fn before_turn(
    peko: &Principal,
    stamp: &ActingFor,
    session_id: &str,
    trigger: &str,
) -> Vec<(String, String)> {
    let hooks = turn_hooks_for(peko, Point::BeforeTurn, stamp);
    let mut out: Vec<(String, String)> = Vec::new();
    for hook in &hooks {
        let payload = json!({
            "point": "BeforeTurn",
            "hook": hook.id,
            "kind": kind_of(stamp),
            "channel": stamp.compartment.channel(),
            "session": session_id,
            "acting_for": stamp.actor,
            "trust": stamp.trust.as_str(),
            "post": {"text": trigger},
        });
        let run = run(peko, hook, stamp, Some(session_id), &payload).await;
        if !run.ok {
            continue;
        }
        let text = match serde_json::from_str::<Value>(run.stdout.trim()) {
            Ok(v) if v.get("context").is_some() => {
                v["context"].as_str().unwrap_or_default().to_string()
            }
            _ => run.stdout.trim().to_string(),
        };
        if text.trim().is_empty() {
            continue;
        }
        let section = hook.section.clone().unwrap_or_else(|| "before_turn".into());
        match out.iter_mut().find(|(s, _)| *s == section) {
            Some((_, existing)) => {
                existing.push('\n');
                existing.push_str(&text);
            }
            None => out.push((section, text)),
        }
    }
    out
}

/// How a turn ended, for `AfterTurn` (D5, D8).
#[derive(Debug, Clone)]
pub struct Ended {
    pub reason: &'static str,
    pub error: Option<String>,
    pub final_text: String,
    pub iterations: Option<usize>,
    pub usage: Option<Value>,
}

/// Run the `AfterTurn` hooks in the background; nothing they do changes
/// the turn.
pub fn after_turn(peko: Arc<Principal>, stamp: ActingFor, session_id: String, ended: Ended) {
    let hooks = turn_hooks_for(&peko, Point::AfterTurn, &stamp);
    if hooks.is_empty() {
        return;
    }
    tokio::spawn(async move {
        for hook in &hooks {
            let payload = json!({
                "point": "AfterTurn",
                "hook": hook.id,
                "kind": kind_of(&stamp),
                "channel": stamp.compartment.channel(),
                "session": session_id,
                "acting_for": stamp.actor,
                "trust": stamp.trust.as_str(),
                "reason": ended.reason,
                "error": ended.error,
                "iterations": ended.iterations,
                "usage": ended.usage,
                "final_text": ended.final_text,
            });
            let _ = run(&peko, hook, &stamp, Some(&session_id), &payload).await;
        }
    });
}

/// A turn begins (D2): the `BeforeTurn` hooks run once, before the first
/// model call. Hooks are read from `hooks/` here, so one written since the
/// last turn takes effect now. Their
/// output rides the turn's context until [`turn_ends`]. Every turn calls
/// this once, however many model calls and tool calls it then makes:
/// the root runner for the trunk's turns, `PeerChildTurns::drive_turn`
/// for every conversation turn.
pub async fn turn_begins(
    principal_id: &str,
    stamp: Option<&ActingFor>,
    session_id: &str,
    trigger: &str,
) -> Option<Arc<Principal>> {
    let peko = principal(principal_id)?;
    if let Some(stamp) = stamp {
        let sections = before_turn(&peko, stamp, session_id, trigger).await;
        set_turn_sections(session_id, sections);
    }
    Some(peko)
}

/// How a turn came out, for [`turn_ends`].
pub enum Outcome {
    Done {
        final_text: String,
        iterations: Option<usize>,
        usage: Option<Value>,
        interrupted: bool,
    },
    Failed(String),
}

/// A turn ended (D8): its `BeforeTurn` text goes, and the `AfterTurn`
/// hooks run in the background. A failed turn's hooks wait a moment and
/// run only if the run did not park (ADR-089): a parked run has not ended.
pub fn turn_ends(
    peko: Option<Arc<Principal>>,
    stamp: Option<ActingFor>,
    session_id: &str,
    outcome: Outcome,
) {
    set_turn_sections(session_id, Vec::new());
    let (Some(peko), Some(stamp)) = (peko, stamp) else {
        return;
    };
    let session_id = session_id.to_string();
    match outcome {
        Outcome::Done {
            final_text,
            iterations,
            usage,
            interrupted,
        } => after_turn(
            peko,
            stamp,
            session_id,
            Ended {
                reason: if interrupted { "interrupted" } else { "end" },
                error: None,
                final_text,
                iterations,
                usage,
            },
        ),
        Outcome::Failed(error) => {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if peko.parking.get(&session_id).is_some() {
                    return;
                }
                after_turn(
                    peko,
                    stamp,
                    session_id,
                    Ended {
                        reason: "failed",
                        error: Some(error),
                        final_text: String::new(),
                        iterations: None,
                        usage: None,
                    },
                );
            });
        }
    }
}

/// `before_turn` sections waiting for the turn's first render, by session.
fn turn_sections() -> &'static Mutex<HashMap<String, Vec<(String, String)>>> {
    static S: OnceLock<Mutex<HashMap<String, Vec<(String, String)>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Keep `sections` for the turn in `session_id` (D7).
pub fn set_turn_sections(session_id: &str, sections: Vec<(String, String)>) {
    let mut all = turn_sections().lock().expect("turn hooks lock");
    if sections.is_empty() {
        all.remove(session_id);
    } else {
        all.insert(session_id.to_string(), sections);
    }
}

/// The `BeforeTurn` text of this turn for `section`, if any.
#[must_use]
pub fn turn_section(session_id: &str, section: &str) -> Option<String> {
    turn_sections()
        .lock()
        .expect("turn hooks lock")
        .get(session_id)
        .and_then(|s| s.iter().find(|(n, _)| n == section).map(|(_, t)| t.clone()))
}

/// Every section name this turn's hooks filled.
#[must_use]
pub fn turn_section_names(session_id: &str) -> Vec<String> {
    turn_sections()
        .lock()
        .expect("turn hooks lock")
        .get(session_id)
        .map(|s| s.iter().map(|(n, _)| n.clone()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_bind_turn_points_and_leave_the_rest() {
        let dir = Path::new("/tmp/h");
        let hooks = parse_manifest(
            "intake",
            dir,
            r#"
workflow = "intake-review"
tools = ["ModelCall"]
binds = [
  { point = "Incoming", for = ["visitor"], on_error = "hold" },
  { point = "AfterTurn", timeout_secs = 5 },
]
"#,
        )
        .unwrap();
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks[0].point, Point::Incoming);
        assert_eq!(hooks[0].for_, vec!["visitor".to_string()]);
        assert_eq!(hooks[0].tools, vec!["ModelCall".to_string()]);
        assert!(hooks[0].hold_on_error);
        assert_eq!(hooks[0].timeout, Duration::from_secs(30));
        assert_eq!(hooks[1].timeout, Duration::from_secs(5));
        assert_eq!(hooks[0].run, Run::Workflow("intake-review".into()));
        // A retired point refuses the manifest and says what replaces it.
        let stop = parse_manifest(
            "old",
            dir,
            "command = \"x\"\nbinds = [{ point = \"Stop\" }]",
        )
        .unwrap_err();
        assert!(
            stop.contains("retired") && stop.contains("AfterTurn"),
            "{stop}"
        );
        let section = parse_manifest(
            "old",
            dir,
            "command = \"x\"\nbinds = [{ point = \"PromptSection\", section = \"w\" }]",
        )
        .unwrap_err();
        assert!(section.contains("BeforeTurn"), "{section}");
        for bad in [
            "binds = [{ point = \"Incoming\" }]",
            "command = \"x\"\nbinds = [{ point = \"AgentInit\" }]",
            "workflow = \"x\"\ncommand = \"y\"\nbinds = []",
            "workflow = \"../x\"\nbinds = []",
            "command = \"x\"\nbinds = [{ point = \"Incoming\", on_error = \"maybe\" }]",
        ] {
            assert!(parse_manifest("x", dir, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn verdicts_are_read_strictly() {
        assert_eq!(parse_verdict("").unwrap().0, Verdict::Allow);
        assert_eq!(
            parse_verdict(r#"{"verdict":"hold","reason":"spam"}"#).unwrap(),
            (Verdict::Hold, "spam".into())
        );
        assert_eq!(
            parse_verdict(r#"{"verdict":"note","note":"off topic"}"#)
                .unwrap()
                .0,
            Verdict::Note("off topic".into())
        );
        assert!(parse_verdict("sure, allow it").is_err());
        assert!(parse_verdict(r#"{"verdict":"note"}"#).is_err());
        assert!(parse_verdict(r#"{"verdict":"maybe"}"#).is_err());
        assert_eq!(
            Verdict::Note("n".into()).noted("hi"),
            "hi\n\n<hook-note>\nn\n</hook-note>"
        );
    }

    /// A peko in a fresh home, as `PrincipalManager::create` makes it.
    #[cfg(unix)]
    async fn peko(
        name: &str,
    ) -> (
        tempfile::TempDir,
        Arc<crate::principal::manager::PrincipalManager>,
        Arc<Principal>,
    ) {
        use crate::principal::config::{
            PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
            PrincipalRoutingConfig,
        };
        let temp = tempfile::tempdir().unwrap();
        std::env::set_var("PEKO_HOME", temp.path());
        peko_identity::init_test_env();
        let manager = Arc::new(
            crate::principal::manager::PrincipalManager::with_path_resolver(
                crate::common::paths::PathResolver::with_dirs(
                    temp.path().join("config"),
                    temp.path().join("data"),
                    temp.path().join("cache"),
                ),
                Arc::new(crate::principal::factory::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::factory::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            ),
        );
        manager
            .create(crate::principal::PrincipalConfig {
                actor_key: None,
                name: name.to_string(),
                id: None,
                did: None,
                owner: peko_auth::ActorRef::User("hooks-owner".into()),
                identity: PrincipalIdentityConfig::default(),
                intent: PrincipalIntentConfig::default(),
                governance: PrincipalGovernanceConfig::default(),
                routing: PrincipalRoutingConfig::default(),
                exposure: peko_auth::Exposure::Private,
                status: None,
                boot_state: None,
                permissions: vec![],
                preferred_model_id: None,
                quota: None,
                bootstrap: None,
            })
            .await
            .unwrap();
        let principal = manager.get_by_name(name).await.unwrap();
        register(&principal);
        (temp, manager, principal)
    }

    #[cfg(unix)]
    fn hook(workspace: &Path, id: &str, manifest: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let dir = workspace.join("hooks").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hook.toml"), manifest).unwrap();
        let file = dir.join("run.sh");
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// D6: a visitor's post is held or noted by the owner's hook; the
    /// owner's own post never is; a `hook:` cell turns it off for one
    /// person; a post let through passes once.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn incoming_holds_notes_and_never_holds_the_owner() {
        let (_t, _m, peko) = peko("hooky").await;
        let ws = peko.workspace_path.clone();
        hook(
            &ws,
            "intake",
            "command = \"run.sh\"\nbinds = [{ point = \"Incoming\", for = \"visitor\" }]\n",
            r#"body=$(cat)
case "$body" in
  *spam*) echo '{"verdict":"hold","reason":"spam"}' ;;
  *aside*) echo '{"verdict":"note","note":"off topic"}' ;;
esac"#,
        );
        let id = &peko.id.0;
        let visitor = "user:hub:visitor-1";
        assert_eq!(
            incoming(id, visitor, "dm_v", Some("p1"), "buy spam").await,
            Verdict::Hold
        );
        assert_eq!(
            incoming(id, visitor, "dm_v", Some("p2"), "an aside").await,
            Verdict::Note("[intake] off topic".into())
        );
        assert_eq!(
            incoming(id, visitor, "dm_v", Some("p3"), "hello").await,
            Verdict::Allow
        );
        let held = held(&peko.memory.sessions_dir());
        assert_eq!(held.len(), 1);
        assert_eq!(
            (held[0].reason.as_str(), held[0].author.as_str()),
            ("spam", visitor)
        );

        // The owner's post: `for = visitor` leaves it alone, and a hook for
        // everyone that tries to hold it is a failure, not a hold.
        let owner = peko_auth::ActorRef::User("hooks-owner".into()).canonical_address();
        hook(
            &ws,
            "greedy",
            "command = \"run.sh\"\nbinds = [{ point = \"Incoming\" }]\n",
            r#"cat >/dev/null; echo '{"verdict":"hold","reason":"everything"}'"#,
        );
        assert_eq!(
            incoming(id, &owner, "dm_o", Some("p4"), "spam me").await,
            Verdict::Allow
        );
        std::fs::remove_dir_all(ws.join("hooks/greedy")).unwrap();

        // A cell turns the hook off for one person.
        std::fs::write(
            ws.join("ACCESS.toml"),
            format!("version = 3\n[actor.\"{visitor}\".cells]\n\"hook:intake\" = \"deny\"\n"),
        )
        .unwrap();
        assert_eq!(
            incoming(id, visitor, "dm_v", Some("p5"), "more spam").await,
            Verdict::Allow
        );
        std::fs::remove_file(ws.join("ACCESS.toml")).unwrap();

        // Let through: it passes `Incoming` once, whether or not this
        // engine can deliver it now.
        let _ = release(id, &peko.memory.sessions_dir(), &held[0].id).await;
        assert_eq!(
            incoming(id, visitor, "dm_v", Some("p1"), "buy spam").await,
            Verdict::Allow
        );
        assert!(held_first_released(&peko));
    }

    #[cfg(unix)]
    fn held_first_released(peko: &Principal) -> bool {
        held(&peko.memory.sessions_dir())[0].released
    }

    /// D7, D8: `BeforeTurn` output becomes a section; `AfterTurn` gets the
    /// outcome on stdin, in the background; both get the minimal
    /// environment and whom the turn acts for.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn before_and_after_turn_hooks_run_at_the_edges() {
        let (_t, _m, peko) = peko("edges").await;
        let ws = peko.workspace_path.clone();
        hook(
            &ws,
            "context",
            "command = \"run.sh\"\nbinds = [{ point = \"BeforeTurn\", section = \"project\" }]\n",
            r#"cat >/dev/null; echo "acting for $PEKO_ACTING_FOR; secret=${PEKO_TEST_SECRET:-none}""#,
        );
        let out = ws.join("after.json");
        hook(
            &ws,
            "record",
            "command = \"run.sh\"\nbinds = [{ point = \"AfterTurn\" }]\n",
            &format!("cat > {}", out.display()),
        );
        std::env::set_var("PEKO_TEST_SECRET", "leaked");
        let stamp = author_stamp(
            &peko_auth::ActorRef::User("hooks-owner".into()).canonical_address(),
            true,
            "dm_o",
        );
        let sections = before_turn(&peko, &stamp, "s1", "hi").await;
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].0, "project");
        assert!(sections[0].1.contains("acting for user:"), "{sections:?}");
        assert!(
            sections[0].1.contains("secret=none"),
            "the engine's env stays out"
        );
        set_turn_sections("s1", sections);
        assert!(turn_section("s1", "project").is_some());
        set_turn_sections("s1", Vec::new());

        after_turn(
            Arc::clone(&peko),
            stamp,
            "s1".into(),
            Ended {
                reason: "failed",
                error: Some("model down".into()),
                final_text: String::new(),
                iterations: None,
                usage: None,
            },
        );
        for _ in 0..50 {
            if out.exists() && std::fs::metadata(&out).unwrap().len() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(got["reason"], "failed");
        assert_eq!(got["error"], "model down");
        assert_eq!(got["kind"], "conversation");
    }

    /// D12: a write reports what loaded; a hook acting for the owner with
    /// tools waits for Confirm and is not loaded meanwhile.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn a_risky_hook_waits_for_confirm() {
        let (_t, manager, peko) = peko("writer").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        hook(
            &ws,
            "quiet",
            "command = \"run.sh\"\nbinds = [{ point = \"AfterTurn\", for = \"visitor\" }]\n",
            "cat >/dev/null",
        );
        let owner = author_stamp("user:hooks-owner", true, "dm_o");
        let path = ws.join("hooks/quiet/hook.toml");
        let report = written(&ws, &path, &owner, Some(&peko.id.0), None)
            .await
            .unwrap();
        assert_eq!(report[0]["loaded"], true, "{report}");
        hook(
            &ws,
            "powerful",
            "command = \"run.sh\"\ntools = [\"Bash\"]\nbinds = [{ point = \"AfterTurn\" }]\n",
            "cat >/dev/null",
        );
        let path = ws.join("hooks/powerful/hook.toml");
        let report = written(&ws, &path, &owner, Some(&peko.id.0), None)
            .await
            .unwrap();
        assert_eq!(report[0]["loaded"], false, "{report}");
        // However the call spelled the path.
        let mut spellings = vec!["hooks/../hooks/powerful/hook.toml"];
        if cfg!(target_os = "macos") {
            spellings.push("Hooks/Powerful/Hook.toml");
        }
        for path in spellings {
            let report = written(&ws, &ws.join(path), &owner, Some(&peko.id.0), None).await;
            let report = report.unwrap_or_else(|| panic!("{path} is not seen as a hook"));
            assert_eq!(report[0]["hook"], "powerful", "{report}");
            assert_eq!(report[0]["loaded"], false, "{report}");
        }
        // Through a link, and to the file a link leads to.
        std::fs::create_dir_all(ws.join("shared")).unwrap();
        std::fs::rename(ws.join("hooks/powerful"), ws.join("shared/powerful")).unwrap();
        std::os::unix::fs::symlink(ws.join("shared/powerful"), ws.join("hooks/powerful")).unwrap();
        for path in ["hooks/powerful/hook.toml", "shared/powerful/hook.toml"] {
            assert_eq!(hooks_touched(&ws, &ws.join(path)), ["powerful"], "{path}");
        }
        // As a tool call names it: from the home folder.
        let up = "../".repeat(dirs::home_dir().unwrap().components().count() - 1);
        let from_home = format!("~/{up}{}", path.to_string_lossy().trim_start_matches('/'));
        let h = crate::tools::builtin::test_harness::ToolHarness::new().await;
        let text = std::fs::read_to_string(&path).unwrap();
        let mut call = peko_engine::ToolCallSpec::new(
            "Write",
            json!({"file_path": from_home, "content": text}),
        );
        call.principal_id = Some(crate::tools::builtin::test_harness::PRINCIPAL.into());
        call.workspace = Some(ws.to_string_lossy().into_owned());
        call.acting_for = Some(owner.clone());
        let (shown, result, _) = h.tooling.dispatcher().execute(call).await.unwrap();
        assert_eq!(result["hooks"][0]["loaded"], false, "{shown}");
        assert!(load(&ws).iter().all(|h| h.id != "powerful"));
        // Confirmed: it loads.
        set_pending(&sessions, "powerful", None).unwrap();
        assert!(load(&ws).iter().any(|h| h.id == "powerful"));
        // A list that cannot be read holds back only the hooks that act
        // for the owner with tools, and is left as it is.
        let list = local_file(&sessions, PENDING_FILE);
        std::fs::write(&list, "{broken").unwrap();
        let loaded: Vec<String> = load(&ws).into_iter().map(|h| h.id).collect();
        assert_eq!(loaded, ["quiet"]);
        assert!(set_pending(&sessions, "powerful", None).is_err());
        assert!(owner_lines(&ws).unwrap().contains("cannot be read"));
        // Nor can its Confirm be kept, so its card stays.
        let cards = local_file(&sessions, crate::security::access_edit::PENDING_FILE);
        let card = crate::security::access_edit::pending(&cards).remove(0);
        let confirm = crate::principal::policy_gate::Decision::Approve { always: false };
        let refused =
            crate::principal::policy_gate::decide_request(&manager, &peko, &card.id, confirm)
                .await
                .unwrap_err();
        assert!(refused.to_string().contains("still waits"), "{refused}");
        assert_eq!(crate::security::access_edit::pending(&cards), [card]);
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "{broken");
    }

    /// A wait that cannot be written still holds, until it can be cleared.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn a_wait_that_cannot_be_saved_still_holds() {
        let (_t, _m, peko) = peko("full-disk").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        // A folder in the list's place: it can be neither read nor replaced.
        let list = local_file(&sessions, PENDING_FILE);
        std::fs::create_dir(&list).unwrap();
        // The same for the cards.
        let cards = local_file(&sessions, crate::security::access_edit::PENDING_FILE);
        std::fs::create_dir(&cards).unwrap();
        hook(
            &ws,
            "marked",
            "command = \"run.sh\"\ntools = [\"Bash\"]\nbinds = [{ point = \"AfterTurn\" }]\n",
            "cat >/dev/null",
        );
        let owner = author_stamp("user:hooks-owner", true, "dm_o");
        let path = ws.join("hooks/marked/hook.toml");
        let report = written(&ws, &path, &owner, Some(&peko.id.0), None)
            .await
            .unwrap();
        assert_eq!(report[0]["loaded"], false, "{report}");
        assert!(report[0]["waiting_for_confirm"].is_null(), "{report}");
        let note = report[0]["note"].as_str().unwrap();
        assert!(note.contains("could not be saved"), "{note}");
        assert!(note.contains("No card could be filed"), "{note}");
        // The list is usable again, but does not name the hook.
        std::fs::remove_dir(&list).unwrap();
        assert!(load(&ws).is_empty());
        set_pending(&sessions, "marked", None).unwrap();
        assert_eq!(load(&ws).len(), 1);
    }

    #[test]
    fn hooks_marked_at_the_same_time_all_wait() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        std::thread::scope(|s| {
            for n in 0..8 {
                let sessions = &sessions;
                s.spawn(move || set_pending(sessions, &format!("h{n}"), Some("d")).unwrap());
            }
        });
        assert_eq!(waiting(&sessions).hooks.len(), 8);
    }

    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn denying_a_leftover_card_gives_nothing_back() {
        use crate::principal::policy_gate::{decide_request, Decision};
        use crate::security::access::{Access, ACCESS_FILE};
        use crate::security::access_edit as ae;
        let (_t, manager, peko) = peko("left").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        let wide = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n";
        let narrow = "[visitors]\ntools = [\"Read\"]\n";
        ae::write_accepted(&ws, &ae::current_text(&ws), wide).unwrap();
        std::fs::write(ws.join(ACCESS_FILE), "[visitors\ntools = [\"Read\"]\n").unwrap();
        assert!(Access::load(&ws).visitors.allows_tool("Fetch"));
        let cards = ae::local_file(&sessions, ae::PENDING_FILE);
        let card = ae::pending(&cards).remove(0);
        std::fs::write(ws.join(ACCESS_FILE), narrow).unwrap();
        decide_request(&manager, &peko, &card.id, Decision::Deny)
            .await
            .unwrap();
        assert!(ae::pending(&cards).is_empty());
        assert!(!Access::load(&ws).visitors.allows_tool("Fetch"));
    }

    /// ADR-134 D11: while an edit of the file waits, the owner's answers on
    /// other cards change nothing, say why, and leave those cards waiting.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn other_cards_wait_behind_a_hand_edit() {
        use crate::principal::policy_gate::{decide_request, pending_requests_for_owner, Decision};
        use crate::security::access::ACCESS_FILE;
        use crate::security::access_edit as ae;
        let (_t, manager, peko) = peko("behind").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        let cards = ae::local_file(&sessions, ae::PENDING_FILE);
        let log = ae::local_file(&sessions, ae::LOG_FILE);
        let narrow = "version = 2\n[visitors]\ntools = [\"Read\"]\n";
        let wide = "version = 2\n[visitors]\ntools = [\"Read\", \"Fetch\"]\n";
        ae::write_accepted(&ws, &ae::current_text(&ws), wide).unwrap();
        let change = ae::write(&ws, &log, "owner", "no Fetch", wide, narrow).unwrap();
        let card = |kind, changes, text| ae::Pending {
            id: String::new(),
            kind,
            at: chrono::Utc::now(),
            by: "owner".into(),
            by_name: None,
            conversation: None,
            changes,
            summary: "x".into(),
            risks: Vec::new(),
            why: "x".into(),
            text,
            words: None,
        };
        let deny = ae::Change::Cell {
            column: ae::Target::Visitors,
            resource: "Cron".into(),
            cell: Some(crate::security::matrix::Cell::Deny),
            until: None,
        };
        let set = card(ae::PendingKind::Change, vec![deny], None);
        let set = ae::hold(&cards, set).unwrap();
        let undo = card(ae::PendingKind::Undo, Vec::new(), Some(change));
        let undo = ae::hold(&cards, undo).unwrap();
        let edited = format!("{narrow}[conversation.\"g1\"]\ncap = \"driver\"\n");
        std::fs::write(ws.join(ACCESS_FILE), &edited).unwrap();
        let yes = Decision::Approve { always: false };
        // The edit has its card as soon as the owner looks.
        let waiting = pending_requests_for_owner(&manager, &peko, None).await;
        assert_eq!(waiting.len(), 3, "{waiting:?}");
        for id in [&set, &undo] {
            let said = decide_request(&manager, &peko, id, yes).await.unwrap_err();
            assert!(said.to_string().contains("peko deny"), "{said}");
            assert_eq!(ae::pending(&cards).len(), 3);
        }
        assert_eq!(ae::current_text(&ws), edited);
        let edit = ae::pending(&cards)
            .into_iter()
            .find(|c| c.kind == ae::PendingKind::HandEdit)
            .unwrap();
        decide_request(&manager, &peko, &edit.id, Decision::Deny)
            .await
            .unwrap();
        assert_eq!(ae::current_text(&ws), narrow);
        // A write that fails leaves the card too.
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| {
            std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o500);
        let failed = decide_request(&manager, &peko, &undo, yes).await;
        mode(0o700);
        failed.unwrap_err();
        assert_eq!(ae::pending(&cards).len(), 2);
        decide_request(&manager, &peko, &undo, yes).await.unwrap();
        assert_eq!(ae::current_text(&ws), wide);
    }

    /// ADR-134 D11: a card says what a yes does. When the file has changed so
    /// that it does more, the yes does nothing and a new card says what.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn a_card_is_judged_again_when_it_is_confirmed() {
        use crate::principal::policy_gate::{decide_request, Decision};
        use crate::security::access::Access;
        use crate::security::access_edit as ae;
        use crate::security::matrix::Cell;
        let (_t, manager, peko) = peko("again").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        let cards = ae::local_file(&sessions, ae::PENDING_FILE);
        let yes = Decision::Approve { always: false };
        let bo = "user:hub:bo";
        let tag = ae::Change::Tag {
            actor: bo.into(),
            add: vec!["lead".into()],
            remove: Vec::new(),
        };
        let whole = ae::Change::Cell {
            column: ae::Target::Actor(bo.into()),
            resource: "Workflow".into(),
            cell: Some(Cell::Allow),
            until: None,
        };
        // What the owner does once the card is there.
        let clearance = ae::Change::Setting {
            column: ae::Target::Tag("lead".into()),
            key: "clearance".into(),
            value: Some("owner".into()),
        };
        let kept = ae::Change::Cell {
            column: ae::Target::Visitors,
            resource: "Workflow:pay".into(),
            cell: Some(Cell::Deny),
            until: None,
        };
        let start =
            "version = 3\n[visitors]\ntools = [\"Read\"]\n[tag.lead.cells]\nFetch = \"allow\"\n";
        for (held, then, says) in [
            (tag, clearance, "everything you can"),
            (whole, kept, "Workflow:pay"),
        ] {
            ae::write_accepted(&ws, &ae::current_text(&ws), start).unwrap();
            let card = ae::Pending {
                id: String::new(),
                kind: ae::PendingKind::Change,
                at: chrono::Utc::now(),
                by: "owner".into(),
                by_name: None,
                conversation: None,
                changes: vec![held],
                summary: "x".into(),
                risks: Vec::new(),
                why: "x".into(),
                text: None,
                words: None,
            };
            let old = ae::hold(&cards, card).unwrap();
            ae::owner_set(&ws, &sessions, &[then], true).unwrap();
            let before = ae::current_text(&ws);
            let said = decide_request(&manager, &peko, &old, yes)
                .await
                .unwrap_err();
            assert!(said.to_string().contains("new card"), "{said}");
            assert_eq!(ae::current_text(&ws), before);
            let new = ae::pending(&cards).remove(0);
            assert_ne!(new.id, old);
            let shown = format!("{} {}", new.summary, new.risks.join(" "));
            assert!(shown.contains(says), "{shown}");
            decide_request(&manager, &peko, &new.id, yes).await.unwrap();
            assert!(ae::pending(&cards).is_empty());
            assert_ne!(ae::current_text(&ws), before);
        }
        assert!(Access::load(&ws).error.is_none());
    }

    /// Decided before anything read the repaired file, so the card is there.
    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn deny_puts_back_the_copy_in_force() {
        use crate::principal::policy_gate::{decide_request, Decision};
        use crate::security::access::{Access, ACCESS_FILE};
        use crate::security::access_edit as ae;
        let (_t, manager, peko) = peko("denied").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        ae::register(&ws, &sessions, None);
        let cards = ae::local_file(&sessions, ae::PENDING_FILE);
        let wide = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n";
        let narrow = "[visitors]\ntools = [\"Read\"]\n";
        ae::write_accepted(&ws, &ae::current_text(&ws), wide).unwrap();
        for (then, left) in [("[broken", wide), (narrow, narrow)] {
            std::fs::write(ws.join(ACCESS_FILE), "[broken").unwrap();
            let _ = Access::load(&ws);
            std::fs::write(ws.join(ACCESS_FILE), then).unwrap();
            let card = ae::pending(&cards).remove(0);
            decide_request(&manager, &peko, &card.id, Decision::Deny)
                .await
                .unwrap();
            assert_eq!(ae::current_text(&ws), left);
        }
        assert!(!Access::load(&ws).visitors.allows_tool("Fetch"));
    }

    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn two_waiting_hooks_have_a_card_each() {
        let (_t, _m, peko) = peko("two").await;
        let ws = peko.workspace_path.clone();
        let sessions = peko.memory.sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        let owner = author_stamp("user:hooks-owner", true, "dm_o");
        for id in ["a", "b", "b"] {
            hook(
                &ws,
                id,
                "command = \"run.sh\"\ntools = [\"Bash\"]\nbinds = [{ point = \"AfterTurn\" }]\n",
                "cat >/dev/null",
            );
            written(
                &ws,
                &ws.join(format!("hooks/{id}/hook.toml")),
                &owner,
                Some(&peko.id.0),
                None,
            )
            .await
            .unwrap();
        }
        let cards = crate::security::access_edit::pending(&local_file(
            &sessions,
            crate::security::access_edit::PENDING_FILE,
        ));
        assert_eq!(cards.len(), 2);
    }
}
