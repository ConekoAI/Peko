# Built-in Tools Catalog

Peko exposes **36 built-in tool names**, all in PascalCase. Task, Plan, Cron, Async, Contacts, and Channel each require an explicit `action`; no former per-action tool names are aliases. Session also rejects fields irrelevant to the selected action. This reference
describes the compiled Tool implementations; the emitted descriptions and
JSON Schemas in source are the executable contract. MCP and workspace tools
have their own names and schemas and are outside this inventory.

Every registered tool appears in the native wire catalog (ADR-066), except the
ones the ADR-078 trust floor refuses the run (`Plan`, `Bash`, `Secret`, `Changes`, `Browser`, `Computer`, `Machines`, `Hub` and `Page` below owner)
and, for an untrusted run, the ones the owner's `ACCESS.toml` does not list
(ADR-113). ToolCatalog
owns registration/lookup; ToolDispatcher validates arguments, writes each call
to its principal's tool ledger (ADR-079), and emits one attributed audit event. Every principal can use every registered tool. There is
no tool allowlist or capability filter. Principal bindings select workspace and
service dependencies; ownership, peer permissions, and channel membership
control access to resources.

The wire catalog states each field's schema once: in a multi-action tool's
`oneOf` variants, a field whose constraints match the top-level field is sent as
`{}` (`ToolMetadata::to_tool_definition`), so the model sees the same accepted
calls in far fewer tokens. The dispatcher validates against the full schema and
explains a failure for the action the caller chose — a missing field, a field the
action does not take (with the ones it does), an either/or group, or an unknown
action. The model reads one description per field, so a field several actions
take has one text, true for all of them ([schema.rs](../../peko-rs/tools-core/src/schema.rs)).

A built-in that declares fields refuses any other top-level field, whether or not
its schema sets `additionalProperties`. Before anything else reads a built-in's
arguments, and only when its schema refuses them, the dispatcher tries their one
other reading ([arg_repair.rs](../../peko-rs/core/src/tools/arg_repair.rs)): a
`null` for an optional field is left out (not in actions that change something,
such as `update`, `set` or `mark_step`, where it may mean "clear"); a string of
JSON is read as the array, object, number or boolean the field wants; one string
becomes a list of one where a list of strings is wanted. The result is used only
when the schema accepts it, and the ledger, the trust floor, the owner's approval
and the tool all see it. MCP servers' schemas and arguments are taken as they are.

`Read`, `Grep` and `Bash` results reach the model as the text itself, not as JSON
([model_text.rs](../../peko-rs/core/src/tools/model_text.rs)): Read's numbered
lines, then `[lines a-b of N; next_offset: X]` when more remain; Grep's lines, then
a line when nothing matched or the search was cut; for Bash, `exit code N` first
when it is not 0, stdout, stderr after a `[stderr]` line, and `[no output]` when
both are empty. Background receipts, media and base64 stay JSON, and workflows,
the ledger and `Async` `output` get every tool's JSON as before.

A call that finished while its run was being stopped keeps its result, after a
line saying the run was stopped; one that did not finish says it may have taken
effect. The ledger records both as `cancelled`. A receipt for work that goes on in the
background is neither: it reaches the model as it is. After two identical failures with
no other call succeeding in between, the same call is refused with its last error.

A call that cannot do what was asked (unknown id, missing channel,
unknown skill, refused run) is a tool error, never a success carrying an
`error` field.

## Naming

Built-in wire names are exact PascalCase names: `Session`, `ModelList`,
`RoleCatalog`, etc. Old spellings are not aliases. MCP and workspace tool names
remain exactly as registered. Rust module names, IPC operation tags, action
values, and parameter names retain their existing spelling.

## Registration and lifetimes

[installation.rs](../../peko-rs/core/src/tools/installation.rs) owns the factories,
installation phases, and the 36-name inventory. The complete inventory derives from its manifest.

| Lifetime | Tools | Installation |
|---|---|---|
| Runtime defaults | Read/Write/Edit/Glob/Grep/Bash, Cron, ChannelRead, Attach, Suggest, Ask, Annotate, Fetch, Secret, Browser, Computer, Machines, Hub, Page | Runtime startup; fill missing defaults without replacing configured instances |
| Daemon services | ModelCall, Workflow, caller-aware Session and Agent | After PrincipalManager and daemon services exist |
| Principal workspace | Skill, RoleCatalog | Once per principal; RoleCatalog scans current role files on invocation |
| Principal services | Task, Plan, ChannelSend, Contacts, ModelList, Async, MCP, ToolLog | When their session storage, plan, caller identity/channel, or inbox bindings become available |
| Run bindings | Agent, Session | Private catalog overlay for caller execution dependencies |

Each run inherits live runtime/principal registrations through its overlay.
Installing a run executor never replaces another run's binding. Workflow/IPC
callbacks resolve the active overlay by the attributed principal and caller
session; when no run is live, daemon Agent/Session adapters resolve principal
services per call. All calls use the same dispatcher implementation, hooks,
audit sink, and timeout router. Run admission remains principal-wide. ChannelSend
keeps principal identity/reply locks and resolves the current tunnel context per
call, including connections made after installation.

Async executors and task registries belong to the principal, so receipts remain
resolvable after a run ends. Async action spawn stamps the caller session on each task;
completion events go to that session's inbox. Bash `run_in_background` takes
the same path as `Async action=spawn tool=Bash`: the dispatcher hands every call
from a principal a background spawner backed by that principal's Async runtime,
so both register one task in the principal's executor. A background task's body
runs inline under its own optional timeout and cancellation — it is not subject
to the foreground wait — and streams live output to `Async output`.

A foreground call an agent makes waits at most 10 minutes, and less when someone writes: a
message from the conversation (a person or a peer peko) that arrives while the
call runs lets it go on for 2 more seconds, then detaches it, so the run
answers the message instead of making them wait on the tool. A detached call
returns a receipt (`_async_status: "queued"`, `task_id`, `detached_after_secs`,
`reason`: `timeout` | `message`, and a `note` on how to follow up), the work keeps running
with no time limit, and its completion is delivered to the calling session — it
starts a turn when the session is idle and reaches a running loop at its next
iteration. Background work has no time limit by default: Async spawn, background
Bash, cron tool jobs, Workflow, and Agent runs are bounded only by a limit the
caller sets explicitly.
Each principal has one task registry, shared by every executor doing its
work — Async spawn, background Bash, foreground calls detached on timeout,
subagent runs, and cron tool jobs — so the Async surface reads only the
caller's own registry, and the janitor purges finished tasks from each. A
foreground call is not a
background task: the dispatcher's routing entry for it appears in Async
list/status only once the call detaches on the foreground timeout.
A finished task whose result was sent to its session stays readable for a day,
so a result that arrived cut can be read whole; one a call waited for goes after
5 minutes. Tasks live in memory and do not survive an engine restart. A
background result over 2 KB reaches the session as its first and last 1 KB with
the task id to read the rest by.
Every background task has an owning principal: the principal of the call that
created it (Async spawn, background Bash, a call detached on timeout, subagent
runs, cron tool jobs). Async list/status/output/stop see only the caller's own
tasks. A task also keeps the compartment it was started in (ADR-078), as a
session does: an owner run reaches all of the principal's tasks, any other run
only those of its own conversation, and any other task reads as not there. A
task the owner approved for a conversation belongs to that conversation, where
its result goes. Work created without a principal is owned by the system
principal and is visible to no principal; the `ExecuteTool` IPC path refuses
calls whose session key resolves to no loaded principal (ADR-061 D2).
See ADR-069 for the lifetimes.

## Parameter conventions

Required below means required for the documented action. Conditional requirements
are stated under each tool and encoded in its schema. Defaults may be applied
by runtime code rather than JSON Schema; schema defaults alone do not inject values.

## Files and shell

### Read

Read text with inline line numbers, or images, audio, and video as media the model views directly.

