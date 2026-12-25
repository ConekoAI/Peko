//! The fixed trust floor (ADR-078 D6): what no run may do below a given
//! trust, whatever its policy says. Everything here is a pure function of
//! the stamp, the tool, and the path; the dispatcher applies it to every
//! call.

use crate::common::paths::is_pekos_dir_name;
use std::path::{Component, Path, PathBuf};

use peko_tools_core::ActingFor;

use super::access::{Grant, Reach, Unreached};
use super::matrix::Cell;

/// Built-in tools only an owner run gets. `Plan` reads and writes every
/// plan the principal holds, and plans have no compartment, so a run
/// acting for anyone else would reach the owner's. `Bash` runs as the OS
/// user, so no path rule holds it: it would read every conversation the
/// runtime keeps, its keys, and its settings. `Secret` asks the owner
/// for a secret (ADR-116): from anyone else's run that would be a way to
/// phish the owner.
/// `Changes` undoes the owner's files (ADR-117). `Browser` is signed in
/// as the owner (ADR-119); `Computer` acts in the owner's own signed-in
/// apps (ADR-123). `Machines` reaches the owner's other computers
/// (ADR-145). `Hub` posts and deals on PekoHub in the owner's name
/// (ADR-156).
pub const OWNER_ONLY_TOOLS: &[&str] = &[
    "Plan", "Bash", "Secret", "Changes", "Browser", "Computer", "Machines", "Hub", "Page",
];

/// `Channel` actions only the owner decides: `create` / `invite` change
/// who can reach the principal and whom it can reach (ADR-082 D6);
/// `role` changes the instructions it follows in a conversation (ADR-087
/// D6); `join` puts
/// the principal in a group someone else runs (ADR-098 D2). `wake` with
/// `human` is one too (ADR-128 D5; see [`channel_owner_action`]). A visitor's
/// run gets them only as the owner's decision: refused unless its
/// `ACCESS.toml` section sets `ask_owner`, and then each call waits for
/// the owner ([`crate::security::judge::owner_decides`], ADR-113 D1).
pub const CHANNEL_OWNER_ACTIONS: &[&str] = &[
    "create", "invite", "role", "remove", "register", "link", "join",
];

/// The `Channel` owner action `params` call, if any.
#[must_use]
pub fn channel_owner_action<'a>(tool_name: &str, params: &'a serde_json::Value) -> Option<&'a str> {
    if tool_name != "Channel" {
        return None;
    }
    let action = params["action"].as_str()?;
    if CHANNEL_OWNER_ACTIONS.contains(&action) {
        return Some(action);
    }
    // ADR-128 D5: `human` makes the peko take people's posts that
    // address no one, which is what a group's chair does.
    (action == "wake"
        && params["policy"]
            .as_str()
            .is_some_and(|p| p.eq_ignore_ascii_case("human")))
    .then_some("wake")
}

/// The longest brief an `Agent` `as_owner` call may hand the owner
/// (ADR-100 D1), in characters: the owner reads all of it.
pub const OWNER_TASK_BRIEF_MAX: usize = 4_000;

/// Whether `params` hand a task to the owner (`Agent` `as_owner`,
/// ADR-100).
#[must_use]
pub fn is_owner_task(tool_name: &str, params: &serde_json::Value) -> bool {
    tool_name == "Agent" && params["as_owner"].as_bool() == Some(true)
}

/// Whether `stamp` is a run another peko started in a group (ADR-120
/// D5): it acts for that peko, at the group's ceiling or below. Such a
/// run may hand work that needs the owner's full access up to the owner,
/// who decides; nothing runs with that access until they approve.
#[must_use]
pub fn is_peer_request(stamp: &ActingFor) -> bool {
    !stamp.is_owner()
        && stamp.actor.starts_with("principal:")
        && stamp
            .compartment
            .channel()
            .is_some_and(|c| c.starts_with("group:") || c.starts_with("chan_"))
}

/// Why `stamp` may not hand this task to the owner, if it may not
/// (ADR-100 D1, ADR-120 D5). Only a run the owner started in a
/// conversation others share may, or one another peko started in a
/// group: the owner's own runs need no hand-off, and no one else's run
/// (a visitor's) may fill the owner's queue.
#[must_use]
pub fn owner_task_refusal(
    stamp: &ActingFor,
    tool_name: &str,
    params: &serde_json::Value,
) -> Option<String> {
    if !is_owner_task(tool_name, params) {
        return None;
    }
    if stamp.is_owner() {
        return Some(
            "You already act for your owner with their full access here; call Agent without \
             as_owner."
                .into(),
        );
    }
    if !stamp.owner_request && !is_peer_request(stamp) {
        return Some(format!(
            "Only a turn your owner, or another peko in a group, started can hand work to your \
             owner (as_owner); this run acts for {}.",
            shown_actor(&stamp.actor)
        ));
    }
    if params["action"].as_str().is_some_and(|a| a != "new") {
        return Some("as_owner works only with action \"new\".".into());
    }
    let path = params["path"].as_str().unwrap_or_default();
    if path.contains('/') {
        return Some(
            "With as_owner, `path` is a bare slug naming the task (no `/`); the task runs in \
             your owner's own sessions."
                .into(),
        );
    }
    let length = params["prompt"].as_str().map_or(0, |p| p.chars().count());
    if length > OWNER_TASK_BRIEF_MAX {
        return Some(format!(
            "The brief is {length} characters; your owner reads all of it, so keep it under \
             {OWNER_TASK_BRIEF_MAX}."
        ));
    }
    None
}

/// Why `stamp` may not make this particular call, if it may not: the
/// per-action part of the floor, beside the per-tool [`tool_refusal`].
/// The nightly memory pass only reads with `Cron` and `Async`, and compacts
/// no session.
/// `ask_owner` is the visitor's `ACCESS.toml` switch: with it on, an
/// owner action is not refused here but goes to the owner, except
/// `remove`, which a visitor's run never asks for (ADR-133 D11).
#[must_use]
pub fn action_refusal(
    stamp: &ActingFor,
    tool_name: &str,
    params: &serde_json::Value,
    ask_owner: bool,
) -> Option<String> {
    if super::memory_gate::is_memory_run(stamp) {
        return memory_run_action_refusal(tool_name, params);
    }
    if !stamp.is_untrusted() {
        return None;
    }
    let action = channel_owner_action(tool_name, params)?;
    // ADR-133 D11: a visitor's run never takes someone out of a group,
    // not even as a request for the owner.
    if ask_owner && action != "remove" {
        return None;
    }
    let what = match action {
        "role" => "Choosing the role for a conversation",
        "remove" => "Removing someone from a group",
        "join" => "Joining a group",
        "wake" => "Taking a group's posts that address no one",
        _ => "Creating groups and inviting people",
    };
    Some(format!(
        "{what} is not available while acting for {}, and this conversation's requests are \
         not sent to the owner.",
        shown_actor(&stamp.actor)
    ))
}

/// An actor address as a refusal message shows it: a peko's wire form
/// `principal:<route>` reads as `peko:<route>` (models quote these
/// messages to people).
pub(crate) fn shown_actor(actor: &str) -> String {
    match actor.strip_prefix("principal:") {
        Some(rest) => format!("peko:{rest}"),
        None => actor.to_string(),
    }
}

/// Workspace files only an owner run may write. Everything an agent's
/// prompt is built from, plus the policy itself.
pub const PROTECTED_FILES: &[&str] = &[
    "peko.toml",
    // Legacy name, kept until the rename to `peko.toml` has happened.
    "principal.toml",
    "POLICY.md",
    "ACCESS.toml",
    "kb/MEMORY.md",
    "kb/index.md",
    "kb/CONVENTIONS.md",
    // What the nightly pass is asked to do when it reflects.
    "kb/REFLECTION.md",
];

/// Workspace trees only an owner run may write: the constitution (what
/// runs and what every agent is told), the notes injected into specific
/// agents' prompts, and the dream notebook whose lessons the nightly pass
/// promotes into `kb/CONVENTIONS.md` (ADR-080 D7), and the memory files
/// every prompt lists by their descriptions (ADR-129 D4).
pub const PROTECTED_DIRS: &[&str] = &[
    "roles",
    "skills",
    "hooks",
    "mcp",
    "workflows",
    "plugins",
    "kb/roles",
    "kb/groups",
    "kb/dreams",
    "kb/memory",
    // ADR-136 D4: what the tidy-up took out of `kb/MEMORY.md`.
    "kb/archive",
];

/// Where proposals land. The runtime writes here; no run may.
pub const INBOX_DIR: &str = "kb/inbox";

/// The seed the peko grew from (ADR-127 D10). The runtime writes it once,
/// at creation; no run's file tools may.
pub const ORIGIN_DIR: &str = crate::principal::seed_origin::ORIGIN_DIR;

/// The Peko home a peko's workspace sits in: `<home>/pekos/<name>` (or the
/// pre-0.1.0 `<home>/principals/<name>`).
fn peko_home(workspace: &Path) -> Option<&Path> {
    let root = workspace.parent()?;
    if !is_pekos_dir_name(root.file_name()?) {
        return None;
    }
    root.parent()
}

/// Whether `path` lies in some principal's runtime-local tree
/// (`…/pekos/<name>/local/`, or the legacy `…/principals/<name>/local/`):
/// its sessions, ledger, plans, memory index, and schedules. `path` must
/// already be [`resolve`]d.
#[must_use]
pub fn in_principal_local(path: &Path) -> bool {
    let parts: Vec<_> = path.components().map(Component::as_os_str).collect();
    parts
        .windows(3)
        .any(|w| is_pekos_dir_name(w[0]) && w[2] == "local")
}

/// Whether `path` is the runtime's own state, which only owner runs reach:
/// anything in the Peko home outside `workspace` (every conversation's
/// channel log, the runtime's identity and vault, its settings) and any
/// principal's runtime-local tree, wherever the data directory is.
/// Both arguments must already be [`resolve`]d.
#[must_use]
pub fn is_runtime_state(workspace: Option<&Path>, path: &Path) -> bool {
    if in_principal_local(path) {
        return true;
    }
    let Some(workspace) = workspace else {
        return false;
    };
    peko_home(workspace).is_some_and(|home| path.starts_with(home) && !path.starts_with(workspace))
}

/// Whether `path` is in a DM between two people, the requests to start
/// one, or a person's block list (ADR-095 D6). No run reaches these, the
/// owner's included: they are people's own conversations, and no peko is
/// in them. `Bash` runs as the OS user and can still read the files.
/// `path` must already be [`resolve`]d.
#[must_use]
pub fn in_people_only(path: &Path) -> bool {
    let is = |part: &std::ffi::OsStr, name: &str| same_name(&part.to_string_lossy(), name);
    if path.components().any(|c| is(c.as_os_str(), "dm_requests"))
        || path
            .file_name()
            .is_some_and(|name| is(name, "blocked_people.json"))
    {
        return true;
    }
    path.ancestors()
        .find(|dir| {
            dir.parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "channels")
        })
        .is_some_and(is_person_dm_dir)
}

/// Whether `dir` holds a DM between two people: kind `dm`, both
/// participants persons.
fn is_person_dm_dir(dir: &Path) -> bool {
    let Ok(bytes) = std::fs::read(dir.join("meta.json")) else {
        return false;
    };
    let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let people = meta["participants"].as_array().map_or(0, |all| {
        all.iter()
            .filter(|p| p.as_str().is_some_and(|p| p.starts_with("user:")))
            .count()
    });
    meta["kind"] == "dm" && people == 2
}

/// Whether a search from `root` would read a DM between two people
/// (ADR-095 D6): `root` is in one, or holds a channels directory that has
/// one. `candidates` are where channel directories live.
fn search_reaches_people(root: &Path, candidates: &[PathBuf]) -> bool {
    if in_people_only(root) {
        return true;
    }
    candidates
        .iter()
        .filter(|channels| channels.starts_with(root))
        .any(|channels| {
            std::fs::read_dir(channels).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| is_person_dm_dir(&entry.path()))
            })
        })
}

/// Why a non-owner run may not search from `root`, if it may not: a
/// recursive `Glob` / `Grep` from an ancestor of the runtime's state would
/// read it. `data_dir` is the runtime's data directory (sessions live
/// there when it is outside the Peko home).
#[must_use]
pub fn search_root_refusal(
    stamp: &ActingFor,
    workspace: Option<&Path>,
    data_dir: Option<&Path>,
    root: &Path,
) -> Option<String> {
    let root = resolve(root);
    let workspace = workspace.map(resolve);
    let home = workspace
        .as_deref()
        .and_then(peko_home)
        .map(Path::to_path_buf);
    // ADR-095 D6: people's own conversations, for every run.
    let candidates: Vec<PathBuf> = home
        .iter()
        .map(|h| h.join("runtime/channels"))
        .chain(
            data_dir
                .map(resolve)
                .into_iter()
                .flat_map(|d| [d.join("runtime/channels"), d.join("channels")]),
        )
        .collect();
    if search_reaches_people(&root, &candidates) {
        return Some(format!(
            "a search from {} would read conversations between people, which no peko \
             reads; search a narrower folder",
            root.display()
        ));
    }
    if stamp.is_owner() {
        return None;
    }
    let reaches = |state: &Path| state.starts_with(&root);
    let covers_state = home.as_deref().is_some_and(reaches)
        || data_dir.map(resolve).as_deref().is_some_and(reaches);
    covers_state.then(|| {
        format!(
            "a search from {} would read the runtime's conversations and keys; while acting \
             for {} ({}) search inside the workspace or a project folder",
            root.display(),
            shown_actor(&stamp.actor),
            stamp.trust.as_str()
        )
    })
}

/// Whether `path` lies in some principal's tool ledger
/// (`…/pekos/<name>/local/ledger/`, ADR-079 D5). Only the
/// dispatcher writes there. `path` must already be [`resolve`]d.
#[must_use]
pub fn in_tool_ledger(path: &Path) -> bool {
    let parts: Vec<_> = path.components().map(Component::as_os_str).collect();
    parts
        .windows(4)
        .any(|w| is_pekos_dir_name(w[0]) && w[2] == "local" && w[3] == "ledger")
}