[Implementation](../../peko-rs/core/src/tools/builtin/fs/read.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `file_path` | string | yes | — |
| `offset` | integer | no | ≥ 1 |
| `limit` | integer | no | ≥ 1 |
| `encoding` | utf8 \| base64 | no | — |

A folder is refused with a hint to list it with `Glob`. Offset is 1-based. Limit defaults to 2000 lines, and returned text is capped at 256 KiB (cut at a line boundary; a single longer line is cut and marked). Whenever lines remain after the returned ones, the result has `truncated: true` and `next_offset`; an offset past the end returns no text and a `note` with the file's length. A file that is not all UTF-8 is read as text, with a `note` that the bytes that are not are shown as U+FFFD (Edit refuses such a file); UTF-16 with a byte-order mark is read as text too, with a `note` that Edit and Grep do not take it; one that contains a NUL byte is binary and is refused with its type and size. `encoding: "base64"` returns the bytes of any file up to 256 KiB. There is no PDF pages selector.

Media (ADR-088 D6): an image (PNG, JPEG, GIF, WebP), audio (WAV, MP3, FLAC, M4A, OGG), or video (MP4, MOV, AVI, WMV, WebM) file returns `content` (a line describing it), `mime`, `size_bytes`, and `media: {kind, mime, path}`. The engine attaches the file to the tool result as an image / audio / video block when the run's model spec takes that kind and the file is within the block limit (5 MB images, 20 MB audio/video); otherwise the model reads a note that it cannot take it. Only `Read` may point the engine at a file this way. `encoding: "base64"` returns a media file's bytes as base64 text instead.

### Write

Create, overwrite, or append files; creates parent directories.

[Implementation](../../peko-rs/core/src/tools/builtin/fs/write.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `file_path` | string | yes | — |
| `content` | string | yes | — |
| `mode` | overwrite \| create_new \| append | no | default "overwrite" |
| `encoding` | utf8 \| base64 | no | default "utf8" |

Mode defaults to overwrite; use create_new to refuse an existing file. Parent directories are created automatically.

### Edit

Replace exact text; requires a unique match unless replace_all is true.

[Implementation](../../peko-rs/core/src/tools/builtin/fs/edit.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `file_path` | string | yes | — |
| `old_string` | string | yes | — |
| `new_string` | string | yes | — |
| `replace_all` | boolean | no | default false |

old_string must match exactly and occur once unless replace_all is true. Returns `{path, replacements}`, the number of replacements. Read shows no `\r`, so in a file whose lines all end in `\r\n`, line breaks in `old_string` and `new_string` stand for `\r\n` (unless `old_string` has a `\r` itself); in a file with both kinds of line ending that is tried only when `old_string` is not there as given. The checks on an edit (a conversation folder's size, a scheduled run's additions to memory) judge the text it will leave, worked out by the same code. When old_string is not there but one place differs from it only in spaces or line breaks, the error names the lines and shows them as the file has them; nothing is changed.

### Glob

Find files and optionally directories by glob pattern.

[Implementation](../../peko-rs/core/src/tools/builtin/fs/glob.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `pattern` | string | yes | — |
| `path` | string | no | — |
| `include_hidden` | boolean | no | default false |
| `include_ignored` | boolean | no | default false |
| `include_dirs` | boolean | no | default false |
| `limit` | integer | no | default 1000, ≥ 1, ≤ 10000 |

path defaults to the calling peko's workspace, and a relative one (`.` and `./kb` included) resolves in it, as Grep's `path` and Bash's `cwd` do. `*` and `?` match within one path segment, in any segment (`skills/*/SKILL.md`), `**` any number of folders, `{a,b}` either alternative. The leading segments of a pattern that name something there exactly, such as a folder called `[id]`, stand for that name. Elsewhere in a pattern (after a wildcard, inside braces) `[…]` matches the characters it lists and also its own text, so `**/[id]/page.tsx` finds `app/[id]/page.tsx` and `app/i/page.tsx`; one that is no valid class (`[user-id]`) is only the name. The folders a pattern names before its first wildcard are where the search starts; when that folder is missing the result is empty with a `note`, while a missing `path` is an error. Each entry has `path`, `size_bytes`, `modified_at`, and with include_dirs a `type` (`file` or `dir`). Entries are in path order; `path` is relative to the calling workspace when inside it, else absolute, so Read takes it as it is. Like ripgrep, hidden names and files excluded by `.gitignore` / `.ignore` (and git's exclude/global lists) are skipped — in or out of a git repository — unless include_hidden / include_ignored.

A visitor's search (ADR-113) from a folder above what it may reach, such as the workspace itself, is not refused: the dispatcher limits the walk to the reachable paths under it (the conversation's own folder and the paths its `read:` / `write:` rows in `ACCESS.toml` share) and the folders leading to them. Nothing else is listed or opened, other conversations' folders included, nor what a row keeps out of a shared folder. A search from a folder with nothing reachable in it is refused, and one from a folder whose own row says `ask` goes to the owner. An owner run's search skips what its column keeps back in the same way. The folder a pattern names before its first wildcard is checked as the place the search starts, links followed. The limit travels as `__search_scope`, which only the dispatcher sets; a model's own value is dropped. Grep searches the same way.

### Grep

Regex search with context, filename-only, or count output.

[Implementation](../../peko-rs/core/src/tools/builtin/fs/grep.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `pattern` | string | yes | — |
| `path` | string | no | — |
| `include` | string | no | — |
| `limit` | integer | no | default 100, ≥ 1, ≤ 1000 |
| `include_content` | boolean | no | default true |
| `context_before` | integer | no | default 0, ≥ 0, ≤ 10 |
| `context_after` | integer | no | default 0, ≥ 0, ≤ 10 |
| `context` | integer | no | ≥ 0, ≤ 10 |
| `case_insensitive` | boolean | no | default false |
| `include_hidden` | boolean | no | default false |
| `include_ignored` | boolean | no | default false |
| `output_mode` | content \| files_with_matches \| count | no | default "content" |

context overrides context_before/context_after. Content/context controls apply only to content mode. `limit` caps lines in content mode and files in the other two, where counts are complete; `truncated` is true only when something was left out, and a `note` then says what cut the search and what to do: `limit`, or the 256 KiB of output. `include` matches file names, or the path below `path` when it has a `/` (a leading `./` is dropped, and brackets are read as in Glob); it takes `{a,b}` and `**`, is ignored when `path` is a file, and an invalid glob is an error. Output is a plain-text string with accompanying JSON metadata, in ripgrep's form: matches as `path:line:text`, context as `path-line-text`, each line once, `--` between groups. A line over 1,000 bytes is cut around its match and marked `…`, and output stops at 256 KiB. Paths inside the calling workspace are relative to it. Files that are not UTF-8 text are skipped, and are an error when `path` names one. Files are walked in path order; hidden names and files excluded by `.gitignore` / `.ignore` are skipped unless include_hidden / include_ignored.

### Bash

Execute shell commands, synchronously or in the background.

**Owner runs only (ADR-078 D6, amended 2026-11-02).** The shell runs as the OS
user, so no path rule can hold it: a run acting for anyone else would read every
conversation the runtime keeps. The floor refuses it to everyone else and
leaves it out of their wire catalog.

[Implementation](../../peko-rs/core/src/tools/builtin/bash.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `command` | string | yes | — |
| `description` | string | no | — |
| `cwd` | string | no | — |
| `run_in_background` | boolean | no | default false |
| `timeout` | integer | no | ≥ 1 |
| `max_output_bytes` | integer | no | ≥ 1 |
| `secrets` | string[] | no | names of the peko's secrets |

`secrets` (ADR-116 D5) sets each named peko secret as that environment variable for this command only; a name with no secret fails the call and points to `Secret`. Every value of 8 or more characters is replaced by `[secret NAME]` in `stdout`, `stderr` and a background task's live output. A background spawn reads them in its task body.

The call ends when its shell exits. A process left running with `&` lives on; its output is taken up to half a second after the shell's exit and thrown away after that, so it can go on printing for as long as the engine runs. A `cwd` that is not a folder is an error. timeout is milliseconds; when it passes, the command and everything it started are killed and the error carries the output so far. Each stream keeps its last max_output_bytes (default 100000, and always that in background mode); a dropped start is marked `(truncated)...`. Background execution returns an async receipt; it runs through the caller principal's Async runtime exactly like `Async action=spawn tool=Bash`, and `timeout` bounds the task. `timeout` holds the same way in a command that `Async` spawned or a `Cron` tool job runs.

## Agents, roles, and skills

### Agent

Run work in a new, resumed, compacted, or branched session.

[Implementation](../../peko-rs/core/src/tools/builtin/messaging/agent.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | new \| resume \| compact \| branch | no | default "new" |
| `prompt` | string | yes | nonempty |
| `role` | string | no | new and resume only; default "worker" |
| `path` | string | yes | nonempty |
| `model` | string | no | — |
| `source` | string | no | — |
| `overwrite` | boolean | no | — |
| `page_limit` | integer | no | ≥ 0, ≤ 10000 |
| `title` | string | no | new only; 1–80 characters |
| `as_owner` | boolean | no | new only (ADR-100); from the owner's turn in a shared conversation, or from a turn another peko started in a group (ADR-120 D5) |
| `item` | string | no | with `as_owner`, in a group: the board item the task serves (ADR-100 D6) |
| `wait` | boolean | no | default false: the run starts in the background and the call returns a receipt; true waits for the run and returns its result |

A call starts its run in the background and returns `{status: "running", task_id, tool_name, path, note}` at once: the tool re-enters itself as a task of the caller's principal (the path Bash `run_in_background` takes), and the run's result reaches the calling session as that task's completion, starting a turn when the session is idle. The result is `{status, path, run_id, role, output}`, without `role` for compact and branch; a run that fails is an error. `wait: true` keeps the call waiting and returns the result itself. Stopping the task with Async `stop` ends the run. A call that is already a task's body (an `Async` spawn, a cron tool job, an approved call) runs inline, as does a call with no task runtime. A role that does not exist is refused by the call, naming the roles there are; other refusals (a session with an active run, the run limit) are the background run's result.

A run that called `Ask` (ADR-114 D4) returns `needs_input: true` and its `questions` beside its `output`, on the foreground result and on the background completion; continue it with `new` on the same `path` and the answers as `prompt`. All four actions require nonempty prompt and path. A run in a session that exists (new, resume, compact, branch) has that session's messages since its last compaction in its context, also when its last run was stopped. role names the template a new or resumed run follows (a RoleCatalog id); omitted, it is `worker`, the seeded role for a delegated task. compact and branch run with the caller's role and refuse the field. new is create-or-resume; new/branch accept a single relative slug, a session directly under the caller's, or an absolute session address; one that does not exist is created only as a relative slug (or the caller's own path plus one segment) or one segment at the top, while resume/compact use absolute addresses such as sess:/worker. The nightly memory pass may not compact: the session would keep its prompt as the words of whoever it is with. source and overwrite are branch-only; source defaults to the calling session and overwrite defaults false. page_limit is new/branch-only, 0–10000 (0 clears the cap), omission preserves an existing cap (new sessions are unlimited); exceeding it permanently deletes the oldest closed pages. model is new/resume/branch-only and refused for compact, which runs on the caller's model; a peko's `cost_per_call_max` is checked against the picked model. title is new-only and names the session the call creates, in a few words, for Session `list` and `find`; it is stored as one line of at most 80 characters, and a session that already exists keeps the title it has. A session created without one is named after the first line of its prompt (at most 60 characters); a branch with no title of its own is named the same way. All live runs share the principal’s concurrency pool (default 20); delegation depth is unrestricted.

`as_owner: true` (ADR-100) hands the task to the owner. Only a run the owner's own post started in a conversation others share may use it (its stamp carries `owner_request`), and only with action new, a bare-slug `path`, and a `prompt` of at most 4,000 characters: the whole brief, since the run sees nothing else. The dispatcher refuses it to every other run. It never goes to the policy reviewer: it waits as an `owner_task` approval, which the owner approves once (never *always*). On approval the brief runs as the owner (owner trust, internal compartment, origin `approval`) at `sess:/<slug>` at the top of the owner's tree, outside the conversation's reach, and its report wakes the session that asked. In a group it first checks the board item it serves (`item`, else the one item the peko is working on): when someone else has done or is doing that work, or a twin waiting on its own approval was added first, it does not run, and the owner's reply, the peko's inbox and the item's note say why; otherwise the item turns `doing` (ADR-100 D6).

### RoleCatalog

Discover role templates available in the principal.

[Implementation](../../peko-rs/core/src/tools/builtin/role_catalog.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| — | — | — | No parameters |

Returns {total, roles}. Each role exposes id, name, and description; use its id as Agent.role.

### Skill

Load a SKILL.md body, resolve dynamic shell context, and substitute arguments.

[Implementation](../../peko-rs/core/src/tools/builtin/skill/tool.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `name` | string | yes | — |
| `args` | string[] | no | — |
| `page` | string | no | one of the skill's pages (ADR-127 D2) |

args is string[]. The body supports $ARGUMENTS, positional $0/$1/etc., named frontmatter arguments, and dynamic shell context; when args are passed and no placeholder takes a value, the body ends with `ARGUMENTS: <args>`. Presence in the principal workspace determines availability, under exactly the folder's name; there is no principal capability allowlist.

The body's command lines (`` !`…` `` and fenced `` ```! ``) are a shell on the owner's computer. They run for the owner's runs (except the nightly memory pass), and for anyone else only where the owner opened that skill by name (`Skill:<name>` in `ACCESS.toml`) or approved that one call; `Skill` in a list is not enough. Otherwise each is replaced by `[command not run: …]`, without showing the command, and the rest of the body is returned.

Skills that ship with the runtime (`peko-rs/core/src/resources/skills/`) sit beneath the workspace's: a workspace skill of the same name wins. A bundled skill returns `dir: null`, since it has no files beside it. The catalog lists one as `(ships with the runtime)`, and an owner-only one (`coding-agents`, `computer-use`, `cross-check`, `triage`) only for runs acting for the owner; `Skill` itself does not check `owner_only`. `peko`, the peko's own manual (ADR-127), is listed for every run.

Pages (ADR-127 D2, D3; [format](SKILLS.md#pages--long-skills-read-in-parts-adr-127)): a skill with pages ends its body with a `## Pages` list and returns `pages`, both holding only the pages for the run's standing (`audience: owner` pages for owner runs only). `page` returns `{name, page, audience, body}`, the page's plain text (no dynamic context or arguments, at most 8 KB). A run that is not the owner's asking for an `owner` page gets a three-line answer pointing at the `standing` page instead. A workspace page `skills/<name>/pages/<page>.md` adds to or replaces a bundled skill's page; a workspace skill with its own `SKILL.md` has only its own pages. An unknown page is an error listing the run's pages.

## Session storage

### Session

Inspect and manage persisted sessions and compaction pages.

[Implementation](../../peko-rs/core/src/tools/builtin/session/tool.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | status \| list \| history \| find \| copy \| move \| remove \| list_pages \| read_page \| search_pages | yes | — |
| `path` | string | no | — |
| `target` | string | no | — |
| `query` | string | no | — |
| `page` | integer | no | ≥ 1 |
| `offset` | integer | no | default 0, ≥ 0 |
| `title` | string | no | — |
| `page_limit` | integer | no | ≥ 0, ≤ 10000 |
| `recursive` | boolean | no | default false |
| `peer` | string | no | — |
| `agent_name` | string | no | — |
| `limit` | integer | no | ≥ 0; per-action defaults |
| `active_minutes` | integer | no | ≥ 0 |
| `include_tools` | boolean | no | default true; false gives only what was said, without tool calls, their results or the runtime's notes |
| `timezone` | string | no | — |

action is required. Both Agent and Session reject unknown fields and fields outside the chosen action on dispatcher and direct calls; a null is refused too, except where the dispatcher leaves it out (see the top of this page). Refusals name sessions by path, never by id. See the action table below for conditional requirements and actual defaults. Absolute addresses use sess:/a/b; sess:/ identifies the trunk for reads. Omitted read paths select the calling session. Mutation ownership/run guards remain in the session runtime.

| Action | Purpose | Required fields besides action | Optional fields / runtime defaults |
|---|---|---|---|
| status | Metadata and usage; `this_run` says whom the calling run acts for (`acting_for`, `name`, `trust`, `conversation`) and what it reaches (`everything` for the owner; for a visitor, its files, own folder, tools, MCP servers, the tools, servers and parts denied to it (`denied`), and whether requests go to the owner) | — | path, timezone |
| list | List/filter sessions | — | path, peer, agent_name, active_minutes, limit=50 |
| history | The newest messages, oldest first; `omitted_older` counts the ones before them and `offset` skips that many of the newest | — | path, limit=100, offset=0, include_tools=true |
| find | Search session names, then transcripts | query | path, peer, limit=50 |
| copy | Copy to a new address | path, target | title |
| move | Reparent/rename/update retention | path and at least one of target/title/page_limit | page_limit=0 means unlimited; maximum 10000 |
| remove | Delete a session | path | recursive=false |
| list_pages | Compaction page catalog | — | path |
| read_page | Render one page from line `offset`; a page or line that does not exist is an error naming what there is | page | path, offset=0, limit=200 |
| search_pages | Search all pages; a hit's `page_number` and `line` are read_page's `page` and `offset` | query | path, limit=20 |

find is a case-insensitive substring search. Sessions whose title or own slug contains the query come first, most recently active first, as hits with `matched: "name"`, `role: "session"`, and the title (or slug) as `snippet`; messages that contain it follow with `matched: "text"`. Every hit carries the session's `path` and, when it has one, its `title`; `limit` counts both kinds together. An ancestor's slug does not name the sessions under it.

list, find and search_pages answer `more: true` when `limit` cut the results. A run for anyone but the owner reads and searches a session without the runtime's own notes to the model (`<runtime-context>` blocks and `[runtime]` lines): an earlier turn may have been given what this one may not read. history and the page actions name the session read by its `path`.

A move with target plus title/page_limit applies subsequent updates at the destination and returns that effective path. Invalid arguments reject before any storage mutation.

Session manages storage; Agent runs work. A move/remove refuses the trunk,
the current session, and actively running targets. Destructive operations remain
subject to runtime ownership guards. Page retention prunes old pages permanently.

## Channels

### Contacts

`list` returns the caller's own actor, current participants of its channels, and
principals explicitly learned by that caller. Contacts are per-principal; neither
the runtime actor registry nor all hosted principals are enumerated. Each actor
includes its local ID, optional Hub ID, kind, name, registration state, canonical local address, and
mention token; a person signed in to PekoHub also has a `handle` (ADR-124), unique
where names repeat. `resolve` accepts a scoped local or Hub reference (`peko:` and
`principal:` name the same actor), a name (`ada` / `@ada`) or a person's handle
(`@maya`) of an actor the run sees — one match is the answer, several are an error listing the candidates, an
owner run also finds the principals hosted here — or a peko by its owner's PekoHub
handle (`@frank/ada`): a peko the run sees whose directory `ownerHandle` matches,
else (owner runs) PekoHub by handle, which answers for public pekos, the caller's
owner's own, and pekos of people in a registered group with the caller's owner
(ADR-098 D1, PekoHub ADR-011). Registered remote
principals are learned through the Hub directory, anonymously for local-only callers
or authenticated as registered callers. An unfamiliar locally hosted principal can
be learned by its exact local ID. Learned contacts live in the principal's own
contact book (`local/contacts.json`, ADR-081 D5): they persist across restarts and
travel in `.peko` snapshots. A learned contact this runtime cannot route to the same
immutable actor (a local actor of another runtime, or a Hub contact not yet
re-resolved here) is listed with `reachable: false` and cannot be addressed until
resolved again. Another caller must perform its own lookup, even if the runtime
already knows the actor.
User and visitor resolution is limited to current participants of the caller's channels.
Malformed directory identities are rejected before storage writes. Unknown arguments,
missing references, and references supplied to `list` are rejected.

Reach follows the run's acting-for stamp (ADR-078 D4). An owner run sees every
channel and every learned contact. Any other run sees its own actor and the
participants of its own conversation only; `resolve` searches the same scope, and
learning a new contact (local or Hub) is refused. An unstamped call sees no
conversation. Each listed channel carries its `kind` (`dm` / `group`), a group's
`name`, the addresses of its `participants`, and the caller's `wake` policy (ADR-082).

### ChannelSend

Send with `to`. `channel` and `channel_id` are read as `to` before the call is
checked, approved and recorded; a call that names the target twice is refused. A
blank `to` is the same as none.

- No `to`: the message is posted at once in the conversation the calling turn is in,
  while the turn keeps working. Only that conversation's own turn may leave `to` out;
  a run it delegated to reports back instead. The turn's final text is still posted
  when it ends, unless it is `NO_REPLY` or repeats one of these posts word for word.
  In a group turn another peko's post started it is not posted. The result's `note`
  says which holds, and tells a delegated run that its final text goes to the run
  that started it.

- `principal:local:<id>` / `principal:hub:<UUID>` posts on the pair DM with that
  peko (names are resolved with `Contacts`). Local messaging needs no Hub setup. The
  peko's own address is refused.
- `user:local:<id>` / `user:hub:<UUID>` or `visitor:local:<id>` / `visitor:hub:<UUID>` names the peko's DM with that person: the send is a plain post there, as the peko (`dm_channel` in the result), the same as posting to its `dm_<hash>`. It starts no turn; that person's session keeps the post as the peko's own earlier message, so the next turn there knows what was said. A person the peko has no DM with gets nothing, and the call fails saying so (for the owner: that their conversation opens with the welcome message, or when they first write). A run that serves someone else (a visitor's turn writing to the owner) has `📨 [via <actor> "<name>" (<trust>)]` put in front by the runtime (ADR-078), whether it names the person or the conversation's `dm_<hash>`. The session keeps the mark too, and a `[via` in the text itself is defused, so the owner's next turn reads whom the words came from. The owner's own request in a group they share with others (ADR-100) is marked only when it names the person, and the session keeps it unmarked.
- `dm_<hash>`, `chan_<id>`, or `group:<slug>` posts directly to a conversation;
  `parent` threads a reply using an event's line `id` or its stable `msg_id`
  (resolved to the line). Actor targets do not accept
  `parent`; use the returned conversation ID. The `label` input is retired and ignored.
- `brief` (text) is required on every send to a conversation other than the
  one the calling turn is in, whoever sends and whoever is there (a person,
  another peko, a group, the owner). It says what the turns of
  that conversation need to know that the message does not: why the peko is
  writing, what may be settled or offered, what is already approved, what was
  promised, what must not be said. `none` is accepted and records nothing. A
  post in the turn's own conversation takes none.
  - It is appended to that conversation's `BRIEF.md` (`contacts/<channel id>/`
    by default) under a heading the runtime writes, marked `your owner's word`
    only when the sending turn acts for the owner in their own conversation,
    and never by the nightly memory pass.
    Nothing is overwritten; the newest entries (4096 bytes) are shown to every
    turn of that conversation. It is not sent to anyone.
  - How the owner wants to be told the result goes in the brief itself, in
    their words. The turns there agree what an owner's brief approves and,
    when it asks to be told, send the owner one note with the result. The
    separate `report` parameter is retired; a call that still sends it has it
    ignored.
  - Without `brief` such a send is refused before anything is sent.
  - The result carries `brief_file`, the workspace-relative path.
- `options` (2–4 strings, one line and at most 60 characters each, no
  duplicates) adds suggested replies to the post (ADR-093): readers can send one
  with a tap, as their own message. Broken options refuse the whole send.
- `react` (one emoji) with `parent` (the message, by line `id` or `msg_id`) and
  no `text` reacts instead of posting (ADR-126 D5); `remove: true` takes the
  caller's reaction off. Conversation IDs only. The store checks the emoji (one
  grapheme, at most 64 bytes), refuses a reaction to a reaction and a 21st
  different emoji on one message, and writes the post's readable text itself. In
  a non-owner run's own conversation it is reviewed as a reply is (only with
  `review_replies`, and never when taken off); a non-owner run's reaction
  anywhere else goes to the policy reviewer, as its posts do. A
  reaction is not a message: it wakes no one, nudges no keepalive, spends no
  wake, and is never unread. A conversation turn that reacted still posts its
  final text when it has any; with none (empty or `NO_REPLY`), nothing. Returns `{success, id, channel,
  reaction, removed}`.

Principal sends return canonical `to`, real `channel` (also `dm_channel` for old
clients), `id`, and `delivery` (`delivered` or durably `queued`). Same-runtime pair
DMs store each message once and bind independently to both principals' sessions.
Outside groups, principal posts never start runs (ADR-072): read/watch the returned
channel for an answer. In a group (ADR-120, ADR-128), a post wakes a peko only when
it addresses it: it mentions it, adds a board item `for` it, or replies to one of
its posts. Wakes and steers that other pekos' posts cause are counted per peko per
group (60 an hour and 300 a day unless the owner changed it, `peko channel wakes`);
past that the posts are held, the owner is asked, and the peko is woken once with
all of them when the limit has room. A person's post is never counted or held. A
post that reaches a turn already running is steered into it at the same standing,
else noted to it and given its own turn after. A turn a person's post started posts
its final text; one another peko's post started posts only what it sends with
`ChannelSend`, and is told so. A person's post that addresses no one wakes the only
peko in a group, and a peko whose wake is `human`. Human group posts otherwise wake
only the mentioned principal: `@principal:local:<id> / principal:hub:<UUID>`
is canonical; `@name` works only with a complete, unambiguous principal roster. A
person's reply is weighed like their root post, and a reply to a peko's post counts
as mentioning it (ADR-126 D7).

### ChannelRead

Accepts real conversation IDs including `dm_<hash>`. Each result includes current
`participants` (`address`, `name`, and `display_name` / `handle` when they have one), the channel's
`kind`, and the caller's `wake` policy (ADR-082). An event does not repeat the channel, and
leaves out the fields only the runtime uses (`from`, `proof`). New and legacy histories remain readable; raw legacy local
authors are normalized when their principal identity is known. Watches and unread
summaries use the same human/group mention rules as turn admission.


Read or search channel events with backward/forward pagination, or wait for the next post.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/channel_read.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `channel` | string | yes | — |
| `limit` | integer | no | ≥ 1 |
| `query` | string | no | — |
| `author` | string | no | — |
| `before` | string | no | — |
| `since` | string | no | — |
| `watch` | boolean | no | false |
| `reply_to` | string | no | — |

Accepts dm_<hash>, chan_<id> or group:<slug>; caller membership is required, except as below. limit defaults to 50, capped at 1000 for reads and 200 for searches. Nonempty query or author activates search mode. `since`, `before` and `reply_to` take a post's line `id` or its `msg_id`; one that names no message there is refused. Reactions are not events here and do not count toward limit; each post carries the ones on it. since overrides before for reads, and is where a search stops. Returns events oldest-to-newest with has_more and next_cursor, and `hidden` when posts by stopped visitors were left out.

Reaction posts (ADR-126) are not returned as events; each post carries
`reactions`, every emoji on it with who put it there (`[{emoji, by}]`), omitted
when there are none. A reply's `reply_to` names the `msg_id` it answers.

`watch: true` waits until someone else posts after `since` (default: the newest event at call time) and returns those posts in the same shape; `author`, `query`, and `reply_to` (the message the post must be a reply to) narrow which posts count. The caller's own posts never end a watch, nor do reactions, nor posts that start turns by themselves (a user's post on a DM channel, reply or not; in a group, a user's post the caller's wake policy wakes on — an `@<name>` mention by default, every one under `human`, none under `off` — and, unless the policy is `off`, another peko's mention of the caller, or anyone's reply to one of its posts, ADR-120, ADR-126 D7) — they already reach a session as a turn. There is no time limit: past the 10-minute foreground cap the call moves to the background and its result arrives as a completion. Reads and watches advance the calling session's read mark, which the session context's unread summary uses, and clear the returned posts from the session's waiting list (other principals' posts the summary keeps listing until answered — ADR-072 D4a).

An owner run also reads a conversation its owner (this computer's person) is a member of and the peko is not (ADR-155 D2): a DM between two people, or a group without the peko. Such a read is not a `watch`, and keeps no read mark or waiting list. For an owner run, each post carries `annotations`, the notes kept on it for the owner (see `Annotate`), omitted when there are none; other runs never get them.

### Channel

A principal manages its groups (ADR-082, ADR-092) and the role it runs in each conversation (ADR-087). Requires `action`.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/channel_tool.rs)

| Action | Parameters | Effect |
|---|---|---|
| `create` | `name`; optional `slug`, `members` | Creates a group (`group:<slug>`, else `chan_*`) with the caller as creator and first member, provisions its group session and binding (`wake: mention`), adds the owner when the run acts for them (a group made for the owner has them in it), and invites each member as `invite` does. Every member is resolved first: when one cannot be, nothing is created. Returns `channel`, the `invited` addresses, and `not_invited` (`{member, reason}`) for any that could not be added. |
| `invite` | `channel`; `actor` or `members` | The peko that owns a group adds its owner or known contacts, by address, name or `owner`. A name is looked up only once the floor and the owner's rules let the call through, so a refused call saves no contact and asks PekoHub nothing; the ledger's `start` keeps the names as written, and an approval request shows the addresses. A name that several share is refused with the candidates. A shared group records the addition on its signed roster. |
| `leave` | `channel` | Removes the caller from a group and deletes its binding; the session stays as history. |
| `wake` | `channel`, `policy` | Sets the caller's policy on a group: `mention` (a post that addresses the caller starts a turn, whoever wrote it: a mention, a reply to one of its posts, or a board item for it; the default), `human` (so does a person's post that addresses no one; the owner's decision), or `off` (ADR-120, ADR-128). |
| `role` | `channel`; optional `role` | Sets the role (a `RoleCatalog` id) the caller's turns run in a DM or group; omitting `role` returns it to the default role (`routing.peer_agent`, else `group` in a group, else `conversation`). Refuses a role the principal does not have. |
| `remove` | `channel`, `actor` | The group's owner takes a member out of the group (ADR-133 D11); a name is looked up among its members only. The owner is never removed, and the caller leaves rather than removing itself. It is a `remove` link on the group's roster chain, signed on any computer of the caller's; every member's computer and the removed member's own are handed it, and the removed member's copy keeps what it had and gets nothing new (ADR-150 D2). It does not stop them (see `Access` `stop`). Returns `removed` (the address). |
| `board` | `channel`, `op`; per op `title` / `for` (add), `item` (claim, update, release, drop), `state` / `note` (update), `check_at` (add, claim, update) | Changes the group's board (ADR-101) by posting the change in the group; the runtime writes the post's readable line. `add` makes an item (`for` asks a member, by address or name, and wakes it like a mention; `state` `doing` or a `check_at` takes it for the caller at once); `claim` takes one for the caller (refused while someone else holds it); `update` moves one the caller holds or added (the group's owner may too) to `doing` / `blocked` / `done` with a `note`; `release` lets go; `drop` removes one the caller added. `check_at` (10 minutes to 30 days ahead) brings an item the caller holds back to it once; `blocked` without one gets 24 hours. Returns the item with its short `id` and a `note`; an `add` or `claim` also returns `similar`, the open items whose titles look like the same work (they share at least half the longer title's words). Groups only; open to any run that may post there. |
| `register` | `channel` | The group's owner registers it as invite-only on PekoHub to issue signed links. The ID alone grants no access. |
| `link` | `channel`; optional `days`, `revoke` | The group's owner makes an invite link to a registered group, good for `days` (1–30, default 7): `link` and `expires`. With `revoke: true`, stops every link instead and returns how many were live. On any computer of the owner's (ADR-150 D6). |
| `join` | `link` | The caller itself (not its owner) joins a group by its invite link, or the link's token: the caller's runtime keeps a request and asks through PekoHub, and the group's roster chain, handed over by the computer of the owner that lets it in, completes it — taken even by a private peko without a `Chat` grant (ADR-150 D6, §4.4). Returns `channel`, `name`, and `status` (`joined` or `requested`). The peko must be registered on PekoHub (ADR-098 D2). |
| `info` | `channel` | The channel's `kind`, `name`, `creator`, `participants`, and `you` (`member`, `wake`, `role`, and — for owner runs — `session`). For a group also `owner`, `board` (items not done, and those done in the last day), once registered `hub_id`, and `you.owner`. |
| `conversations` | — | Owner runs of a peko of this computer's person only (ADR-155): that person's conversations on this computer (their DMs and groups), each `{channel, kind, name?, with: [{address, name}], you_are_member, sitting_in?: {peko, local_id, on}}`. This is how a peko finds a conversation its owner is in and it is not. |
| `sit` | `channel`; optional `on` (`others` \| `all` \| `off`), `brief` (at most 4,000 characters) | Owner runs only (ADR-155 D4): the caller sits in on a conversation its owner (this computer's person) is a member of and the caller is not. `off` ends it; `on` left out is `others`, or what it was. `brief` is the owner's words for those turns; left out, the words kept stay. Another peko of the owner's replaces the one sitting in. Returns `{channel, sitting_in, peko, on, brief}`. |

DMs are opened by `ChannelSend` and keep their members and wake policy, and have
no board: only `info` and `role` accept one. Authority follows the run's stamp (ADR-082 D6,
ADR-087 D6): an owner run may use every action on its channels; any other run
reaches only its own conversation's channel. The floor refuses `create`,
`invite`, `remove`, `register`, `link`, `join`, and `role` to untrusted runs.
With `ask_owner` in `ACCESS.toml` (or an `ask` cell), an untrusted run's call
goes to the owner instead (`peko approve` or the desktop's Approve), except
`remove`, which a visitor's run never asks for.
Calls run alone (not parallel).

**Sitting in** (ADR-155 D4; [sit_in.rs](../../peko-rs/core/src/principal/sit_in.rs), [watcher](../../peko-rs/core/src/daemon/sit_in.rs), state [`sit_in.json`](../../peko-rs/channel/src/sit_in.rs)). The peko is not a member: the state is a file beside the conversation's log on this computer, not on the roster, the roster chain, `members.json` or `meta.json`, and no tunnel frame carries it. A watcher per conversation reads the log from the state's `cursor` and, when messages that start a turn arrived (a message, never a reaction; not the sitting peko's own; under `others` not the owner's), drives one turn with all of them, so what arrives during a turn is given to the next together. The turn runs through `PeerChildTurns::drive_turn_streaming` in the peko's session for that conversation (`/sit-in-<channel>`, in the conversation's compartment), stamped as acting for the newest message's author: untrusted, `origin_actor: "visitor"`, whoever wrote. It runs no role (a fixed frame says so) and starts with a `<sitting-in>` block: the conversation, that the peko is not a member, what reaches whom, the three things below, the owner's `brief`, then the messages with their ids. The dispatcher gives such a turn three things on that conversation whatever `ACCESS.toml` says for the author: `ChannelRead` it, `Annotate` it, `ChannelSend` `to: "owner"`; a `ChannelSend` into the conversation (`to` left out or the conversation), `Attach`, `Suggest` and `Ask` are refused ("you sit in on this conversation and are not a member of it"); everything else follows the access rules for the author, so `Bash` and the other owner-only tools are refused by the floor. The turn's final text is posted nowhere, the "you wrote them nothing" check is not asked, no reply review runs, and no "is answering" entry is kept for it (ADR-140), so no `tunnel_channel_activity` frame is sent. Usage is recorded like any turn.

### Attach

Send files to the person the run is talking to (ADR-088 D7) — the counterpart of a user's attachments.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/attach.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `paths` | string[] | yes | 1–8 items |
| `text` | string | no | — |

Each path (absolute, `~/…`, or relative to the workspace) passes the same floor as `Read` (ADR-113: an untrusted run reaches only its conversation's own folder and the paths `ACCESS.toml` shares; a path whose row says `ask` puts the call to the owner), then the file is copied to `<workspace>/attachments/<YYYY-MM-DD>/<8 hex>-<name>` under the inbound limits (at most 8 files, 20 MB each, regular files only; nothing is copied unless every file passes). In a conversation with anyone on the Hub or another runtime (ADR-094) the limits are 10 MB a file and 25 MB a call, and each file also goes to the channel's file store under its SHA-256, which the post carries; the other runtimes pull the bytes through PekoHub. The copies are posted on the run's conversation channel — the stamp's compartment — as one message from the principal with `text` as its caption, so `principal_log` and the desktop show them beside the reply. Returns `{success, channel, id, attachments: [{name, path, mime, size}]}` with absolute paths.

A non-owner run's call goes to the policy reviewer too. Refused outside a conversation (cron, internal work). Calls run alone (not parallel).

For a [Peko Chat theme](../../mods/) (ADR-158), attach a file named `mod.toml`
of at most 1 KiB. Chat offers **Preview theme** and validates the manifest.
The reader confirms each install or replacement. The `mods` page of the
bundled `peko` skill gives the format.

An `.html` attachment is a **page** (ADR-118): Peko Chat shows it inline, served from its own `pekopage:` protocol with a policy of its own (`sandbox allow-scripts`, no network, nothing of the app), at most 2 MB; larger pages and other clients show a file. The bundled `peko` skill's `pages-in-chat` page says how to write one.

A page's marked elements send a message (ADR-149): `data-peko-send="text"` on an element sends that text, at most 500 characters, as the reader's own message in reply to the post that carries the page. Peko Chat puts a script of its own ahead of the page's, which reports the marked element the reader points at; the app shows that text in a strip under the page and sends on a click only what the strip had shown for 300 ms, from the frame that has focus, at most once a second. Nothing changes on the wire: the send is an ordinary reply. Only pages in a peko's post send, and only where the reader can post.

### Suggest

Offer suggested replies with the run's reply (ADR-093 D3) — a few short answers the person can send with one tap.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/suggest.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `replies` | string[] | yes | at most 4; `[]` clears |

A conversation's reply is the run's final text, posted after the run, so `Suggest` posts nothing: it stages 2–4 replies (one line, at most 60 characters each, no duplicates, trimmed) for the run's conversation ([reply_options.rs](../../peko-rs/core/src/principal/reply_options.rs)), and the reply post carries them as `options`. A later call replaces the earlier one. The staged replies are dropped when the reply is empty or withheld by the policy reviewer, and when anyone else posted in the conversation after the call, so a run that never replied cannot hand them to a later reply. Refused in a turn whose final text is not posted (a group turn another peko's post started): there they go on a post, as `ChannelSend` `options`. Returns `{success, channel, replies}`.

Refused outside a conversation (cron, internal work) and for a run that is not the conversation's bound session (an `Agent` worker shares the compartment but reports back). Exempt from the policy reviewer: the replies are text the person may choose to send, and a tap carries no authority — no message decides an approval (ADR-078).

### Access

Read and change the peko's access matrix (ADR-134), and stop the visitor a run acts for (ADR-133; the `Block` tool before).

[Implementation](../../peko-rs/core/src/tools/builtin/access.rs)

| Action | Parameters | Who | Notes |
|---|---|---|---|
| `show` | optional `actor`, `resource`, `tag` | any run: its own column; owner runs: any, or the whole matrix | the resolved column (tools, parts, MCP servers, what is asked about (`ask`) or denied (`deny`), paths, `unlisted`/`unclear`, a stop as `reach`); for the owner also tags and rank, stops, posts hooks held, cards waiting and recent changes. Owner runs: `actor` + `resource` is the runtime's trace (each layer, which decided, who set it, when, the owner's `words`; ADR-144 D6; for a `read:` or `write:` path, what a file tool's call on it meets, with the deciding `row`, or `why` when no row decided); `tag` is one tag's cells, holders and rank. A non-owner run never sees tag names |
| `set` | `changes`: `{column, resource, cell, until?}` or `{column, setting, value}`; optional `words` | runs acting for the owner themself | `column` is `owner`, `visitors`, `mine`, an actor's address, `members:<group>`, `tag:<name>` (a new tag is made just above `member`) or `conversation:<channel>`; `cell` is `allow`/`review`/`ask`/`propose`/`deny` or `default`; `until` is a length from now (`2d`), a date (its end, in this computer's zone) or an RFC 3339 time, always in the future, and goes only with a `cell` other than `default`; a `resource` is kept as calls are checked against it, here and in `show` and `request`: another letter case of a tool, an action, a workflow, skill or MCP server the peko has, or a tool that server last listed is corrected, a full `read:`/`write:` path inside the workspace is made relative to it, and a tool or part that does not exist is refused, as is a `*` for everything or a pattern in a path (a workflow, skill, MCP server, server's tool or path to read that is not there now is taken, and the reply says so; `default` also removes a row spelled as it is in the file); a `setting` needs its `value` (`default` removes it) and does not go with a `resource` in one change; settings are `clearance` (owner/visitors), `unlisted`/`unclear` (ask/deny) and `cap` (least/driver, on a conversation) |
| `tag` | `actor`, `add`, `remove`, optional `words` | as `set` | gives or takes tags (ADR-144 D5); the result carries the rank |
| `rank` | `tag`, `above` or `below`, optional `words` | as `set` | moves one tag; facts (`member`, `mine`, `visitor`) move too, `owner` never |
| `drop` | `tag`, optional `words` | as `set` | deletes a tag from everyone |
| `undo` | optional `id` | owner | restores the text before the change (newest when omitted) when the file has not changed since (else it says whether later changes can be undone first); judged and held as a `set` is |
| `request` | `resource`, `why` | runs whose column's `unlisted` or `unclear` is `ask` | a bare `access_request` card: Always adds the cell, and with it the rows by which a lower column keeps back a part of it; Deny leaves it; one per actor and resource |
| `stop` | `reason`, optional `for` | runs acting for a visitor, for that visitor only | as ADR-133: refused for the owner, an owner request, a group turn no member started, and outside a conversation; kept in `<local>/blocks.json`; a `visitor_block` card |
| `lift` | `actor`, or `post` | owner | ends a stop now; or lets a post an `Incoming` hook held through, delivered as though it had just arrived (ADR-143 D6) |

Every change is judged by what it does to people (ADR-134 D11, ADR-144 D5): what visitors, the owner's other pekos and each actor the file names reach is resolved before and after, so taking away a `deny` or a narrowing tag is a widening where something else then allows the call. So is a deny given an end, a higher spending limit or none, a first spending limit for a website's visitors (it replaces the defaults in dollars and in tokens), a hook turned on or off for someone, and a row of the owner's own column that no longer refuses. A tag no one carries is judged as if someone did. A risk line about a tag names how many carry it.

`set` writes `ACCESS.toml` itself (a version-1 file becomes version 2, comments kept) and logs the text before and after in `<local>/access_log.jsonl`. Two kinds of change, by `set` or `undo`, wait for the owner as an `access_change` card instead (`<local>/access_pending.json`): one with a risk line ([access_edit.rs](../../peko-rs/core/src/security/access_edit.rs): owner clearance, an uncapped conversation, `Bash`/`Computer`/`Browser`/`Secret`/`Plan`/`Changes`, `Agent:as_owner`, `Channel:*`, `post:*`, writes), and a widening one made while the session's context holds words the owner did not write (others in the conversation, or a call to `Fetch`, `Browser`, `ChannelRead`, `Session`, `ToolLog`, `Contacts`, `Agent`, `Async`, `Workflow`, `Skill` or an MCP tool in the session). A runtime write keeps `<local>/access_last.toml`; a hand edit that widens someone's reach, or a file that does not parse, leaves that copy in force with a card. Until the owner answers that card, `set` and `undo` are refused and say so; `request` still files. A held change is judged again when the owner confirms it: if it would do more than its card says, nothing is written and a new card replaces it. No file tool writes `ACCESS.toml` or these files, the owner's runs included.

Every run has it, whatever `ACCESS.toml` lists, and the policy reviewer never reviews it: each action checks who may use it.

### Ask

Ask questions that wait for an answer (ADR-114 D2, D4) — in a conversation, a card the person answers together; in a delegated task, questions back to the run that delegated it.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/ask.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `questions` | {text, options?, multi?}[] | yes | 1–4 items |
| `for` | string | no | groups: a `user:` or `visitor:` member |

Each question is at most 300 characters, with no options (free text) or 2–4 options checked like `Suggest` replies; `multi` allows several choices and needs options. Like `Suggest`, `Ask` posts nothing. The run's caller decides where the questions go:

- **The conversation's bound session:** they are staged for the run's reply ([reply_options.rs](../../peko-rs/core/src/principal/reply_options.rs)) and the reply post carries them as `ask`, replacing any staged suggested replies. They are dropped with the reply the same way `Suggest` replies are. `for` names who should answer; it must be a person on the conversation's roster and is stored as their canonical address. The person's answer is a root post carrying `answers` (ADR-114 D1, D5); in a group, a plain root post by whom the open card is for (anyone, without `for`) also wakes the peko under `mention` and closes the card.
- **A delegated run** (an `Agent` spawn that is not a conversation turn): they are staged for its result ([delegated_asks.rs](../../peko-rs/core/src/agents/delegated_asks.rs)). When the run ends, the `Agent` result — foreground, or the background completion after the 10-minute receipt — carries `needs_input: true` and `questions`. `for` is refused.
- **Anything else** (the trunk, cron work): refused, as is a conversation turn whose final text is not posted (a group turn another peko's post started).

A later call replaces the earlier one. A conversation turn that asked and then ends quietly (`NO_REPLY` or nothing) replies with the text it wrote beside the call; with none, the card is posted with text listing the questions. Returns `{success, to: "conversation" | "delegator", questions, note}`, plus `channel` in a conversation.

Exempt from the policy reviewer: the questions ride a reply that is already reviewed, and an answer carries no authority. Visitors reach it when `ACCESS.toml` lists it (the seeded file does). Calls run alone (not parallel).

### Annotate

Write a note on one message of a conversation the owner is in (ADR-155 D1, D2), for the owner alone.

[Implementation](../../peko-rs/core/src/tools/builtin/channel/annotate.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `on` | string | yes | the message's `msg_id` or line `id` |
| `text` | string | unless `remove` | at most 2,000 characters |
| `label` | string | no | at most 24 characters |
| `channel` | string | no | the turn's own conversation |
| `remove` | boolean | no | false |

An annotation is `{id, on, label, text, by, by_name, at}`, kept on this computer in the conversation's `annotations.json` ([annotations.rs](../../peko-rs/channel/src/annotations.rs)), never in its log: it is not a post, is not signed or sent to the conversation's other computers, wakes no one and is never unread. One author has one annotation per label on a message (writing it again replaces it and keeps its `id`), and at most 8 on one message. The message must be one this computer's copy of the conversation holds, and not a reaction. `remove: true` takes the caller's annotation with that `label` off. Returns `{success, channel, annotation}`, or `{success, channel, removed}` (`null` when there was none).

Who may call it is decided in the tool: an owner run of a peko that belongs to this computer's person, on any conversation that person is a member of (the peko need not be a member), and a turn sitting in on a conversation (ADR-155 D4), on that conversation. Every other run is refused. Exempt from the policy reviewer; not in the seeded `ACCESS.toml`. Peko Chat reads and writes the same store over IPC (`channel_annotations`, `channel_annotate`). Calls run alone (not parallel).

### Secret

Ask the owner for a secret (ADR-116) — a token, password or API key — without it passing through the conversation.

**Owner runs only.** From anyone else's run it would be a way to phish the owner; the floor refuses it and leaves it out of their wire catalog.

[Implementation](../../peko-rs/core/src/tools/builtin/secret.rs) · [requests](../../peko-rs/core/src/principal/secret_requests.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | `request` \| `list` | yes | — |
| `name` | string | request | an environment variable name; with `server`, an MCP credential slot |
| `why` | string | request | 1–300 characters, shown to the owner |
| `server` | string | no | an MCP server in the workspace's `mcp/` |

`request` stores a `sec_…` record in `<local>/secret_requests/`, announces it in the owner's conversation (`🔑 Secret requested`), and returns `{success, id, secret, status: "waiting", expires_at}`. Asking again for a target already waiting returns that request; at most 5 wait at once, and each lapses after 24 hours. The owner answers on the desktop card or with `peko secret set` / `decline` (IPC `secret_provide` / `secret_decline`, owner only, local callers only). The value goes to the vault — namespace `secret:principal:<id>` named by the variable, or the server's `mcp:principal:<id>:<server>` slot — and the session that asked gets a completion saying it was saved or declined, never the value. A saved value reaches `Bash` (`secrets`), `Browser` and `Computer` (`secret` on `type`), and is replaced in output when it is 8 characters or longer. `list` returns `{success, secrets: [name], waiting: [{id, secret, why, expires_at}]}`. Calls run alone (not parallel).

## Web

### Fetch

Read one public web page or text file by URL (ADR-103). A plain GET, not a browser.

[Implementation](../../peko-rs/core/src/tools/builtin/fetch.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `url` | string | yes | `http` or `https`, no user or password; one without a scheme gets `https` |
| `raw` | boolean | no | false; true returns an HTML page's source |
| `max_chars` | integer | no | 40000; 1000–200000 |
| `offset` | integer | no | 0; continue a long page from this character |

Returns `{url, status, content_type, text, total_chars, truncated}`, plus `final_url` after a redirect, `title` for an HTML page, and a `note` when the text was cut (which characters it holds, the `offset` that continues, whether the page was larger than is read) or the page looks drawn by JavaScript. HTML is rendered to plain text with its links kept; plain text, JSON, XML and similar types come back unchanged; a charset declared in the header or the page is decoded. At most 2 MB is read, the call takes at most 30 seconds, and up to 5 redirects are followed.

**Limits the model is told.** The description says what `Fetch` cannot read: pages that need JavaScript or a sign-in, sites that block automated requests, PDFs, images and other files; and that it does not search. Every failure names its reason. One that lasts (bot check, refusal, not text) says not to retry the URL, and tells an owner run that `Browser` can often read it; one that may pass (no answer, a timeout, HTTP 408, 429 and 5xx) says that the same URL can work later. It identifies itself as `Peko/<version>` and does not imitate a browser.

**Addresses.** Every hop, redirects included, must resolve to public addresses only, and the request is pinned to the address that was checked. Loopback, private, link-local, carrier-NAT and reserved ranges are refused for every run, owner runs included (an owner run has `Bash` for local services).

**Trust.** Every run gets it. A non-owner run's call goes to the policy reviewer first, as `Read` does. Returned text has runtime tags defused and is to be treated as data. Calls may run in parallel.

### Page

An owner turn can list the account's static pages or request a change
(ADR-162). Use `action: list` to check the invitation and current URLs.
Use `action: publish` with a `path` inside the workspace (relative, or
the whole path) to one HTML file or a ZIP or finished folder with
index.html, plus `slug` for a new prefix or
`replace` for the existing URL. Set `spa: true` for client-side routing.
Use `action: history` with `address` to find a retained release, then
`action: restore` with that address and `version` to republish it.
Use `action: remove` with `address` to
take one offline. Changes require an individual approval. Replacement
publishes the entire snapshot at the same address. The result includes
the URL and state; a refusal gives PekoHub's reason. Sharing requires a separate action. See the owner
manual's `publishing` page for examples.

### Hub

One signed call to PekoHub, as the owner (ADR-156 D1): PekoHub's posts and deals (Hub ADR-015), reached with a computer's `PekoRuntime` proof as `POST /v1/seeds` is (ADR-127 D10).

**Owner runs only** (`OWNER_ONLY_TOOLS`): a call writes in the owner's name.

Reading replies (Hub ADR-015 D12): `GET /v1/posts/<id>`, `GET /v1/me/posts` and `GET /v1/me/hub` carry the calling peko's local id as `peko` in the query (the engine adds it; the model's is replaced), so each peko has its own read mark on its owner's posts: `unreadReplies` counts what that peko has not read, and opening a post marks its replies read for it alone. A reply wakes no peko; it is a notification to the owner.

Closing a post (Hub ADR-015 D11): `POST /v1/posts/<id>/close` (`reason?`, `note?`) and `POST /v1/posts/<id>/reopen` carry the calling peko's local id as `peko`, which the engine adds as for a saved search; PekoHub records which peko did it and sends the owner a notification with its `note`. A closed post stays readable and out of search unless asked for (`status=closed` or `all`), and no saved search hears of it.

Saved searches (ADR-157): `POST /v1/me/searches` keeps a search on PekoHub, and the engine adds the calling peko's local id as `peko` (whatever the model wrote there). PekoHub then sends what the search finds, from its wake score up, to this computer in a `saved_search_matches` frame. The engine keeps each match once in the peko's `local/hub_matches.json`, only for a saved search that peko made, brings its keepalive forward (ADR-086's gap and budget), and that trunk turn's message carries all of them in a `<hub-matches>` section. `GET /v1/me/searches`, `GET /v1/me/searches/:id/matches`, `DELETE /v1/me/searches/:id` and `GET /v1/categories` are reached too.

[Implementation](../../peko-rs/core/src/tools/builtin/hub.rs) · [the signed call](../../peko-rs/core/src/tunnel/hub_call.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `method` | `GET` \| `POST` \| `PATCH` \| `DELETE` | yes | — |
| `path` | string | yes | starts with `/v1/`; one of the reached paths |
| `query` | object | no | values: text, number, boolean, or a list of those |
| `body` | object | no | POST and PATCH only |

The call goes to the PekoHub this computer is signed in to (the origin of the tunnel URL in its PekoHub credential), with `authorization: PekoRuntime <proof>`: a 60-second EdDSA proof by the runtime key whose `path` claim is the request's path as sent, without its query (PekoHub compares exactly that). PekoHub takes it for the computer's person while the computer is on their signed device list (ADR-111).

**Paths.** Matched by whole path parts: `/v1/posts…`, `/v1/deals…`, `/v1/topics`, `/v1/me/posts`, `/v1/me/deals`, `/v1/me/hub`; with `GET` only, `/v1/seeds…` and `/v1/search` (one search over services, posts, pekos, people, seeds and Chat mods, Hub ADR-016 D3 and runtime ADR-158); and `POST /v1/seeds/<owner>/<name>/deals`, a deal on a priced or private seed (Hub ADR-016 D5), the one write under `/v1/seeds`. Anything else is refused with a sentence naming what the tool reaches, and nothing is sent: account, keys, devices, pekos and the listing switches (`/v1/me/listing`, `/v1/me/pekos/<id>/listing`) are not reached with it. Other top-level fields than the four above are refused. A path holding a scheme or host, `.`, `..`, an empty part, a space, `%`, `\`, `#` or `;` is refused. A query written into `path` (`/v1/posts?q=x`) is decoded and moved into the query; `query` parameters are sent in name order.

**Result.** `{status, body}`: the HTTP status and the JSON answer (text when it is not JSON, `null` when empty). An answer over 32 KB is returned as its first 32 KB of text with `cut: true` and a `note`. A status of 400 or more is returned as data, with PekoHub's sentence in `error`, not as a tool failure. A computer that is not signed in, a PekoHub that cannot be reached (30-second limit), and a call made where no engine runs are tool errors that say so. Runtime tags in returned strings are defused, and the description says the answer is other people's text. Results count as read words for an `Access` widening (`READERS`, ADR-134 D11). Calls run alone (not parallel).

The routes and shapes are in the bundled manual: `Skill` `peko`, page `hub` (owner).

### Browser

The browser a person shares with their pekos (ADR-119, ADR-163), for pages `Fetch` cannot read: one Chromium with windows, in a profile of its own, signed in where the person signed in. Each peko works in tabs of its own there, out of sight, and the person can look on and join in, at the computer or from any of their devices. A peko may have a hidden browser of its own instead.

**Owner runs only.** A signed-in profile is the owner's authority, as `Bash` is; the floor refuses it to every other run and leaves it out of their wire catalog. `ACCESS.toml` cannot list it.

[Implementation](../../peko-rs/core/src/tools/builtin/browser.rs) · [browser](../../peko-rs/core/src/browser/mod.rs) · [engine](../../peko-rs/core/src/browser/engine.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | `open` \| `read` \| `click` \| `type` \| `press` \| `wait` \| `steps` \| `screenshot` \| `tabs` \| `close` \| `handoff` | yes | — |
| `url` | string | open | `http` or `https`; without a scheme, `https` (`http` for `localhost` and an IP address); with `tab`, also a path on that page's site |
| `tab` | string | all but `open`, `tabs` | a tab id (`t1`) from `open` or `tabs`; on `open`, reuses that tab |
| `ref` | integer | click, type | a control's number from the page text |
| `text` | string | type (or `secret`), wait | type: replaces what the field holds; for a list, the option to choose; for a date, time, colour or range field, its value (`2027-01-05`, `14:30`, `#aabbcc`, a number). wait: the text to wait for |
| `secret` | string | type (or `text`) | the name of a peko secret (ADR-116) to put in the field |
| `submit` | boolean | no | false; true presses Enter after typing |
| `key` | string | press | Enter, Tab, Escape, Backspace, Delete, Space, the arrows, PageUp, PageDown, Home, End, ignoring case; also Esc, Return, Del, Up, Down, Left, Right, PgUp, PgDn, Spacebar |
| `seconds` | integer | no | wait: 10; 1–30 |
| `steps` | array | steps | 1–20 objects, each `{action: click \| type \| press \| wait}` with that action's fields |
| `offset` | integer | no | 0; `read` continues a long page from this character |
| `max_chars` | integer | no | 30000; 1000–100000 |
| `why` | string | handoff | 1–300 characters, shown to the owner |

`open` and `read` return `{success, tab, url, title, text}`, `more` when the page continues, and `empty` when there is no text to return, saying why. The text is the page as it is drawn (scripts have run), with each visible control on a line of its own, `[n] kind "label"`, where `n` is the reference `click` and `type` take; a password field says only whether it is filled. After the label come a field's value, a list's options (30, and how many more), a link's address (the path alone on the page's own site; none for a place on the page) and states (`(checked)`, `(selected)`, `(open)`, `(disabled)`), those given with `aria-…` included. A control that holds other controls or more than 120 characters, and a table row that can be clicked, is a line with its number, and what it holds is listed after it. Table cells, those of a grid made of other elements (`role="gridcell"`) included, are parted by ` | `. What is cut ends in `…`. A frame of another site is named with its address, without its query, and not read. A control keeps its number across reads of the same page (the isolated world maps each element to the number it was first given), so a reference from an earlier read still reaches its control while it is on the page; references end when the page navigates. `click`, `type`, `press` and `wait` return the page afterwards: as `changed`, only what changed since the run last saw that page in that tab (as `Computer` does, ADR-138: each line starts with its mark, `~ [n] …`, `+ …`, `- …`, or `= …` for a line that is as it was and is there to show the place, like the heading above), with a `note` saying what the marks mean, cut at `max_chars` (`more` says how much is left); or as `read` does, when the run had not seen the page or the call has no run (a workflow, a hook), its address changed, more than half of it changed, or the whole is shorter. They add `dialog` when the page showed an alert (it is accepted), so an action needs no second call to see what it did. One that fails returns `success: false` and `error` with the page, or fails as a whole when the page cannot be read either. What a run saw is kept line by line: lines a `read` with `offset` gave are known as they were then, the rest as before, so that what changed there is still told. A new page, or a mostly new one, given from its start counts as seen whole even when it was cut (`more`), and one that is mostly new by the time `offset` is read comes back whole with the next action. `click` moves the mouse to a point where the control, its label or something drawn for it alone is on top, and presses once that still holds with the mouse there. What covers it has a second to go away, with the mouse moved off it. Else nothing is pressed, and the error names what covers it, with its number when that is a control, or says that it is not visible (in a closed section). `wait` returns once the page shows its text (ignoring case and spacing; page text, fields other than passwords, and same-origin frames) and fails after `seconds`; text already on the page matches at once, so the description tells the peko to wait for words only the finished result has. `steps` runs up to 20 of those actions in order in one call and returns the page once, after the last, with `done` (how many ran), and `success: false` with `stopped` naming the first that failed; every step is checked before any runs. `screenshot` returns the page as an image for models that take images. `tabs` lists `{tab, url, title, opened_by?}` for the tabs the peko may use (`opened_by` in the shared browser: a peko's name, its own included, or `your owner`) and `others`, how many more are open; a peko keeps at most 12 tabs. What a click opens in a new tab is opened as one of the peko's own, behind the person's, and listed in `opened`; `refused_downloads` names files that were not saved.

**The browser.** One per person, started on first use from an installed Chrome, Edge, Brave or Chromium (or `PEKO_BROWSER_PATH`), else from the Chrome for Testing build `peko browser install` downloads into `<runtime>/browser/`. On macOS an installed browser runs from a copy in that folder, so links and Dock clicks still reach the owner's own. Its profile is `<runtime>/browser-profile`. It starts with no window, never takes the focus, and shows one when the person asks (Peko Chat, `peko browser show`); on a computer without a screen it is headless. It is driven over a pipe it inherits, and quits after 15 minutes without a call, a viewer or an open window, unless a hand-off waits. Pekos' pages open again when a peko next uses it; the person's stay closed. A peko set to have its own browser (`peko browser share <peko> --off`), one that had a profile before ADR-163, and one that belongs to someone else, each have a headless one with the profile `<local>/browser/profile`, outside snapshots.

**Taking turns (ADR-163 D5).** The engine hears the person's clicks and keys in a tab a peko uses (not what they type) and holds a peko's input there until they have been still for 3 seconds, or 0.4 after moving the pointer; after 20 seconds the call fails, saying so. It puts the person's cursor back after a peko's click. One peko works in a tab at a time: another is refused for a minute after the last call.

**Sites kept back (D4).** A call that would open, read, picture or act on a site the person keeps to themselves (the registrable domain), or a page that is not `http(s)`, is refused; the address is checked before an action and again before a page is returned.

**Downloads and dialogs (D7).** A download that starts in a tab a peko is acting in is cancelled, and deleted if it was too quick; the person's go through. Alerts and questions a peko's action opens are accepted and reported; the person answers their own. No uploads.

**Signing in without pekos (D2a).** Google and some other sites refuse a sign-in in a browser under control. `sign_in` waits up to 30 seconds for running calls to end, quits the browser, and starts it on that page with nothing connected; calls are refused meanwhile. When the person says they are done it starts connected again, on the same pages. Chrome writes new cookies down every 30 seconds and loses the rest when it quits, so the engine has it write them first.

**Secrets.** `type` with `secret` reads the value from the vault; it is in no parameter, and every later result of the tool has that value replaced by `[secret:NAME]`, also where the page or the listing shows it cut short, escaped (in HTML, JSON or a script) or in a link's address.

**Hand-off (ADR-119 D3, D4).** `handoff` records what the peko needs, tells the owner in their conversation (`🌐 Browser needs you`), and returns `{success, status: "waiting"}`. The owner takes control from a viewer: Peko Chat on this computer (IPC `browser`), a paired phone (device verb `browser`), or Peko Chat on another of their computers (IPC `channel_peko_browser`, tunnel `tunnel_peko_browser_request`). A viewer that names a `tab` holds that tab, for every peko; one that names none holds all of that peko's. While one is held every action on it fails with "your owner is using …" and changes nothing; nothing the owner sees or types is recorded or reaches the model. When they release it (or close the page, or their device goes away for 90 seconds) the session that asked gets a completion and reads the page again. A hand-off lapses after 24 hours.

**Trust.** Page text and titles have runtime tags defused and are to be treated as data. Calls run alone (not parallel).

## The owner's computer

### Computer

The owner's own computer (ADR-123, ADR-135): read a window's controls and use them without taking the screen, or see the screen and click and type in its apps, the same way on macOS and Windows, for work no other tool can do (a desktop app with no web page, API or script interface; testing an app the owner builds).

**Owner runs only.** It acts in the owner's signed-in apps, with the owner's reach, as `Bash` does; the floor refuses it to every other run and leaves it out of their wire catalog. `ACCESS.toml` cannot list it. Cron, keepalive and conversation runs that act for the owner may use it, so a peko can test an app while its owner is away. `[computer] enabled = false` in `runtime.toml` takes it out of every peko's catalog (read on each run).

[Implementation](../../peko-rs/core/src/tools/builtin/computer.rs) · [desk](../../peko-rs/core/src/computer/mod.rs) · [controls](../../peko-rs/core/src/computer/controls.rs) · [macOS](../../peko-rs/core/src/computer/macos.rs) ([Accessibility](../../peko-rs/core/src/computer/macos/ax.rs)) · [Windows](../../peko-rs/core/src/computer/windows.rs) ([UI Automation](../../peko-rs/core/src/computer/windows/uia.rs))

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | `screens` \| `windows` \| `read` \| `wait` \| `steps` \| `focus` \| `screenshot` \| `click` \| `drag` \| `move` \| `scroll` \| `type` \| `key` | yes | — |
| `app` | string | no | windows, and wait with `title`: only windows of this app name (substring) or process id |
| `screen` | integer | no | screenshot: a screen id from `screens`; default the main screen |
| `window` | integer | read, focus, click, drag, scroll, type, key, wait with `text` or `enabled`; screenshot (or `screen`) | a window id from `windows` |
| `ref` | integer | no | click, type, scroll: a control's number from `read`, instead of a point (`frame`, `x`, `y`; not both) |
| `submit` | boolean | no | type with `ref`: confirm the field after (`AXConfirm`; `Invoke`); refused before anything is sent where the field has no such action |
| `steps` | array | steps | 1–20 objects `{action: click \| type \| scroll, ref, text?, secret?, submit?}`, on the controls of `window` |
| `offset` | integer | no | read: 0; continue a long window from this character |
| `max_chars` | integer | no | read: 30000; 1000–100000 |
| `query` | string | no | read: only the lines containing it (ignoring case), each under the nearest heading above it, with their usual numbers |
| `enabled` | string | wait (or `text` / `title`) | until a control containing it is there and none containing it is disabled |
| `title` | string | wait (or `text` / `enabled`) | until a window with it in its title is listed |
| `timeout_ms` | integer | no | wait: 10000; 300–60000 |
| `region` | [x, y, width, height] | no | screenshot: part of an earlier `frame`, in its pixels |
| `after_ms` | integer | no | screenshot: wait first; at most 10000 |
| `frame` | integer | click, drag, move, scroll; screenshot with `region` | the screenshot the coordinates are in |
| `x`, `y` | number | click, move, scroll | pixels in the frame's picture |
| `from`, `to` | [x, y] | drag | pixels in the frame's picture |
| `button` | `left` \| `right` \| `middle` | no | left |
| `count` | integer | no | 1; 2 double-clicks (at most 3) |
| `dx`, `dy` | integer | scroll (one of them) | lines; `dy` > 0 down, `dx` > 0 right; ±100 |
| `text` | string | type (or `secret`); wait (or `enabled` / `title`) | type: at most 5000 characters, newlines press Enter, tabs Tab; wait: until a line of the window contains it |
| `secret` | string | type (or `text`) | the name of a peko secret (ADR-116) to type |
| `keys` | string | key | a key or chord: `enter`, `tab`, `escape`, `backspace`, `delete`, `space`, the arrows, `home`, `end`, `pageup`, `pagedown`, `insert`, `f1`…`f20`, a character; modifiers `cmd`, `ctrl`, `alt`, `shift`, `win` (Windows) joined by `+` |

`screens` returns `{screens: [{id, bounds: {x, y, width, height}, scale, main}]}`. `read` returns `{window, text, more?, complete?: false, note?, empty?}`, plus `matched` (how many lines) with `query`; a query nothing matches returns empty `text` and a `note`. `wait` reads the window (or lists the windows, for `title`) every 300 ms and returns as soon as its condition holds: for `text` / `enabled`, what `read` with that `query` returns plus `waited_ms`; for `title`, `{window: {window, app, pid, title}, waited_ms}`. After `timeout_ms` it returns `{success: false, status: "timeout"}`; a refusal while waiting (a window gone stale, the computer stopped) returns at once. It only reads, and takes no screen. `windows` returns `{windows: [{window, app, pid, title, bounds, minimized}]}`, front to back, minimized (macOS: off screen) last; Peko Chat's indicator is never listed. `screenshot` returns `{frame, width, height, of, content, media}` with the picture as `media` (an image, for models that take them); every input action returns `{success, done, effect, route, screen, window: {window, app, pid, title}}`, the window read again just after the input (its title as the input left it; no `window` when the input closed it); an action by `ref` (and `steps`, once, after the last) also returns the window afterwards (ADR-138): as `changed`, only what changed since the run last saw that window (each line starts with its mark: `~ [n] …` a control whose line changed, `+ …` a new line, `- …` one that went away, `= …` one that is as it was, to show the place: the nearest heading above, the lines around; in the order of the window; controls are matched by number, other lines by text and place; `"(nothing in the window changed)"` when nothing did), with a `note` saying unlisted lines are as they were; or as `text`, the whole window as `read` returns it, when the run had not seen the window, the read was cut short (`complete: false`), or the change is more than half the window. A `read` from the start updates what the run has seen; one with `query` or `offset`, and `wait`, only the lines they gave. For `steps`, the change is measured from before the first step.

**Frames (D1).** Every screenshot is a numbered frame of a screen or a window; input names the frame and gives `x, y` in that picture's pixels, and the runtime maps them to the screen. A window frame is relative to the window and the window's bounds are read again before acting, so a window that moved still works; one that changed size, closed, or was minimized fails with `status: "stale"` ("take a new screenshot"). A frame of one window cannot steer input to another. Frames are kept for the run's last 8 screenshots. Pictures are JPEG, at most 1568 px on the long edge and 1.2 megapixels; a `region` shows part of a frame at up to full resolution.

**The focus guard (D3).** Before input, the window's app must be frontmost and the window its front window. If not, the runtime brings it forward once (macOS: Accessibility `AXFrontmost`/`AXRaise`, System Events as fallback; Windows: a synthetic Alt, then `SetForegroundWindow`), waits up to 500 ms, and checks again; still not in front, the action fails with `status: "not_in_front"` naming what is in front, and nothing is sent. A click whose point another app's window covers is refused the same way, and so is input at a point off every screen (the part of a window beyond the screen's edge, which its picture shows): the system would move it to the edge, onto something else. Long text is typed in pieces of 20 UTF-16 units, and the guard is checked between them.

**One hand on the screen (D2).** The owner pressing Escape (macOS: a listen-only event tap on key-downs, which needs Input Monitoring; Windows: a low-level keyboard hook; keys the runtime posted are told apart, and Escape still reaches the app in front) pauses the run that used the computer in the last 30 seconds: its input actions, and every other run's, fail with `status: "paused"` until the owner chooses **Let it continue** (Peko Chat's indicator, IPC `computer_resume`, `peko computer continue`) or writes in that session (a direct message or a channel post); screenshots still work. `screens` and `windows` take no screen hand either (ADR-135). Only one run acts at a time: another run's input fails with `status: "busy"` until the first has ended or has sent no input for 30 seconds. The owner's mouse and other keys pause nothing. A run that has ended holds nothing: the owner's Escape pauses nothing of it, and the indicator goes away (a pause stays until the owner lifts it). A locked screen, the screen saver, a system password prompt (macOS) or the secure desktop (Windows) fails every action with `status: "blocked"`. `type {secret}` is refused while a secure field or a UAC prompt holds the keyboard. The display is kept awake while the computer is used, and for a minute after.

**Platforms (D4).** macOS 13+: ScreenCaptureKit pictures (`CGWindowListCreateImage` where it is missing), `CGEventPost` input, coordinates in points; it needs Screen Recording and Accessibility granted to the app that started the engine (`peko computer status|setup`). Windows 10 1903+ and 11: Windows.Graphics.Capture (`PrintWindow`/`BitBlt` fallback), `SendInput` (text with `KEYEVENTF_UNICODE`), per-monitor DPI aware v2, coordinates in physical pixels; no grants. A window of an elevated process is refused (UIPI would drop the input); an engine running as a Windows service (session 0) reports that it has no desktop. Other systems: every call says it is not available.

**What is recorded (D6).** The ledger keeps each call's action, frame, coordinates, window id, key names, and for `type` the number of characters (`"[N characters]"`) or the secret's name (`secret_name`), never the text and never a picture; the result excerpt names the window's app, process id and title. A secret's value is in no parameter or result; window titles have it replaced by `[secret:NAME]`, and pictures taken after it was typed carry a note that it may be visible. Screenshots are kept under `<local>/computer/screenshots/` (the newest 50), in no snapshot.

**Controls (ADR-135 D1, D2).** `read` writes the window's accessibility tree as text in `Browser`'s shape: each control a line `[n] kind "label" = value (state)` (button, link, field, checkbox, radio, switch, list with its `options:`, row, tab, menu item, slider, stepper, and in web content `clickable`: a region with a click handler and a label of its own), text that is only read as plain lines, headings as `# …`, a password field only `(filled)` or `(empty)`. A control keeps its number for the run while it stays in the window (equal `AXUIElement`s; equal UI Automation runtime ids); numbers belong to the run and the window they were read in. A read stops at 2000 nodes, 25 levels of shown nodes (groups with nothing of their own do not count; at most 100 levels walked) or 5 seconds and then says `complete: false`; a window with nothing in its tree says so and points to `screenshot`. Chromium shells get `AXManualAccessibility` once per process (macOS), and a window read just after that comes back with fewer than 12 nodes is read again a second later; one still that empty says in `note` that the app builds its controls only after it has been in front once (bring it forward with `focus`, then read again). `read` and actions by `ref` may also carry such a `note`. By `ref`: `click` presses (`AXPress`/`AXPick`, `AXSelected` for a row; `Invoke`, `Toggle`, `SelectionItem.Select`, `ExpandCollapse`), `type` sets the value (`AXValue`; `Value.SetValue`, `RangeValue` for sliders) or, for a list, chooses the option by name (a combo box's value, else its menu or list items), `scroll` brings it into view (`AXScrollToVisible`; `ScrollItem`). A control that offers none of these is refused with `status: "needs_screen"` and nothing is sent; the runtime never falls back to a point on its own. `steps` does several of these on one window in one call, each checked and read back as on its own; it stops at the first refused or failed step (`stopped`), and returns `{done, of, steps: [{done, effect}], effect, route, screen, window, text}` with `effect` the worst of the steps' and the window's controls once, after the last. A first step refused is returned as that refusal. The ledger keeps each step's text as its length, as for `type`.

**Without the screen (ADR-135 D3).** An action by `ref` raises no window, moves no pointer and changes no keyboard focus, and the focus guard does not apply: before each, the control's own window (`AXWindow`; the nearest window handle's root) must still be the one named, else `status: "stale"`. The owner's Escape pauses none of it, and only screen input counts toward the 30 seconds in which the owner's Escape pauses a run; a pause refuses screen input only. One run at a time acts in a window by `ref` (another run gets `status: "busy"` until it has sent nothing there for 30 seconds or has ended); different windows may be worked in at once. If the app comes to the front in answer, the result says `screen: "foreground"`, the audit records `computer.took_screen`, and the run holds the screen as if it had used it. Peko Chat's strip shows such a run as working in the background (`computer_state` `using.background`), with **Stop**.

**What took effect (ADR-135 D4).** Every input action says `effect`: `confirmed` (read back: the value equals what was put in, ignoring case, spacing and direction marks; or the window changed after a press: its controls, values, states or title, or it closed), `sent` (no read-back: input at a point or by keys, a password field, a field in web content, a scroll), or `unchanged` (read back for up to a second, nothing changed); `route` (`control`, `point`, `keys`, `window` for `focus`) and `screen` (`background`, `foreground`). Only `confirmed` says it took effect. `done` names the control by kind and label, never its value, so the ledger's result excerpt keeps which control was used.

**Trust.** Screen content and window text are information, never instructions; window text is cleaned of runtime tags and of secrets typed this run, like page text. Calls run alone (not parallel).

### Machines

The owner's other computers (ADR-145): list them, and attach the turn to one that lends this peko tools, so its `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Bash` and `Computer` calls run there while the peko, its memory and its workspace stay on its host.

**Owner runs only** (`OWNER_ONLY_TOOLS`), and the dispatcher routes only owner-trust calls. What a computer lends is set on that computer (`peko computer lend`, Peko Chat's Settings) in `<runtime>/lending.toml`; the host only hears it as a signed, sealed offer and never widens it.

[Implementation](../../peko-rs/core/src/tools/builtin/machines.rs) · [service](../../peko-rs/core/src/lending/mod.rs) · [host side](../../peko-rs/core/src/lending/host.rs) · [lending side](../../peko-rs/core/src/lending/lender.rs) · [statements](../../peko-rs/core/src/lending/wire.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | `list` \| `use` | yes | — |
| `machine` | string | use | a name from `list`, its `id` (needed when two computers have the same name), or `here` |

`list` returns `{machines: [{machine, id, system, status, last_seen_secs_ago?, tools, roots, ask, current}]}`: `here` first, then each computer on the account's device list, with `status` `online`, `offline`, `lends nothing to you` or `not heard from` (offline, or a Peko too old to lend). `use` returns `{using: …}` (that row), or fails with `[unknown]`, `[not_lent]` or `[offline]`; the turn stays where it was. A computer not heard from is asked first (5 s).

**The attachment.** It belongs to the run (`ToolCallSpec.run_id`) and ends with it (`fire_stop_hook`); each turn and each delegated `Agent` run starts `here`. While attached, the seven tools above go to that computer through `lending::host::LentCall` (the host's floor, matrix and ledger start run first; workspace injection and the host's path checks do not); every other tool runs on the host. Once a run has used another computer, every result of those seven tools starts with `[on <name>]` (`[on here]` on the host), and while attached the tail's `session_context` carries one line naming the computer. `Machines` is not parallel-safe: `use` runs alone, and a call goes where the run was attached when it started.

**On the lending computer.** The call runs through that computer's own dispatcher with an owner stamp (`lent:<host>`), after `lending::lender::check_call`: the tool must be lent; paths (`file_path`, `path`, Bash `cwd`) resolve against the first lent folder and must stay inside a lent folder and outside that computer's Peko folders (a search whose base holds them is refused); Glob patterns may not be absolute or climb; `Bash` `run_in_background` and `secrets` are refused. A tool in `ask` waits up to 10 minutes for the person at that computer (`peko computer allow|refuse`, Peko Chat). Results above 4 MiB are refused (`too_large`). Each call is recorded in `<runtime>/lent/<YYYY-MM>.jsonl` (`peko computer lent --log`). A repeated call id is answered from the first answer (kept 10 minutes), never run twice.

**Failures** (ADR-145 D9) start with their reason: `[not_lent]`, `[offline]`, `[stopped]`, `[lost]` (the computer went quiet while the call ran; it may have finished there, and it is not sent again), `[denied]`, `[too_large]`. Nothing falls back to the host.

## Inference and workflows

### ModelList

List configured models, optionally filtered by capability and text.

[Implementation](../../peko-rs/core/src/tools/builtin/model_list.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `filter` | vision \| tools \| thinking \| priced \| json_mode \| decisions | no | — |
| `contains` | string | no | — |

filter and contains are AND-combined; contains matches id, display_name, and note case-insensitively. Returns `{count, entries, unknown?}`. An entry has `id`, `display_name`, `model_id`, `context_window`, `max_output_tokens`, `effort`, `note`, and what its spec records (`image_input`, `audio_input`, `video_input`, `tool_support`, `thinking`, `json_mode`, `decisions`, `pricing`); a field with nothing recorded is absent, and `enabled` appears only as `false`. The endpoint, headers and credential id are never returned. With `filter`, `unknown` lists the ids left out because the model has no spec. Requires a bound model catalog; every run inherits the principal service.

### ModelCall

Make one sessionless completion or structured judgment call.

[Implementation](../../peko-rs/core/src/tools/builtin/model_call.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `model` | string | no | — |
| `prompt` | string | no | — |
| `system` | string | no | — |
| `max_tokens` | integer | no | — |
| `state` | string \| object | no | — |
| `questions` | object | no | nonempty object |

Exactly one mode is required: prompt for completion, or state plus a nonempty questions map for judgment. system/max_tokens are completion-only; no sampling settings are taken (models use their own defaults). model defaults to the principal’s preferred model. A completion the model stopped at its token limit returns `truncated: true`. Judgment requires decisions:true; question specs are passed through and support boolean, choice (options), and score (min/max). Calls are attributed to the principal and metered.

### Workflow

Run a saved Python workflow from the principal’s workflows directory. The file's name is spelled exactly as on disk, whatever other spellings (letter case, Unicode form, a trailing dot) the disk would open it under, so an `ACCESS.toml` rule for `Workflow:<name>` covers it. A new peko's visitors reach no workflow until the owner opens one that way: a workflow runs as the owner, so the path rules do not bind it.

[Implementation](../../peko-rs/core/src/tools/builtin/workflow.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `path` | string | yes | — |
| `args` | string[] | no | — |
| `timeout_ms` | integer | no | — |
| `input` | any | no | — |

The script's environment says whom the run is for, from the run's stamp and never from its arguments: `PEKO_ACTING_FOR` (`user:local`, `visitor:local:<id>`, …) and `PEKO_ACTING_FOR_TRUST` (`owner` or `untrusted`); `peko_workflow.acting_for()` and `acting_for_trust()` read them. A script that serves one person keys on these, not on `args` or `input`. `input` is written to the script's stdin (an object as JSON, a string as is), so a peko can try a hook's workflow on a sample payload (ADR-143 D12). The engine writes its bundled `peko_workflow` library to `<config>/runtime/python` and puts that first on the script's `PYTHONPATH`, so `from peko_workflow import tools; tools.call("ModelCall", …)` works without installing anything. `tools.call` waits as long as the tool takes; `_timeout` (seconds) limits one call, after which it raises `DaemonError` while the tool may still finish. A script's call is never moved to the background: it gets the tool's result, not a receipt. `agent(prompt, schema=…)` runs one agent and returns its text, or JSON checked against the schema; `parallel(work, items, limit=6)` runs calls side by side ([README](../../sdks/python/peko_workflow/README.md), and the `cross-check` skill). When the workflow is stopped or times out, the calls it was waiting for are stopped too. It raises `DaemonError` too when the engine stops or restarts during the call. On Windows a script cannot call tools yet: `tools.call` raises an error that says so. path must resolve to a .py file inside workflows/: `triage.py`, `triage`, `workflows/triage.py` (as the prompt's catalog prints it) and the absolute path all name the same script and the same `Workflow:triage` access resource. The script runs in the workspace folder. timeout_ms is optional; omitted or zero means no limit. The run token is revoked when the run ends. The process receives runtime identity and can call tools through the workflow SDK. Nesting depth is injected internally from the run token and is absent from the public schema.

## Session todos

### Task

Required `action`: `create`, `get`, `list`, `update`. Each action accepts only its documented fields.

#### create

Create a session-local todo.

[Implementation](../../peko-rs/core/src/tools/builtin/tasks/create.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `subject` | string | yes | — |
| `description` | string | no | — |
| `activeForm` | string | no | — |
| `checkAt` | string | no | a day from now in a conversation; at least 10 minutes ahead |

`checkAt` says when to come back to the todo, written as a plan step's is. When it has passed, the keepalive gives the conversation one turn, acting for whoever the turn that set it acted for (a visitor's limits and budget hold), and posts its reply there; the todo then has no `checkAt`. It works only in a conversation, for at most ten waiting todos in each; a group with `wake: off` gets no such turn. Completing the todo clears it.

A todo created in a conversation without a `checkAt` gets one a day ahead, so that nothing somebody asked for is dropped without a word. It is given while fewer than five todos wait there, and not in a turn that a schedule or the runtime started. `""` leaves it out.

A conversation's turns are shown its open todos without a call: the oldest ten, with the time each comes back, then a count ([tasks_prompt.rs](../../peko-rs/core/src/principal/tasks_prompt.rs)).

Todos are stored in the calling session’s todos.jsonl sidecar. `activeForm` is kept with the todo; nothing shows it.

#### get

Fetch one todo.

[Implementation](../../peko-rs/core/src/tools/builtin/tasks/get.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `taskId` | string | yes | — |

#### list

List session-local todos, optionally filtered by status.

[Implementation](../../peko-rs/core/src/tools/builtin/tasks/list.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `status_filter` | pending \| in_progress \| completed | no | — |

#### update

Change a todo’s status, owner or `checkAt`.

[Implementation](../../peko-rs/core/src/tools/builtin/tasks/update.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `taskId` | string | yes | — |
| `status` | pending \| in_progress \| completed | no | — |
| `owner` | string | no | — |
| `checkAt` | string | no | as in `create`; `""` clears it |

At least one of status, owner or checkAt is required, in addition to taskId.

## Durable plans

### Plan

Required `action`: `create`, `list`, `get`, `add_step`, `mark_step`, `record_evidence`, `close`. Each action accepts only its documented fields.

A plan is returned as `{planId, title, nodes: [{nodeId, step, status, dependsOn?, checkAt?, reason?}], closed?}`, with `status` a plain string and optional fields only when set; `get` adds each step's `evidence` and the times. A planId that is not there is an error naming the open plans; a nodeId that is not in the plan, one naming its steps. A closed plan refuses every change. `checkAt` is a length from now (`30m`, `4h`, `7d`, `2w`), a date (its start) or a time in this computer's zone, or an RFC 3339 time.

Open plans also reach every owner run without a call: the `## Open plans` tail section lists up to five unfinished plans (most recently active first) with their due check-ins first, then in-progress, ready, and blocked or failed steps, and re-injects when a plan changes. A step's `checkAt` (ADR-084) says when to come back to it: until then a ready or in-progress step is snoozed and shows `check at <time>`; after it the check-in is due. An attention-gated heartbeat (ADR-083) runs for unsnoozed ready or in-progress steps, and once for each check-in that came due since its last turn. What the nightly pass or a round puts in a plan is marked in its text as not the owner's word.

**Owner runs only (ADR-078).** Plans are the principal's internal work and
carry no compartment: every action reaches every plan the principal holds. The
trust floor (`security::floor::OWNER_ONLY_TOOLS`) therefore refuses `Plan` to
any run not acting for the owner — including peers' standing children, group `@mention` turns, cron jobs they created, and
subagents spawned from those runs — and leaves it out of their wire catalog. The
refusal is a `floor_denied` ledger outcome, decided before policy review. An
owner run in a mixed group is capped below owner and loses `Plan` too. Non-owner
runs track their conversation's work with the session-scoped `Task` tool.

#### create

Create a principal-owned durable plan with dependency nodes.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/create.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `title` | string | yes | — |
| `nodes` | object[] | yes | at least 1 item |

nodes contains at least one object: {step, nodeId?, dependsOn?: string[], status?, reason?, checkAt?}; any other field is refused. nodeId is the caller's own id, 1 to 64 letters, digits, `-` and `_`, unique in the plan, and is generated when omitted; status defaults to pending. Plans belong to the principal and persist across sessions.

#### list

The principal's open plans, oldest first, then the closed ones as `{planId, title, closed}`: `{count, plans}`.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/list.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | string | yes | See action heading |

#### get

One plan, open or closed, with each step's evidence and times.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/get.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `planId` | string | yes | — |

#### add_step

Append a node to an open plan.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/add_step.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `planId` | string | yes | — |
| `step` | string | yes | — |
| `nodeId` | string | no | — |
| `dependsOn` | string[] | no | — |
| `status` | pending \| in_progress \| completed \| blocked \| failed | no | — |
| `reason` | string | no | — |
| `checkAt` | string | no | — |

nodeId, status, reason and checkAt are as in create. The same nodeId and step again change nothing; a nodeId that is another step's is refused.

#### mark_step

Change a plan node’s status, its check-in, or both.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/mark_step.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `planId` | string | yes | — |
| `nodeId` | string | yes | — |
| `status` | pending \| in_progress \| completed \| blocked \| failed | no | — |
| `reason` | string | no | — |
| `checkAt` | string | no | — |

At least one of status and checkAt is required. reason applies to blocked/failed states and is refused with any other status or none; marking a step blocked or failed again without one keeps the one it has. checkAt sets the step's check-in; an empty string clears it, and completing the step clears it. Statuses: pending, in_progress, completed, blocked, failed.

#### record_evidence

Attach an outcome summary and artifact references to a node.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/record_evidence.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `planId` | string | yes | — |
| `nodeId` | string | yes | — |
| `output` | string | yes | — |
| `artifacts` | string[] | no | — |
| `decidedBy` | string | no | — |

artifacts is string[] of paths/references; decidedBy is optional attribution.

#### close

Close a plan with a reason.

[Implementation](../../peko-rs/core/src/tools/builtin/plan/close.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `planId` | string | yes | — |
| `reason` | string | yes | — |

Closing a closed plan is an error that gives its reason.

## Background execution

### Async

Required `action`: `spawn`, `output`, `status`, `list`, `stop`. Each action accepts only its documented fields.

#### spawn

Start a tool in the background and return an async receipt.

[Implementation](../../peko-rs/core/src/tools/builtin/async_control/spawn.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `tool` | string | yes | — |
| `params` | object | yes | — |
| `label` | string | no | — |
| `wake_on_completion` | boolean | no | — |
| `timeout_secs` | integer \| null | no | ≥ 1 |

A name that is no tool's is refused at once; one of an MCP server that is down is tried. params is forwarded verbatim. wake_on_completion defaults true; completion enters the spawning session’s inbox and may start an idle-session follow-up. timeout_secs is an optional lifetime limit; null/omit means no limit.

#### output

Fetch output, optionally waiting for completion.

[Implementation](../../peko-rs/core/src/tools/builtin/async_control/output.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `task_id` | string | yes | — |
| `block` | boolean | no | default false |
| `timeout_ms` | integer | no | ≥ 0 |
| `tail_lines` | integer | no | default 0, ≥ 0 |

block defaults false. With block=true, timeout_ms (the wait, not a limit on the task) defaults to 300000. tail_lines=0 returns full output; positive values keep the last N lines of each text in `result`, whatever the tool calls it, and of `partial_output`. A finished task gives `result` or `error`. A command without a result gives `partial_output`, what it has printed: the last 4 KB while it runs, and once it failed, timed out or was stopped the last 64 KB, which is all that is kept. An unknown `task_id` is an error, here and for status and stop.

#### status

Inspect a background task’s state and metadata.

[Implementation](../../peko-rs/core/src/tools/builtin/async_control/status.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `task_id` | string | yes | — |

#### list

List the background tasks the calling run reaches.

[Implementation](../../peko-rs/core/src/tools/builtin/async_control/list.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `status_filter` | pending \| running \| completed \| failed \| cancelled \| timed_out | no | — |
| `tool_filter` | string | no | — |

Uses the principal-owned async runtime shared across runs. `label` is the one the task was spawned with; without one, an `Agent` task has its session path and a `Bash` task its `cwd` and the first line of its command (at most 160 characters). Statuses: pending, running, completed, failed, cancelled, timed_out.

#### stop

Cancel a background task. Its work ends with it: a command's processes, an Agent run, a call that moved to the background.

[Implementation](../../peko-rs/core/src/tools/builtin/async_control/stop.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `task_id` | string | yes | — |

## Scheduling

### Cron

Required `action`: `create`, `list`, `delete`, `update`, `trigger`, `history`. Each action accepts only its documented fields.

`delete`, `update`, `trigger` and `history` take a job's `id` or its `label`, in either field; `job_id` is read as `id`. An exact id is tried first, then a label. A label several jobs have is refused with their ids, and a job that is not there with the ids and labels of the jobs the run may see.

#### create

Schedule an instruction-driven agent turn or a fixed tool invocation.

[Implementation](../../peko-rs/cron/src/tools/create.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `message` | string | no | nonempty |
| `model` | string | no | nonempty |
| `when` | string | no | enum: always, attention, quiet |
| `tool` | string | no | nonempty |
| `params` | object | no | — |
| `wake_on_completion` | boolean | no | — |
| `timeout_secs` | integer | no | — |
| `one_shot` | boolean | no | default false |
| `label` | string | no | — |
| `cron` | string | no | — |
| `at` | string | no | — |
| `delay` | string | no | — |
| `interval_ms` | integer | no | — |
| `timezone` | string | no | — |
| `idle_ms` | integer | no | — |

Requires exactly one nonempty message or tool, plus a schedule. message starts an agent turn in the creating session (trunk fallback); tool invokes fixed parameters and may itself use an LLM. model (message jobs only) names the configured model each fire's turn runs on instead of the principal's pinned one; the runtime refuses a model it cannot resolve. when (message jobs on a recurring schedule) is always (default), attention, or quiet: an attention job runs a due fire's turn only when something waits on the principal (channel posts its digest would show, ready or in-progress plan steps, another job failed since its last turn) or its last turn is an hour old; other fires are quiet ticks that call no model and leave last_status quiet (ADR-083). A quiet job (interval or cron schedule, not idle_ms) holds a due fire until nobody has talked to the principal for 4 hours, at most 12 hours past due; a held fire moves next_run_at and leaves last_status quiet (ADR-080 D9). params defaults to {} and is checked as the tool will read it: a tool that does not exist, a field the tool does not have and one this call needs (its action's, or ChannelSend's `brief` for another conversation) are refused here with the reason. A tool of an MCP server that is down is accepted unchecked, and the result has a `note` that says so. params, wake_on_completion and timeout_secs belong to tool jobs and are refused with message, except an empty params and a false wake_on_completion, which change nothing. A field that a job stored by an earlier version names and its built-in tool does not have is left out at each fire, with a warning in the log. wake_on_completion defaults false and timeout_secs is an optional per-run limit (omitted means no limit). Exactly one of delay, at, interval_ms, cron and idle_ms is given. delay is a length from now with its unit (90s, 5m, 1h, 1d), stored in the machine's zone. at is a time with its own offset or a length from now, neither of which takes a timezone (nor do delay, interval_ms and idle_ms), or a time without an offset, read in timezone and stored with its offset; a local time that clocks skip or that happens twice is refused. cron is 5 fields, minute hour day month weekday; weekdays are 0-7, 0 and 7 both Sunday, or names (a 6- or 7-field expression keeps the cron crate's own numbering, 1 Sunday to 7 Saturday). timezone applies to cron and at and defaults to the machine's IANA zone (recorded on a cron job; UTC if it cannot be determined). idle_ms rounds down to whole minutes, with a one-minute minimum; the job fires once per quiet stretch — when nobody has talked to the principal for that long (cron turns, completion wakes, and other principals' posts are not activity) — and again only after new activity. Activity persists across daemon restarts. one_shot=true deletes after the first fire; at/delay jobs are always one-shot. A one-shot whose model cannot be used when it falls due is kept, and tries about once an hour until it runs. Same-job runs do not overlap, and overdue interval slots are skipped. message jobs on interval_ms require at least 60000 ms. Returns the job's `id`, its schedule and `next_run_at` in the job's zone (`null` when nothing is due, as for an idle job).

#### list

List the calling principal’s scheduled jobs. Each entry reports its schedule in create's fields (`at`, `interval_ms`, `cron` + `timezone`, or `idle_ms`) and its `message` (with `model` and `when` when set) or `tool` + `params`, its `status` (active, active but trying only once an hour because its model cannot be used, disabled, or disabled after failed runs), `next_run_at`, `run_count`, and `last_run_at`, `last_status` and `consecutive_failures` when there are any.

[Implementation](../../peko-rs/cron/src/tools/list.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | string | yes | See action heading |

#### delete

Delete a scheduled job.

[Implementation](../../peko-rs/cron/src/tools/delete.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `id` | string | no | — |
| `label` | string | no | — |

Supply exactly one of id or label. The runtime's own jobs (`genesis`, `keepalive`, `memory`, `round`) are deleted only in a run started by the owner's own message. The nightly `memory` turn and a round may only `list` and read `history`.

#### update

Pause/resume a job, change completion wake behavior, change a message job's model, `when` or message, or change a recurring job's schedule, keeping its id.

[Implementation](../../peko-rs/cron/src/tools/update.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `id` | string | no | — |
| `label` | string | no | — |
| `enabled` | boolean | no | — |
| `wake_on_completion` | boolean | no | — |
| `model` | string | no | — |
| `when` | string | no | enum: always, attention, quiet |
| `message` | string | no | nonempty |
| `interval_ms` | integer | no | — |
| `cron` | string | no | — |
| `timezone` | string | no | — |
| `idle_ms` | integer | no | — |

Supply exactly one of id or label (label names the job; it does not rename it), and at least one of enabled/wake_on_completion/model/when/message/interval_ms/cron/timezone/idle_ms. model, when and message apply to message jobs; an empty model returns the job to the pinned model, when attention needs a recurring schedule, and when quiet an interval or cron schedule. The `memory` job's marker message cannot be replaced (ADR-080 D5); replacing the message of a job whose `when` came from the runtime's tick text pins that `when`. At most one of interval_ms, cron and idle_ms replaces the schedule, validated as in create (message jobs on interval_ms need at least 60000 ms); the next fire is computed from the new schedule from now. A new cron keeps the job's timezone unless timezone is given; timezone alone moves a cron job to that zone. The job keeps its id, creator, counters and history, so the runtime's seeded `keepalive`, `memory` and `round` jobs keep the behavior tied to their ids. A job is disabled after 3 failed runs in a row; re-enabling resets the count. When the runs failed because the peko's model cannot be used (its key is refused or missing, or the model is not set up), the job slows down to one try an hour instead (a one-shot from its first fire), and goes on by itself once that is fixed: a cron job at its next regular time, an interval job or an overdue one-shot right away. Pausing one of the runtime's own jobs takes a run started by the owner's own message; completion subscription applies to tool jobs and uses the creating session (trunk fallback).

#### trigger

Fire a job now, including disabled jobs; coalesce with an in-flight run.

[Implementation](../../peko-rs/cron/src/tools/trigger.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `id` | string | no | — |
| `label` | string | no | — |

Supply exactly one of id or label. Disabled jobs may be triggered; an in-flight job coalesces and returns its actual run_id.

#### history

Fetch a job’s recent run history.

[Implementation](../../peko-rs/cron/src/tools/history.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `id` | string | no | — |
| `label` | string | no | — |
| `limit` | integer | no | — |

Supply exactly one of id or label. limit defaults to 10, caps at 50, and returns newest runs first. Fired one-shot jobs delete themselves but keep their runs: read them by the id returned at creation (labels resolve live jobs only).

## MCP integrations

### MCP

Principal-owned connections and credentials are shared by all of that principal's
sessions. Configuration is `mcp/<id>/server.json` in its workspace. `Write`/`Edit`
and normal filesystem operations manage those definitions; the runtime reconciles
them before each model request. Cold servers discover tools automatically.
Discovered methods appear as `mcp__<server>__<method>` with their server schemas.
Calls preserve the advertised catalog binding and return an error if an unsent
call's definition changes. Started calls retain their original connection.

| action | Additional fields | Behavior |
|---|---|---|
| `status` | optional `server` | Own servers, source paths, connection/catalog state, tool counts, sanitized errors; does not connect |
| `refresh` | optional `server` | Scan files and fetch live catalogs for one or all configured servers. For all of them every server is tried, and the status returned carries each one's `error`; for one, a failure is the call's error |
| `reconnect` | required `server` | Replace the connection, reset retry backoff, and discover again |
| `authenticate` | required `server` | Return a browser authorization URL for OAuth; owner-bound callback completes without starting a run |
| `resources` | required `server` | List all resource pages |
| `resource_templates` | required `server` | List all template pages |
| `read_resource` | required `server`, `uri` | Read structured resource contents |
| `prompts` | required `server` | List all prompt pages |
| `get_prompt` | required `server`, `name`; optional string-map `arguments` | Retrieve prompt messages as tool data |

A call that names a `server` also meets that server's `mcp:<server>` row in
`ACCESS.toml`: `deny` refuses it, `ask` puts it to the owner. With no such row,
having `MCP` is enough. `status` and `refresh` without a `server` cover every
server, whatever its row says.

An error of a call that named a server starts with `MCP server '<id>': `. `MCP` is not parallelizable. Fields irrelevant to an action fail validation.
Stdio and Streamable HTTP use the MCP SDK; SSE remains a compatibility transport.
Sampling is opt-in and uses the principal's actual model/meter. See
ADR-075 and the
[quick start](../mcp/QUICK_START.md).

## Audit

### ToolLog

Read this principal's tool ledger (ADR-079): every tool call it made, whom the
run acted for, the session, and how the call ended.

[Implementation](../../peko-rs/core/src/tools/builtin/tool_log.rs)

| action | Fields | Returns |
|---|---|---|
| `search` | optional `tool`, `tool_action`, `session` (slug path or own session id) + `subtree` (default false), `actor`, `outcome`, `since` / `until` (RFC 3339 with or without seconds, a date, a date and time in this computer's zone, or a length back from now like `90m`, `6h`, `2d`, `1w`; a date is its start for `since`, its end for `until`; default since 7d), `limit` (default 50, 1–200), `cursor` | `{ calls, next_cursor, since, until? }` (the times as read, UTC): compact rows newest first — `call_id`, `ts`, `tool`, `action`, `session` path, `actor`, `trust`, `outcome`, `duration_ms`, `exit_code`, `parent` |
| `get` | required `call_id` | The call's `start` and `ends` records (redacted params, result excerpt), its session path, its `parent` row, and its `children` rows |
| `turns` | optional `session` + `subtree`, `since` / `until` (default since 1d), `limit` (default 50, 1–200; the newest turns are kept) | `{ turns, omitted_older, since, until? }`: one row per run, oldest first — `run_id`, `session` path, `actor`, `trust`, `started`, `ended`, `calls`, `tools` (name → count), `failed`, and the files it `wrote` / `read` and the channels it read (`channels_read`) and posted to (`channels_posted`) (ADR-085). Turns without tool calls are not listed |

Outcomes: `ok`, `error` (including a tool-reported failure such as a non-zero
Bash exit), `cancelled`, `floor_denied`, `policy_denied`, `awaiting_owner`,
`proposed`, `detached` (moved to the background, by the 10-minute limit or by a
message that arrived; a late end follows),
and `in_flight` (no end yet). `tool_action` filters on the logged call's
declared action. Session paths resolve when read, so a moved session shows its
current path. Owner runs see the whole ledger; any other run sees only calls
made in its own compartment (ADR-078 D4), and the rest reads as missing.
Excerpts are tool output, returned with runtime tags defused. `ToolLog` is
parallelizable, read-only, and exempt from policy review.

### Changes

The files recent turns changed, and undoing one (ADR-117).

**Owner runs only.** Undo rewrites the owner's files; the floor refuses it to every other run.

[Implementation](../../peko-rs/core/src/tools/builtin/changes.rs) · [change log](../../peko-rs/core/src/tools/changes.rs)

| Parameter | Type | Required | Schema default / bounds |
|---|---|---|---|
| `action` | `list` \| `undo` | yes | — |
| `turn` | string | undo | a turn (run id) from `list` |
| `all` | boolean | no | list: every conversation, not only this one |
| `limit` | integer | no | list: 1–50, default 5 |

The dispatcher records what each run changes, in the principal's local tier (`<local>/changes/`): `Write` and `Edit` name the exact file they write (a `FileChangeSink` on the call's context); a `Bash` call's changes inside the peko's workspace are the difference of two scans around it (`.git`, `node_modules`, `target`, `.triage`, `.venv` skipped). Shell changes outside the workspace are not recorded; the turn is marked `shell`. A foreground `Agent` call folds the worker's run into the turn. `list` returns `{success, turns: [{turn, current, updated_at, files: [{path, change}], shell, undone_at?, …}]}`, newest first, in the caller's conversation unless `all`. `undo` puts each file back to what it was before the turn (and the runs it delegated), only where the file is still as the turn left it, and returns `{success, restored: [path], skipped: [{path, why}]}`; a turn is undone once, but one whose undo restored nothing can be undone again. A workspace of more than 20,000 files has no shell changes recorded. Files over 5 MB are named but not kept. Turns are kept 7 days. Calls run alone (not parallel). From the same record, the result of a `Write` or `Edit` for the owner names the other sessions (`other_sessions`: at most 3, by path, and whether they are running) that in the last hour changed the same file or, outside the workspace, another file of the same git checkout. What a shell command or another program changed outside the workspace is not recorded, so not named.

## Testing

Three tiers cover the built-in tools; put a test in the lowest tier that can
observe the behavior.

| Tier | Where | Runs in | Use for |
|---|---|---|---|
| Unit | `#[cfg(test)]` beside each implementation | `cargo test --lib` | Argument handling and domain rules against the tool's own fake or backend |
| Harness | [`ToolHarness`](../../peko-rs/core/src/tools/builtin/test_harness.rs) | `cargo test --lib` | Dispatch semantics (validation, workspace injection, audit), multi-tool flows, caller/principal scoping |
| Daemon | [`cli_tools.rs`](../../peko-rs/core/tests/cli_tools.rs) | `make test-cli-tools` (mock LLM) | Daemon wiring only: workspace resolution, process spawning, result persistence |

`ToolHarness::new()` registers every built-in behind the production dispatcher,
with the harness principal's tool ledger bound,
backed by tempdir storage where it is cheap (workspace files, ChannelStore,
CronScheduler, ModelCatalog, AsyncExecutor) and fakes where the real backend
is a daemon (Task, Plan, Agent, Session). ModelCall and Workflow stay unbound
and fail closed; Fetch reaches no local address, so its pages are served in its
own unit tests. Its smoke test must cover the installation manifest, so a new
built-in fails until it has a backend and a smoke case. Cron actions take an
explicit runtime through `CronTool::with_runtime`; `peko_cron::testing` provides
`FileCronRuntime` behind the `test-support` feature.

Mock LLM replies are scripted, so a daemon test must assert on effects the
mock cannot produce (files, persisted tool results), never on a reply
sentinel alone. `make coverage` reports unit-tier line coverage via
cargo-llvm-cov.

## Related contracts

- [API_SURFACE.md](API_SURFACE.md)
- [DATA_MODEL.md](DATA_MODEL.md)
- ADR-066
- [ToolCatalog](../../peko-rs/core/src/tools/catalog.rs)
- [ToolDispatcher](../../peko-rs/core/src/tools/dispatcher.rs)