/// Why `stamp` may not call `tool_name`, if it may not: the fixed floor
/// ([`floor_tool_refusal`]), then the owner's `ACCESS.toml`
/// ([`unlisted_tool`]). `mcp_server` is `Some` for an MCP method: the
/// server it belongs to.
#[must_use]
pub fn tool_refusal(
    stamp: &ActingFor,
    tool_name: &str,
    mcp_server: Option<&str>,
    reach: Option<&Reach>,
) -> Option<String> {
    let resources = super::matrix::resource_keys(
        tool_name,
        mcp_server.map(|server| (server, tool_name)),
        &serde_json::Value::Null,
    );
    floor_tool_refusal(stamp, tool_name)
        .or_else(|| unlisted_tool(stamp, tool_name, &resources, reach))
}

/// What the nightly memory pass, and an agent it starts, may call
/// ([`super::memory_gate::is_memory_run`]): the tools its brief and
/// `kb/REFLECTION.md` name, and the ones needed to use those. It lists what
/// the pass has, so a tool added later, or an MCP server the owner
/// connects, stays out until it is judged. Nothing here may run a command:
/// text a stranger wrote must not reach one. `Skill` opens without its
/// command lines (the dispatcher's `skill_commands`), `Cron` and `Async`
/// only read and `Agent` compacts no session
/// ([`memory_run_action_refusal`]), and `Write` and `Edit` leave nothing
/// that runs later ([`memory_run_write_refusal`]).
const MEMORY_RUN_TOOLS: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "Glob",
    "Grep",
    "Session",
    "ToolLog",
    "ChannelRead",
    "ChannelSend",
    // The addresses `ChannelSend` takes.
    "Contacts",
    "Agent",
    // The roles `Agent` takes, and what an agent answers.
    "RoleCatalog",
    "Async",
    "Plan",
    "Task",
    "Skill",
    "Cron",
];

/// Why the nightly pass may not make this call of a tool it has, if it may
/// not: a job or a background call it started would run without its limits,
/// and a session it compacted would keep its prompt as someone else's words.
fn memory_run_action_refusal(tool_name: &str, params: &serde_json::Value) -> Option<String> {
    let action = params["action"].as_str().unwrap_or_default();
    match tool_name {
        "Cron" if !matches!(action, "list" | "history") => Some(
            "The nightly memory pass only reads the schedule (`Cron` actions `list` and \
             `history`): a job it made or started would run without the pass's limits. If a job \
             should change, tell your owner with `ChannelSend`."
                .into(),
        ),
        "Async" if !matches!(action, "output" | "status" | "list" | "stop") => Some(
            "The nightly memory pass starts no tool in the background. Call the tool itself, or \
             hand the reading to an agent with `Agent`."
                .into(),
        ),
        // It goes on from someone's conversation with a prompt, which the
        // session keeps as that person's own message.
        "Agent" if action == "compact" => Some(
            "The nightly memory pass compacts no session: what it wrote there would read as the \
             words of whoever the session is with. Sessions compact on their own; to look into \
             one, read it with `Session`, or start an agent of your own with `Agent` action `new`."
                .into(),
        ),
        _ => None,
    }
}

/// The files the nightly pass may write: text nothing on a computer runs.
/// `.txt` is not among them: `CMakeLists.txt` and `requirements.txt` are
/// acted on by what builds a project.
const NOTE_EXTENSIONS: &[&str] = &["md", "markdown", "csv", "tsv"];

/// Why the nightly pass may not write `target`, if it may not: the engine
/// or the computer would run the file, or do what it says, later. That is
/// anything in the folders whose files name something to run, and anywhere
/// any file that is not a note: a script another job calls, `peko.toml`, a
/// schedule, a shell's startup file. Nor does it write the rules visitors
/// are held to, since it reads what they wrote: `POLICY.md`, `ACCESS.toml`,
/// and what a conversation's brief approves.
#[must_use]
pub(crate) fn memory_run_write_refusal(workspace: Option<&Path>, target: &Path) -> Option<String> {
    let target = resolve(target);
    let runs = workspace.is_some_and(|workspace| {
        let root = resolve(workspace);
        let top = target
            .strip_prefix(&root)
            .ok()
            .and_then(|relative| relative.components().next())
            .map(|top| top.as_os_str().to_string_lossy().into_owned());
        crate::principal::seed::RUNS_COMMANDS_DIRS
            .iter()
            .any(|dir| {
                top.as_deref().is_some_and(|top| same_name(top, dir))
                // The folder may itself be a link to somewhere else.
                || target.starts_with(resolve(&root.join(dir)))
            })
    });
    let note = target
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| NOTE_EXTENSIONS.iter().any(|n| ext.eq_ignore_ascii_case(n)));
    let rules = workspace.map(resolve).is_some_and(|root| {
        let kept = [super::policy::POLICY_FILE, super::access::ACCESS_FILE];
        kept.iter().map(|file| root.join(file)).any(|file| {
            // The file may itself be a link to somewhere else.
            same_path(&target, &file) || target == resolve(&file)
        }) || super::access::is_brief(&root, &target)
    });
    if note && !runs && !rules {
        return None;
    }
    let path = target.display();
    Some(if rules {
        format!(
            "The nightly memory pass does not write {path}: it reads what other people wrote, \
             and that file decides how they are treated. What to remember for a conversation \
             goes in its `NOTES.md`; if a rule should change, tell your owner with `ChannelSend`."
        )
    } else if runs {
        format!(
            "The nightly memory pass does not write {path}: files in `workflows/`, `hooks/` and \
             `mcp/` run later, without the pass's limits. If one should change, note what and \
             why in `kb/dreams/` and tell your owner with `ChannelSend`."
        )
    } else {
        format!(
            "The nightly memory pass writes only notes (`.md`, `.csv`, `.tsv`), not \
             {path}: another kind of file may run or change settings later. Write it as a `.md` \
             note, or tell your owner with `ChannelSend` what should change."
        )
    })
}

/// Whether `path` is the file a skill is loaded from.
#[must_use]
pub(crate) fn is_skill_file(path: &Path) -> bool {
    resolve(path)
        .file_name()
        .is_some_and(|name| same_name(&name.to_string_lossy(), "SKILL.md"))
}

/// Why no rule and no approval gives `stamp` the tool, if none does.
#[must_use]
pub fn floor_tool_refusal(stamp: &ActingFor, tool_name: &str) -> Option<String> {
    if stamp.compartment.is_community() {
        return Some("Public community turns can only write a text reply.".into());
    }
    if super::memory_gate::is_memory_run(stamp) && !MEMORY_RUN_TOOLS.contains(&tool_name) {
        return Some(format!(
            "`{tool_name}` is not available in the nightly memory pass: the pass reads other \
             people's conversations, so it has only tools that run nothing. Keep what you \
             learned with `Write` and `Edit`; when something needs doing, tell your owner with \
             `ChannelSend`."
        ));
    }
    if stamp.is_owner() {
        return None;
    }
    if tool_name == "Bash" {
        return Some(format!(
            "`Bash` is not available while acting for {} ({}): only work done for the owner \
             gets the shell. Use the file tools inside the workspace, or ask the owner for the \
             result.",
            shown_actor(&stamp.actor),
            stamp.trust.as_str()
        ));
    }
    OWNER_ONLY_TOOLS.contains(&tool_name).then(|| {
        format!(
            "`{tool_name}` holds the owner's internal work and is not available while acting \
             for {} ({}). Track this conversation's work in your replies or with `Task`.",
            shown_actor(&stamp.actor),
            stamp.trust.as_str()
        )
    })
}

/// Why the owner's `ACCESS.toml` does not give an untrusted `stamp` a call
/// of the tool that uses `resources` ([`super::matrix::resource_keys`],
/// ADR-113 D2). `None` for runs the file does not bind and for tools the
/// floor holds back. Without a `reach`, such a run gets [`Reach::none`].
#[must_use]
pub fn unlisted_tool(
    stamp: &ActingFor,
    tool_name: &str,
    resources: &[(String, Option<String>)],
    reach: Option<&Reach>,
) -> Option<String> {
    if !stamp.is_untrusted() || floor_tool_refusal(stamp, tool_name).is_some() {
        return None;
    }
    let none = Reach::none();
    let rule = &reach.unwrap_or(&none).rule;
    let (resource, kind) = resources.first()?;
    // A row that asks is not a missing one: the dispatcher puts the call to
    // the owner.
    if rule
        .call_cell(resource, kind.as_deref())
        .is_some_and(|cell| cell.runs() || cell == Cell::Ask)
    {
        return None;
    }
    let who = shown_actor(&stamp.actor);
    // ADR-134: a tool is there for its open parts (`Workflow:triage`).
    let whole = kind.as_ref().unwrap_or(resource);
    if rule.has_open_part(whole) {
        return kind.is_some().then(|| {
            format!(
                "`{resource}` is not available while acting for {who}: the owner's ACCESS.toml \
                 lists other parts of `{whole}` for this visitor, not this one"
            )
        });
    }
    let what = match whole.strip_prefix("mcp:") {
        Some(server) => format!("`{tool_name}` (MCP server `{server}`)"),
        None => format!("`{tool_name}`"),
    };
    Some(format!(
        "{what} is not available while acting for {who}: the owner's `ACCESS.toml` does not list \
         it for this visitor"
    ))
}

/// `path` as the disk opens it, however much of it exists: links are
/// followed, one whose target is not there yet too, and `..` leaves the
/// folder a link leads to (on Windows, the one the path names). So a link
/// in the workspace cannot point a check at one place and a call at another.
#[must_use]
pub fn resolve(path: &Path) -> PathBuf {
    // As many links in a row as a system follows before it gives up.
    resolve_links(path, 40)
}

fn resolve_links(path: &Path, links: u8) -> PathBuf {
    let mut lexical = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if cfg!(unix) {
                    if let Ok(real) = lexical.canonicalize() {
                        lexical = real;
                    }
                }
                lexical.pop();
            }
            other => lexical.push(other),
        }
    }
    let mut existing = lexical.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut out = canonical;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                if let (Ok(target), true) = (existing.read_link(), links > 0) {
                    let mut led = resolve_links(parent, links - 1).join(target);
                    led.extend(rest.iter().rev());
                    return resolve_links(&led, links - 1);
                }
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => return lexical,
        }
    }
}

/// Whether the disk takes `a` and `b` for the same name. macOS and Windows
/// ignore letter case, so what is written under one spelling is read under
/// another. [`resolve`] gives a path as the disk spells it, but only as far
/// as it exists.
pub(super) fn same_name(a: &str, b: &str) -> bool {
    let folded = |name: &str| name.to_uppercase().to_lowercase();
    let same = || {
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(b)
        } else {
            folded(a) == folded(b)
        }
    };
    a == b || cfg!(any(target_os = "macos", windows)) && same()
}

/// [`same_name`] for whole paths.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    same_name(&a.to_string_lossy(), &b.to_string_lossy())
}

/// `path` relative to `workspace` when it is one of the protected files or
/// inside a protected tree, that file or tree spelled as it is here. Both
/// arguments must already be [`resolve`]d.
#[must_use]
pub fn protected_relative(workspace: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(workspace).ok()?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    let inside = |dir: &str| {
        let ends = relative
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([relative.len()])
            .nth(dir.matches('/').count())?;
        same_name(&relative[..ends], dir).then(|| format!("{dir}{}", &relative[ends..]))
    };
    PROTECTED_FILES
        .iter()
        .find(|file| same_name(&relative, file))
        .map(|file| (*file).to_string())
        .or_else(|| {
            let dirs = PROTECTED_DIRS.iter().copied();
            dirs.chain([INBOX_DIR, ORIGIN_DIR]).find_map(inside)
        })
}

/// What the floor does with a file-tool call on one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathDecision {
    Allow,
    /// A non-owner write that is filed for the owner instead: to a
    /// protected file, or (`by_row`) where a row says `propose`.
    Propose {
        relative: String,
        by_row: bool,
    },
    Deny(String),
    /// The owner's `ACCESS.toml` does not list the path for this visitor
    /// (ADR-113 D4), or a row says `ask` (`asks`). Refused, unless a row or
    /// the rule sends such requests to the owner: `grant` is what listing
    /// it would take.
    Unlisted {
        reason: String,
        grant: Grant,
        asks: bool,
    },
}

/// The floor's decision for `stamp` touching `path` (ADR-078 D6).
///
/// - Every run: no write into another principal's workspace (ADR-066 D9),
///   into the proposal inbox, or into any tool ledger (ADR-079).
/// - Non-owner runs: no read of another principal's workspace or of the
///   runtime's own state ([`is_runtime_state`]: conversation logs,
///   sessions, keys, settings), and a write to a protected file becomes a
///   proposal.
/// - Untrusted runs: only this conversation's own folder and the paths
///   the owner's `ACCESS.toml` lists (`reach`, ADR-113 D4); without a
///   `reach`, [`Reach::none`].
/// Local-state files the runtime alone writes (ADR-134 D7.2).
const RUNTIME_KEPT_FILES: &[(&str, &str)] = &[
    ("blocks.json", "the record of whom this peko stopped"),
    (
        crate::security::access_edit::PENDING_FILE,
        "the access changes waiting for the owner",
    ),
    (
        crate::security::access_edit::LOG_FILE,
        "the log of access changes",
    ),
    (
        crate::security::access_edit::LAST_FILE,
        "the last access matrix the owner accepted",
    ),
];

/// What `target` is, when only the runtime may write it: the workspace's
/// `ACCESS.toml`, or a peko's approvals, change log, stops or access state.
fn runtime_kept(workspace: Option<&Path>, target: &Path) -> Option<&'static str> {
    if workspace.is_some_and(|ws| {
        protected_relative(ws, target).as_deref() == Some(super::access::ACCESS_FILE)
    }) {
        return Some("this peko's access matrix");
    }
    if !is_runtime_state(workspace, target) {
        return None;
    }
    let name = target.file_name()?.to_string_lossy();
    if let Some((_, what)) = RUNTIME_KEPT_FILES
        .iter()
        .find(|(file, _)| same_name(&name, file))
    {
        return Some(what);
    }
    target.components().find_map(|c| {
        let name = c.as_os_str().to_string_lossy();
        if same_name(&name, "approvals") {
            Some("the owner's approval requests")
        } else if same_name(&name, "changes") {
            Some("the log of what each turn changed")
        } else {
            None
        }
    })
}

#[must_use]
pub fn check_path(
    stamp: &ActingFor,
    workspace: Option<&Path>,
    path: &Path,
    write: bool,
    reach: Option<&Reach>,
) -> PathDecision {
    let target = resolve(path);
    if in_people_only(&target) {
        return PathDecision::Deny(format!(
            "{} is a conversation between people (or their requests or blocks); no peko \
             reads or writes it",
            target.display()
        ));
    }
    if write && in_tool_ledger(&target) {
        return PathDecision::Deny(format!(
            "{} is a tool ledger; only the runtime writes it",
            target.display()
        ));
    }
    let workspace = workspace.map(resolve);
    // ADR-134 D7.2: what only the runtime writes, whoever the run acts for.
    if write {
        if let Some(what) = runtime_kept(workspace.as_deref(), &target) {
            return PathDecision::Deny(format!(
                "{} is {what}; only the runtime writes it. Change who may do what with \
                 `Access` (`show`, `set`, `undo`).",
                target.display()
            ));
        }
    }
    if let Some(workspace) = &workspace {
        let principals_root = workspace
            .parent()
            .filter(|root| root.file_name().is_some_and(is_pekos_dir_name));
        if let Some(root) = principals_root {
            let foreign = target.starts_with(root) && !target.starts_with(workspace);
            if foreign && (write || !stamp.is_owner()) {
                return PathDecision::Deny(format!("{} belongs to another peko", target.display()));
            }
        }
    }
    if !stamp.is_owner() && is_runtime_state(workspace.as_deref(), &target) {
        return PathDecision::Deny(format!(
            "{} is the runtime's own state (conversations, keys, settings); only work \
             done for the owner reaches it",
            target.display()
        ));
    }
    let mut by_row = false;
    if stamp.is_untrusted() {
        let Some(workspace) = workspace.as_deref() else {
            return PathDecision::Deny(format!(
                "{} is not reachable while acting for {}: this peko has no workspace bound",
                target.display(),
                shown_actor(&stamp.actor)
            ));
        };
        let none = Reach::none();
        let reach = reach.unwrap_or(&none);
        let refusal = reach.path_refusal(workspace, &target, write);
        // A write to a protected file is never applied: it is filed for
        // the owner below, whatever the file shares. A row naming it says
        // whether changes are taken at all.
        let protected = write && protected_relative(workspace, &target).is_some();
        let row = match reach.rule.path_cell(workspace, &target, write) {
            Some((cell, Some(row))) if row.write => Some(cell),
            _ => None,
        };
        match refusal {
            _ if protected && row != Some(Cell::Deny) => {
                by_row = matches!(row, Some(Cell::Propose | Cell::Ask));
            }
            None => {}
            Some(Unreached::Never(reason)) => return PathDecision::Deny(reason),
            Some(Unreached::Proposed { relative }) => {
                return PathDecision::Propose {
                    relative,
                    by_row: true,
                }
            }
            Some(Unreached::Unlisted {
                reason,
                relative,
                asks,
            }) => {
                let grant = if write {
                    Grant::Write(relative)
                } else {
                    Grant::Read(relative)
                };
                return PathDecision::Unlisted {
                    reason,
                    grant,
                    asks,
                };
            }
        }
    }
    if !write {
        return PathDecision::Allow;
    }
    let Some(workspace) = &workspace else {
        return PathDecision::Allow;
    };
    match protected_relative(workspace, &target) {
        Some(relative)
            if relative == INBOX_DIR || relative.starts_with(&format!("{INBOX_DIR}/")) =>
        {
            PathDecision::Deny(format!(
                "nothing was written: `{INBOX_DIR}/` holds changes waiting for the owner's \
                 decision, and only the runtime files them there. To put something to your \
                 owner, send it to them (`ChannelSend`); your own notes go elsewhere under `kb/`"
            ))
        }
        Some(relative)
            if relative == ORIGIN_DIR || relative.starts_with(&format!("{ORIGIN_DIR}/")) =>
        {
            PathDecision::Deny(format!(
                "{relative} is the seed this peko grew from; only the runtime writes it, once"
            ))
        }
        Some(relative) if !stamp.is_owner() => PathDecision::Propose { relative, by_row },
        _ => PathDecision::Allow,
    }
}

/// The paths a call opens in the peko's name, and whether it writes each.
/// Empty for tools the path floor does not cover. `Attach` takes relative
/// paths from `workspace`; the others' are absolute by now.
#[must_use]
pub fn file_tool_targets(
    tool_name: &str,
    params: &serde_json::Value,
    workspace: Option<&Path>,
) -> Vec<(PathBuf, bool)> {
    let text = |key: &str| params.get(key).and_then(|v| v.as_str());
    let path = |key: &str| text(key).map(crate::tools::builtin::paths::expand_tilde);
    match tool_name {
        "Read" => path("file_path").map(|p| (p, false)).into_iter().collect(),
        "Write" => path("file_path").map(|p| (p, true)).into_iter().collect(),
        // Its errors say what the file holds, so it reads too.
        "Edit" => path("file_path")
            .map(|p| [(p.clone(), true), (p, false)])
            .into_iter()
            .flatten()
            .collect(),
        "Grep" => path("path").map(|p| (p, false)).into_iter().collect(),
        // The search starts in the folder the pattern names first, which
        // may be a link.
        "Glob" => path("path")
            .map(|p| {
                let pattern = text("pattern").unwrap_or_default();
                (crate::tools::builtin::fs::glob::start(&p, pattern), false)
            })
            .into_iter()
            .collect(),
        "Attach" => params["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str())
            .map(|raw| {
                let path = crate::tools::builtin::paths::expand_tilde(raw);
                (
                    workspace.map_or_else(|| path.clone(), |ws| ws.join(&path)),
                    false,
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Glob patterns a non-owner run may not use: absolute, home-relative,
/// or climbing out of their base.
#[must_use]
pub fn glob_pattern_escapes(pattern: &str) -> bool {
    pattern.starts_with('/')
        || pattern.starts_with('~')
        || Path::new(pattern)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-128 D5: `wake` `human` is the owner's decision; `mention` and
    /// `off` stay the peko's own.
    #[test]
    fn taking_unaddressed_posts_is_the_owners_decision() {
        let wake = |policy: &str| serde_json::json!({"action": "wake", "policy": policy});
        assert_eq!(
            channel_owner_action("Channel", &wake("human")),
            Some("wake")
        );
        assert_eq!(
            channel_owner_action("Channel", &wake("Human")),
            Some("wake")
        );
        assert_eq!(channel_owner_action("Channel", &wake("mention")), None);
        assert_eq!(channel_owner_action("Channel", &wake("off")), None);
        assert_eq!(channel_owner_action("ChannelSend", &wake("human")), None);
    }
    use peko_tools_core::{Compartment, Origin, Trust};

    fn stamp(trust: Trust) -> ActingFor {
        ActingFor {
            origin_actor: None,
            actor: "user:hub:x".into(),
            name: None,
            trust,
            compartment: Compartment::Conversation {
                channel: "dm_x".into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        }
    }

    /// ADR-120 D5: a turn another peko started in a group may hand a task
    /// to the owner; in a DM, or for a person who is not the owner, it
    /// may not.
    #[test]
    fn another_pekos_request_in_a_group_hands_a_task_to_the_owner() {
        let task = serde_json::json!({
            "prompt": "Clone the repo and run the tests; report which fail",
            "path": "run-tests",
            "as_owner": true,
        });
        let peer = |channel: &str| ActingFor {
            actor: "principal:hub:5d0c".into(),
            name: Some("juno".into()),
            compartment: Compartment::Conversation {
                channel: channel.into(),
            },
            ..stamp(Trust::Untrusted)
        };
        for group in ["group:stats-team", "chan_ab12cd34"] {
            assert!(is_peer_request(&peer(group)), "{group}");
            assert!(
                owner_task_refusal(&peer(group), "Agent", &task).is_none(),
                "{group}"
            );
        }
        let in_dm = peer("dm_00ff");
        assert!(!is_peer_request(&in_dm));
        assert!(owner_task_refusal(&in_dm, "Agent", &task).is_some());
        let visitor = ActingFor {
            actor: "visitor:hub:9".into(),
            ..peer("group:stats-team")
        };
        assert!(!is_peer_request(&visitor));
        assert!(owner_task_refusal(&visitor, "Agent", &task).is_some());
    }

    /// ADR-100 D1: only the owner's own turn in a shared room hands a
    /// task to them, as a new task with a short-enough brief.
    #[test]
    fn only_the_owners_capped_turn_hands_a_task_to_them() {
        let task = |extra: serde_json::Value| {
            let mut params = serde_json::json!({
                "prompt": "Run cargo test in ~/repo and report failures",
                "path": "run-tests",
                "as_owner": true,
            });
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            params
        };
        let mut capped = stamp(Trust::Untrusted);
        capped.owner_request = true;
        assert!(owner_task_refusal(&capped, "Agent", &task(serde_json::json!({}))).is_none());
        let mut capped_trusted = stamp(Trust::Untrusted);
        capped_trusted.owner_request = true;
        assert!(
            owner_task_refusal(&capped_trusted, "Agent", &task(serde_json::json!({}))).is_none()
        );

        let guest = owner_task_refusal(
            &stamp(Trust::Untrusted),
            "Agent",
            &task(serde_json::json!({})),
        )
        .expect("a guest's turn is refused");
        assert!(guest.contains("Only a turn your owner"), "{guest}");
        let owner = owner_task_refusal(&stamp(Trust::Owner), "Agent", &task(serde_json::json!({})))
            .expect("the owner's own run needs no hand-off");
        assert!(owner.contains("without as_owner"), "{owner}");
        assert!(owner_task_refusal(
            &capped,
            "Agent",
            &task(serde_json::json!({"action": "resume"}))
        )
        .is_some());
        assert!(owner_task_refusal(
            &capped,
            "Agent",
            &task(serde_json::json!({"path": "sess:/elsewhere"}))
        )
        .is_some());
        let long = "x".repeat(OWNER_TASK_BRIEF_MAX + 1);
        assert!(
            owner_task_refusal(&capped, "Agent", &task(serde_json::json!({"prompt": long})))
                .is_some()
        );
        // Without the flag it is an ordinary call.
        let plain = serde_json::json!({"prompt": "x", "path": "y"});
        assert!(owner_task_refusal(&stamp(Trust::Untrusted), "Agent", &plain).is_none());
        assert!(!is_owner_task("Bash", &task(serde_json::json!({}))));
    }

    struct Tree {
        _dir: tempfile::TempDir,
        mine: PathBuf,
        other: PathBuf,
    }

    fn tree() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config/pekos");
        let mine = root.join("mine");
        let other = root.join("other");
        std::fs::create_dir_all(mine.join("kb")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        Tree {
            mine: resolve(&mine),
            other: resolve(&other),
            _dir: dir,
        }
    }

    #[test]
    fn both_folder_names_are_runtime_state() {
        for folder in ["pekos", "principals"] {
            let base = PathBuf::from("/home/u/.peko");
            let local = base.join(folder).join("ada/local/sessions/x.jsonl");
            let ledger = base.join(folder).join("ada/local/ledger/0.jsonl");
            assert!(in_principal_local(&local), "{folder}");
            assert!(in_tool_ledger(&ledger), "{folder}");
            assert_eq!(
                peko_home(&base.join(folder).join("ada")),
                Some(base.as_path()),
                "{folder}"
            );
        }
        assert!(!in_principal_local(Path::new("/home/u/notes/ada/local/x")));
    }

    /// What `text` (an `ACCESS.toml`) gives the untrusted test stamp.
    fn reach(text: &str) -> Reach {
        crate::security::access::Access::parse(text)
            .unwrap()
            .for_stamp(&stamp(Trust::Untrusted), &|a: &str, b: &str| a == b)
    }

    /// ADR-113 D2: an untrusted run gets the tools and MCP servers the
    /// owner's file lists, and nothing else.
    #[test]
    fn untrusted_runs_get_only_listed_tools_and_mcp_servers() {
        let low = stamp(Trust::Untrusted);
        let listed = reach("[visitors]\ntools = [\"Read\", \"MCP\"]\nmcp = [\"docs\"]\n");
        assert!(tool_refusal(&low, "Read", None, Some(&listed)).is_none());
        assert!(tool_refusal(&low, "MCP", None, Some(&listed)).is_none());
        assert!(tool_refusal(&low, "Fetch", None, Some(&listed)).is_some());
        assert!(tool_refusal(&low, "mcp__docs__search", Some("docs"), Some(&listed)).is_none());
        let refused = tool_refusal(&low, "mcp__mail__send", Some("mail"), Some(&listed)).unwrap();
        assert!(refused.contains("ACCESS.toml"), "{refused}");
        // A tool name is no MCP server id, and the reverse.
        assert!(tool_refusal(&low, "docs", None, Some(&listed)).is_some());
        assert!(tool_refusal(&low, "Read", Some("Read"), Some(&listed)).is_some());
        // Without a file's reach: the conversation and nothing shared.
        assert!(tool_refusal(&low, "ChannelSend", None, None).is_none());
        assert!(tool_refusal(&low, "Fetch", None, None).is_some());
        assert!(tool_refusal(&low, "mcp__docs__search", Some("docs"), None).is_some());
        // What listing it would take, for the owner's *Always*.
        for (resource, grant) in [
            ("Fetch", Grant::Tool("Fetch".into())),
            ("mcp:mail", Grant::Mcp("mail".into())),
            ("mcp:mail/send", Grant::Part("mcp:mail/send".into())),
            ("Workflow:triage", Grant::Part("Workflow:triage".into())),
        ] {
            assert_eq!(Grant::of(resource), grant);
        }
        // The floor's tools are never "unlisted": no one is asked for them.
        for tool in ["Bash", "Plan"] {
            let resources = [(tool.to_string(), None)];
            assert!(unlisted_tool(&low, tool, &resources, Some(&listed)).is_none());
        }
        // The file does not bind owner runs.
        assert!(tool_refusal(&stamp(Trust::Owner), "Fetch", None, None).is_none());
    }

    #[test]
    fn only_owner_runs_get_the_shell() {
        for trust in [Trust::Untrusted] {
            let reason = tool_refusal(&stamp(trust), "Bash", None, None).expect("refused");
            assert!(reason.contains("owner"), "{reason}");
        }
        assert!(tool_refusal(&stamp(Trust::Owner), "Bash", None, None).is_none());
        assert!(tool_refusal(&ActingFor::runtime(), "Bash", None, None).is_none());
    }

    /// ADR-095 D6: a DM between two people, the requests to start one,
    /// and the block list are out of every run's reach, the owner's too;
    /// a DM with a peko stays the owner's.
    #[test]
    fn no_run_reaches_conversations_between_people() {
        let t = tree();
        let home = t.mine.parent().unwrap().parent().unwrap().to_path_buf();
        let channels = home.join("runtime/channels");
        for (dir, participants) in [
            ("dm_people", vec!["user:local:local", "user:hub:bob"]),
            ("dm_peko", vec!["user:local:local", "principal:hub:p"]),
        ] {
            std::fs::create_dir_all(channels.join(dir)).unwrap();
            std::fs::write(
                channels.join(dir).join("meta.json"),
                serde_json::json!({"kind": "dm", "participants": participants}).to_string(),
            )
            .unwrap();
        }
        let owner = stamp(Trust::Owner);
        for path in [
            channels.join("dm_people/events.jsonl"),
            channels.join("dm_people"),
            home.join("runtime/dm_requests/dm_x.json"),
            home.join("runtime/blocked_people.json"),
        ] {
            for write in [false, true] {
                assert!(
                    matches!(
                        check_path(&owner, Some(&t.mine), &path, write, None),
                        PathDecision::Deny(_)
                    ),
                    "{} write={write}",
                    path.display()
                );
            }
        }
        assert!(matches!(
            check_path(
                &owner,
                Some(&t.mine),
                &channels.join("dm_peko/events.jsonl"),
                false,
                None
            ),
            PathDecision::Allow
        ));
        for root in [&home, &channels, &channels.join("dm_people")] {
            assert!(
                search_root_refusal(&owner, Some(&t.mine), None, root).is_some(),
                "{}",
                root.display()
            );
        }
        assert!(
            search_root_refusal(&owner, Some(&t.mine), None, &channels.join("dm_peko")).is_none()
        );
    }

    /// The runtime's conversations, keys and settings are the owner's:
    /// a trusted run reads its workspace and the owner's projects, not them.
    #[test]
    fn only_owner_runs_reach_the_runtimes_own_state() {
        let t = tree();
        let home = t.mine.parent().unwrap().parent().unwrap().to_path_buf();
        let dir = tempfile::tempdir().unwrap();
        let data = resolve(dir.path());
        let project = data.join("projects/site/README.md");
        let state = [
            home.join("runtime/channels/dm_abc/events.jsonl"),
            home.join("runtime/identity.toml"),
            home.join("vault.enc"),
            home.join("pekos/channels/chan_x/events.jsonl"),
            data.join("pekos/mine/local/sessions/s.jsonl"),
            data.join("pekos/other/local/sessions/s.jsonl"),
            t.mine.join("local/sessions/s.jsonl"),
        ];
        for trust in [Trust::Untrusted] {
            for path in &state {
                for write in [false, true] {
                    assert!(
                        matches!(
                            check_path(&stamp(trust), Some(&t.mine), path, write, None),
                            PathDecision::Deny(_)
                        ),
                        "{trust:?} {} write={write}",
                        path.display()
                    );
                }
            }
        }
        for path in &state[..3] {
            assert_eq!(
                check_path(&stamp(Trust::Owner), Some(&t.mine), path, false, None),
                PathDecision::Allow
            );
        }
        assert_eq!(
            check_path(
                &stamp(Trust::Owner),
                Some(&t.mine),
                &t.mine.join("notes.md"),
                false,
                None
            ),
            PathDecision::Allow
        );
        assert_eq!(
            check_path(&stamp(Trust::Owner), Some(&t.mine), &project, false, None),
            PathDecision::Allow,
            "the owner still reads their projects"
        );
    }

    #[test]
    fn non_owner_searches_may_not_start_above_the_runtimes_state() {
        let t = tree();
        let home = t.mine.parent().unwrap().parent().unwrap().to_path_buf();
        let dir = tempfile::tempdir().unwrap();
        let data = resolve(&dir.path().join("Application Support/peko"));
        let trusted = stamp(Trust::Untrusted);
        // The filesystem root holding the state: `/`, or on Windows the
        // drive (`/` there is the current drive's root, maybe another one).
        let fs_root = home.ancestors().last().unwrap().to_path_buf();
        for root in [home.clone(), home.parent().unwrap().to_path_buf(), fs_root] {
            assert!(
                search_root_refusal(&trusted, Some(&t.mine), Some(&data), &root).is_some(),
                "{}",
                root.display()
            );
        }
        assert!(search_root_refusal(&trusted, Some(&t.mine), Some(&data), dir.path()).is_some());
        assert!(search_root_refusal(&trusted, Some(&t.mine), Some(&data), &t.mine).is_none());
        assert!(
            search_root_refusal(&trusted, Some(&t.mine), Some(&data), &data.join("x")).is_none()
        );
        assert!(
            search_root_refusal(&stamp(Trust::Owner), Some(&t.mine), Some(&data), &home).is_none()
        );
    }

    #[test]
    fn only_owner_runs_get_plans() {
        for trust in [Trust::Untrusted] {
            let reason = tool_refusal(&stamp(trust), "Plan", None, None).expect("refused");
            assert!(reason.contains(trust.as_str()), "{reason}");
        }
        assert!(tool_refusal(&stamp(Trust::Owner), "Plan", None, None).is_none());
        assert!(tool_refusal(&ActingFor::runtime(), "Plan", None, None).is_none());
        assert!(tool_refusal(&ActingFor::unattributed(), "Plan", None, None).is_some());
    }

    #[test]
    fn no_run_writes_a_tool_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("data/pekos/mine/local/ledger");
        std::fs::create_dir_all(&ledger).unwrap();
        let file = ledger.join("ledger-2026-10-14.jsonl");
        for trust in [Trust::Owner, Trust::Untrusted] {
            let decision = check_path(&stamp(trust), None, &file, true, None);
            assert!(
                matches!(decision, PathDecision::Deny(ref reason) if reason.contains("tool ledger")),
                "{trust:?}: {decision:?}"
            );
        }
        let sneaky = dir
            .path()
            .join("data/pekos/mine/local/cache/../ledger/x.jsonl");
        assert!(matches!(
            check_path(&stamp(Trust::Owner), None, &sneaky, true, None),
            PathDecision::Deny(_)
        ));
        assert_eq!(
            check_path(&stamp(Trust::Owner), None, &file, false, None),
            PathDecision::Allow,
            "reading stays open to owner runs"
        );
        assert!(!in_tool_ledger(Path::new("/w/ledger/notes.md")));
    }

    /// ADR-113 D4: an untrusted run's file tools reach its conversation's
    /// own folder and the listed paths; everything else is refused.
    #[test]
    fn untrusted_runs_reach_only_what_the_access_file_names() {
        let t = tree();
        let low = stamp(Trust::Untrusted);
        let shared = reach(
            "[visitors]\nread = [\"public\"]\nwrite = [\"drafts\"]\n\
             own = \"contacts/{conversation}/\"\n",
        );
        let at = |path: &str, write: bool| {
            check_path(
                &low,
                Some(&t.mine),
                &t.mine.join(path),
                write,
                Some(&shared),
            )
        };
        assert_eq!(at("public/faq.md", false), PathDecision::Allow);
        // Unlisted, so the owner may be asked: the grant is what to list.
        assert!(matches!(
            at("public/faq.md", true),
            PathDecision::Unlisted { grant: Grant::Write(path), .. } if path == "public/faq.md"
        ));
        assert_eq!(at("drafts/a.md", true), PathDecision::Allow);
        assert_eq!(at("contacts/dm_x/notes.md", true), PathDecision::Allow);
        assert!(matches!(
            at("contacts/dm_y/notes.md", false),
            PathDecision::Deny(_)
        ));
        assert!(matches!(
            at("notes.md", false),
            PathDecision::Unlisted { grant: Grant::Read(path), .. } if path == "notes.md"
        ));
        assert!(matches!(
            at("kb/MEMORY.md", false),
            PathDecision::Unlisted { .. }
        ));
        // A protected write is a proposal, listed or not.
        assert_eq!(
            at("kb/MEMORY.md", true),
            PathDecision::Propose {
                relative: "kb/MEMORY.md".into(),
                by_row: false,
            }
        );
        let escape = t.mine.join("public/../../../etc/passwd");
        assert!(matches!(
            check_path(&low, Some(&t.mine), &escape, false, Some(&shared)),
            PathDecision::Deny(_)
        ));
        // No file's reach, or no workspace: nothing.
        assert!(matches!(
            check_path(
                &low,
                Some(&t.mine),
                &t.mine.join("public/faq.md"),
                false,
                None
            ),
            PathDecision::Unlisted { .. }
        ));
        assert!(matches!(
            check_path(
                &low,
                None,
                &t.mine.join("public/faq.md"),
                false,
                Some(&shared)
            ),
            PathDecision::Deny(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cannot_carry_a_check_out_of_the_workspace() {
        let t = tree();
        std::os::unix::fs::symlink(&t.other, t.mine.join("link")).unwrap();
        let low = stamp(Trust::Untrusted);
        assert!(matches!(
            check_path(
                &low,
                Some(&t.mine),
                &t.mine.join("link/secret"),
                false,
                None
            ),
            PathDecision::Deny(_)
        ));
    }

    #[test]
    fn memory_files_are_protected_in_any_directory() {
        let ws = std::path::Path::new("/w");
        for file in ["kb/memory/a.md", "kb/memory/shop/hours.md"] {
            assert_eq!(
                protected_relative(ws, &ws.join(file)).as_deref(),
                Some(file)
            );
        }
        assert_eq!(protected_relative(ws, &ws.join("kb/memoryx/a.md")), None);
        assert_eq!(protected_relative(ws, &ws.join("kb/people/a.md")), None);
    }

    #[test]
    fn protected_writes_become_proposals_below_owner() {
        let t = tree();
        let memory = t.mine.join("kb/MEMORY.md");
        for trust in [Trust::Untrusted] {
            assert_eq!(
                check_path(&stamp(trust), Some(&t.mine), &memory, true, None),
                PathDecision::Propose {
                    relative: "kb/MEMORY.md".into(),
                    by_row: false,
                }
            );
        }
        assert_eq!(
            check_path(&stamp(Trust::Owner), Some(&t.mine), &memory, true, None),
            PathDecision::Allow
        );
        assert_eq!(
            check_path(
                &stamp(Trust::Untrusted),
                Some(&t.mine),
                &t.mine.join("hooks/x/hook.toml"),
                true,
                None
            ),
            PathDecision::Propose {
                relative: "hooks/x/hook.toml".into(),
                by_row: false,
            }
        );
        let inbox = check_path(
            &stamp(Trust::Owner),
            Some(&t.mine),
            &t.mine.join("kb/inbox/x.md"),
            true,
            None,
        );
        assert!(
            matches!(&inbox, PathDecision::Deny(why) if why.contains("send it to them (`ChannelSend`)")),
            "{inbox:?}"
        );
    }

    /// ADR-127 D10: the origin is the runtime's to write, once; every run
    /// may read it, none may write it, the owner's included.
    #[test]
    fn no_run_writes_the_seed_it_grew_from() {
        let t = tree();
        for file in ["seed/origin.seed.toml", "seed/origin.toml", "seed/other.md"] {
            let path = t.mine.join(file);
            for trust in [Trust::Owner, Trust::Untrusted] {
                assert!(
                    matches!(
                        check_path(&stamp(trust), Some(&t.mine), &path, true, None),
                        PathDecision::Deny(ref why) if why.contains("grew from")
                    ),
                    "{file} {trust:?}"
                );
            }
            assert_eq!(
                check_path(&stamp(Trust::Owner), Some(&t.mine), &path, false, None),
                PathDecision::Allow
            );
        }
    }

    #[test]
    fn no_run_writes_another_principals_workspace() {
        let t = tree();
        let target = t.other.join("kb/MEMORY.md");
        assert!(matches!(
            check_path(&stamp(Trust::Owner), Some(&t.mine), &target, true, None),
            PathDecision::Deny(_)
        ));
        assert_eq!(
            check_path(&stamp(Trust::Owner), Some(&t.mine), &target, false, None),
            PathDecision::Allow
        );
        assert!(matches!(
            check_path(
                &stamp(Trust::Untrusted),
                Some(&t.mine),
                &target,
                false,
                None
            ),
            PathDecision::Deny(_)
        ));
    }

    #[test]
    fn escaping_glob_patterns_are_detected() {
        assert!(glob_pattern_escapes("../**/*"));
        assert!(glob_pattern_escapes("/etc/*"));
        assert!(glob_pattern_escapes("~/.ssh/*"));
        assert!(!glob_pattern_escapes("kb/**/*.md"));
    }
}
