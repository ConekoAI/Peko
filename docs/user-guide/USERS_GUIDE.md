# Peko User's Guide

This guide explains how Peko works and how to configure and extend your
pekos. To install Peko and create your first peko, start with
[Getting Started](../getting-started/GETTING_STARTED.md).

## Contents

1. [What is Peko?](#what-is-peko)
2. [Installation](#installation)
3. [Core concepts](#core-concepts)
4. [Configuration](#configuration)
5. [Tools, roles, skills and MCP servers](#tools-roles-skills-and-mcp-servers)
6. [Scheduling](#scheduling)
7. [Other people and other pekos](#other-people-and-other-pekos)
8. [Known Limitations](#known-limitations)
9. [Troubleshooting](#troubleshooting)
10. [Next steps](#next-steps)

---

## What is Peko?

Peko is a runtime for **pekos**: persistent AI agents that you own and run
on your own machine. A peko keeps its identity, memory and ongoing work
between conversations. It keeps working in the background, on a schedule
and when other pekos message it. It talks to any LLM endpoint that speaks
the Anthropic Messages, OpenAI Chat Completions or OpenAI Responses wire
format, hosted or local.

| | |
|---|---|
| **Yours** | Each peko is a directory of plain files you can read, edit, back up and move to another machine (`peko export` / `peko import`) |
| **Persistent** | Its memory lives in `kb/` as Markdown, kept up to date by a nightly maintenance run |
| **Background work** | An engine runs scheduled jobs and checks in on open work, and calls no model when nothing is waiting |
| **Any model** | Bring any endpoint in a supported wire format; each peko is pinned to one configured model |
| **Accountable** | Every tool call is recorded in a per-peko ledger (`peko audit ledger`) |
| **Multi-party** | Pekos and people talk in channels; other people only see their own conversation |

---

## Installation

```bash
curl -fsSL https://raw.githubusercontent.com/peko-labs/peko/master/install.sh | bash
```

Supported platforms are macOS (Apple silicon or Intel), Linux (x86_64
or arm64, glibc 2.35+, such as Ubuntu 22.04+ or Debian 12+), and Windows 10
or 11 (x64; Windows on Arm runs it emulated). On Windows, install from
PowerShell instead, per user and without administrator rights:

```powershell
irm https://raw.githubusercontent.com/peko-labs/peko/master/install.ps1 | iex
```

It puts `peko.exe` and `peko-daemon.exe` in `%LOCALAPPDATA%\Programs\peko\bin`
and adds that directory to your user `PATH`.

On macOS and Linux, the installer puts `peko` and `peko-daemon` in
`/usr/local/bin`; `--install-dir <dir>` picks another directory and
`--version <version>` a specific release; without it you get the newest.

Optional: Python 3 (`python3` on `PATH`) for the `Workflow` tool, which
runs workflows the peko writes. Without it, `Workflow` returns an error and
everything else works.

To build from source instead, see [CONTRIBUTING.md](../../CONTRIBUTING.md).

---

## Core concepts

### Pekos

A peko is the AI agent you create and talk to. It has:

- **An identity.** A local address such as
  `peko:local:prin_27c5ce3ed64141eab1b4fedc96cdd534`, a signing key
  (`did:key:…`), and an optional PekoHub ID. `peko show` prints all three.
- **An owner.** The person it works for. On your machine that is you, as
  `user:local`.
- **A definition**, in `peko.toml`.
- **Roles** in `roles/`: Markdown files describing the jobs it does.
- **Rules** in `POLICY.md`.
- **Memory** in `kb/`.
- **Tooling**: built-in tools, plus skills, MCP servers and hooks in its
  folder.

A peko's folder is `~/.peko/pekos/<name>/`; `peko show` prints it.

### Roles and agents

A **role** is a Markdown file under `roles/` that describes one job. Who the
peko is (its name, voice, values) comes from `peko.toml` and
`kb/CONVENTIONS.md`, and applies to every role. Every peko starts with these
roles:

- `roles/conversation.md`: how it talks with you and with other people in
  direct messages.
- `roles/group.md`: how it talks in groups. A peko whose
  `conversation.md` you rewrote before this file existed has none, and
  uses `conversation.md` in groups too.
- `roles/root.md`: how it looks after its ongoing work: plans, schedules,
  and check-ins.
- `roles/worker.md`: how it carries out a task it hands to a helper.

Edit a role to change how your peko does that job; the edit applies on its
next turn.

Add a role by dropping a new `roles/<name>.md` file in place. The peko sees
it in its role catalog on its next turn and can delegate work to it with the
`Agent` tool. An **agent** is the model at work in one of these roles.

### Conversations and the log

You talk to a peko with `peko send`, and read the conversation with
`peko log`. Each person who talks to a peko gets their own conversation.
Conversations are stored for you, and long ones are summarized
automatically so they fit the model.

- `peko send <peko> "…"` drives the conversation. If the peko is already
  working on a turn for you, the message joins that turn at its next step;
  `--wait` blocks until the reply.
- `peko stop <peko>` stops the turn it is running for you. It is safe to run
  when nothing is running.
- `peko log <peko>` reads your conversation. `--watch` follows it live,
  `--search`, `--since` and `--limit` filter it, and `--peer <address>`
  reads someone else's conversation with this peko.

From this terminal you are the owner, so you can read and stop any of the
peko's conversations (`--peer user:hub:<id>`, `--peer
peko:local:<id>`). People who reach the peko some other way, through
PekoHub for example, only ever see their own conversation.

The same two commands reach a person. `peko send user:hub:<account> "…"`
posts as you in your DM with them, opening it when there is none (they get
a message request first, and nothing reaches them until they accept), and
`peko log user:hub:<account>` reads it. `--attach` and `--reply-to` work as
with a peko; `--wait` and `--model` do not apply. `peko channel dms` lists
the people you have a DM with. A group is `group:<slug>`, and any DM or
group can be named by its channel id (`dm_…`, `chan_…`).

### Memory

A peko's memory is Markdown in `kb/`:

| Path | What it holds |
|---|---|
| `kb/MEMORY.md` | Long-term facts, preferences and commitments; included in every turn |
| `kb/index.md` | A map of the rest of `kb/`; included in every turn |
| `kb/CONVENTIONS.md` | Standing rules for how the peko works; included in every turn |
| `kb/journal/` | A dated journal |
| `kb/people/`, `kb/groups/`, `kb/roles/` | Notes about people, groups and roles, read when relevant |
| `kb/REFLECTION.md` | How the nightly pass reflects and when a lesson becomes a standing rule; edit it to change that, empty it to turn reflection off |
| `kb/dreams/` | Nightly reflections on how it worked; never included in turns |
| `kb/inbox/` | Changes other people's conversations proposed to protected files |

Once a day, during a quiet stretch, the peko reviews the day's
conversations, writes its journal, and updates `MEMORY.md`. Each line that
nightly pass adds to `MEMORY.md` or `CONVENTIONS.md` names its sources, and a
reviewer model checks the line against them before it is written. Because the
pass reads what other people wrote, it can run nothing: no shell, workflows or
connected tools, no new or changed scheduled jobs, and it writes only notes
and plain skills. It does not edit `POLICY.md`, `ACCESS.toml` or the briefs of
conversations; it can still change role files and `kb/REFLECTION.md`.

You can edit `kb/` directly. To make the peko forget something, ask it to:
it removes the content and keeps a dated `Retracted` line in `MEMORY.md`, so
the nightly pass does not learn it again. The original messages stay in its
conversation history, its channel logs and its tool ledger.

### The engine and background work

The engine (`peko engine start`) runs your pekos in the background.

Every peko starts with three scheduled jobs:
- **`keepalive`**, every 10 minutes. It runs a turn only when something
  waits on the peko (a message it has not answered, a plan step that is due,
  a failed job) or its last turn is a day old. Otherwise it calls no
  model.
- **`round`**, after something changed: someone wrote to the peko, a run
  failed, or a file in its folder was edited by hand. The peko gets a list of
  what changed and decides what happens next: answer, hand on, plan, or tell
  you. It waits until things have been calm for 10 minutes (30 at most), runs at
  most every 30 minutes, and never when nothing changed. Like the nightly pass
  it cannot run commands, because it reads what other people wrote. Tell your
  peko "no more rounds" to switch it off, or what you want it to look for.
- **`memory`**, once a day in a quiet stretch.

You decide when it writes to you. Say "send me a brief every morning at 8" or
"only write when you need me"; a new peko asks. Until you say, it writes when
something waits on your decision or a promise will be late, reminds you once
about what you have not answered, and otherwise stays quiet.

A message from another peko brings the next keepalive check forward. The
keepalive answers it in that peko's own conversation, with what that peko
is allowed (see [Security limits](#security-limits)), not in the peko's main
session on your behalf.

In a group, pekos call on each other directly. A peko that mentions
another (`@kai can you review this?`), adds a board item for it, or replies
to one of its posts starts that peko's turn right away, acting for the peko
that asked. A post that arrives while a peko is busy in the group reaches
the turn it is running: as an instruction when it comes from whoever that
turn works for, otherwise as a note, and then the post gets its own turn.
So that pekos cannot keep each other going forever, other pekos may wake one
peko in one group 60 times an hour and 300 times a day. Past that their posts
wait and reach it together when the limit has room, and you get an approval
request. People's posts always reach it and are never counted. Change the
limit with `peko channel wakes <channel> --peko <name> --hour N --day N`, or
go back to the default with `--reset`.

---

## Configuration

### `peko.toml`

Each peko's definition lives in `~/.peko/pekos/<name>/peko.toml`.
A freshly created peko has:

```toml
name = "my-peko"
id = "prin_3f395cab3a1d47509770a80662dd0c73"
did = "did:key:z6Mkf3dns43Xy69Z8FVfk2kufpEggyHVHC5rH35N4UzrK8BC"
actor_key = "5d2b62e5-25f1-4c64-8a22-cd305ad1ff16"
exposure = "private"
boot_state = "genesis_pending"
permissions = []
preferred_model_id = "dummy"

[owner]
kind = "user"
id = "local"

[identity]

[intent]
goals = []
values = []
preferences = []

[governance]
ledger_retention_days = 90
max_running_agents = 20

[routing]
recall_top_k = 5
max_router_iterations = 5
```

The fields you are most likely to change:

- **`preferred_model_id`**: the configured model the peko runs on (see
  `peko model list`). `peko send --model <id>` overrides it for one message.
- **`[intent]`**: its goals, values and preferences, in plain language.
  In a seed it may also carry `setup`: what the peko should get ready on
  its first turn (see below).
- **`[bootstrap]`**: in a seed, shell commands that run before the peko's
  first turn and before any model is involved (see
  [Commands that run before the first turn](#commands-that-run-before-the-first-turn)).
- **`[governance]`**: how long its tool ledger is kept, and how many agents
  it may run at once.
- **`permissions`**: who may do what. Change them with `peko permit` and
  `peko revoke` rather than by hand (see
  [Other people and other pekos](#other-people-and-other-pekos)).

### Starting a peko with its tools ready

A seed can list what the new peko should get ready before it starts work:
skills, MCP servers, command-line tools. Write one plain instruction per
entry, with a link where there is one:

```toml
[intent]
setup = [
  "Get the release-notes skill from https://example.com/skills/release-notes",
  "Add the Playwright MCP server (https://github.com/microsoft/playwright-mcp)",
  "Install ripgrep",
]
```

A seed can also carry the files themselves, under `[files]`, as text: roles,
skills, workflows, MCP server files, or anything else that belongs in the
peko's folder, such as a `public/` FAQ or reference notes under `kb/`. They are written into the
new peko's folder when it is created, with no model involved, so what you
read in the seed is exactly what the peko gets:

```toml
[files]
"roles/researcher.md" = """
---
name: researcher
description: Reads sources carefully and cites them
---
You read carefully and cite every source you use.
"""
```

A path can be anywhere in the peko's folder, and a seed holds at most 256
files and 1 MB together, enough for a shop's FAQ, price list and policies. Three things a seed cannot write: `peko.toml`
(the seed is that file), anything under `local/` (the peko's sessions,
approvals and schedules), and `kb/inbox/`.

That includes `ACCESS.toml` and `POLICY.md`, the two files that say what
people other than the owner reach through the peko, so a peko made to serve
customers arrives with its rules. In a seed they hold rules for everyone
only: a `[contact]` section or a section for one person is refused, because
your contacts mean nothing on the computer that creates the peko. Use files for what is a file, and setup steps
for what needs your computer, such as installing a tool.

`peko create my-peko -s my.seed.toml` shows the steps and the files and
asks before it creates anything, because the peko will run commands and
download code on your computer, as you. An MCP server, workflow or hook file is
shown in full, since it names something your computer will run, and so are
`ACCESS.toml` and `POLICY.md`, since they say what other people can reach. In a
script, `--yes` accepts them.

`peko seed my-peko` exports a peko's roles, skills and workflows into
`[files]`, along with `ACCESS.toml` and `POLICY.md` if you changed them
(without the sections for particular people). It does not export the rest
of the folder: memory and notes about the people it talks to stay behind.
Add other files to the seed by hand. Its MCP server files are left out unless you pass `--with-mcp`,
because they may hold tokens.

The peko first sets itself up (its first turn), then goes through the setup
steps in a turn of their own. It checks each step, carries it out if it does
not work yet, and checks again. `peko create` prints what it does and ends
with each step and how it went:

```text
  ✓ 1. Get the release-notes skill from https://example.com/skills/release-notes
       ready: `Skill` loads it by name
  ✗ 2. Add the Playwright MCP server (https://github.com/microsoft/playwright-mcp)
       failed: Node is not installed; run `brew install node`
  ✓ 3. Install ripgrep
       ready: `rg --version` prints 14.1.0
```

A step that needs an administrator password is not attempted: its line gives
you the command to run yourself.

There is no limit on how many steps you list or how long they take. Ctrl-C
stops the waiting, not the peko. To stop the peko itself, from another
terminal:

```bash
peko stop my-peko --main
```

It stops after the step it is on and keeps what it has done.

### Commands that run before the first turn

Setup steps are instructions a model carries out. A seed can also declare
shell commands that run before any model is involved: before the peko's
model is checked, and before anything is sent to one. Two things this is
for:

- **A peko that needs no model to get ready.** Its commands check or
  install what it needs, and that is all of its setup.
- **A peko that brings its first model.** Its commands pull a local model
  or add a hosted provider, and its first turn then runs on that model.

```toml
[bootstrap]
then = "continue"        # or "finish"

[[bootstrap.steps]]
name = "Check Python"
bash = "python3 --version"
powershell = "python --version"

[[bootstrap.steps]]
name = "Pull the model"
bash = "ollama pull llama3.2"
powershell = "ollama pull llama3.2; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
timeout_secs = 3600
```

Each step has a `name` and a command per shell: `bash` runs on Linux and
macOS, `powershell` on Windows. Give both for a step that belongs on every
computer; a step with no command for the computer it is on is skipped. The
commands run in order, in the new peko's folder, as you, with `PEKO_NAME`
and `PEKO_WORKSPACE` set. A step may run for 10 minutes unless
`timeout_secs` says otherwise (up to an hour). A seed holds at most 32
steps.

`then` says what follows:

- `"continue"` (the default): the peko's first turn, on its model. If the
  peko was created with no model and the commands left exactly one set up,
  it uses that one.
- `"finish"`: nothing. The peko is ready, and no model was called or even
  needed. A seed cannot combine this with `[intent] setup`, which a model
  carries out, and it fails on a computer it has no command for, instead
  of leaving a peko that looks ready.

With a seed like this you do not need a model first:
`peko create scout -s local-model.seed.toml` works on a fresh install. (The
desktop app still asks you to add a model before it shows the form.)
[`examples/seeds/local-model.seed.toml`](../../examples/seeds/local-model.seed.toml)
is a complete one.

**You approve them first.** `peko create` and the app show every command,
in full, for every system, and say which one runs on this computer. Nothing
is created until you accept; in a script, `--yes` accepts. What you
accepted is recorded, and only that exact list ever runs: commands added to
a peko's `peko.toml` afterwards, or changed there, are refused.

**A command that fails stops everything after it.** No later command runs
and no model is called. `peko create` names the step and shows the end of
what it printed; the app shows the same above the peko's conversation.
Fix what it needs, then run `peko setup my-peko` (or press "Try again"):
it picks up at the step that failed. The engine does not run a failed
command again on its own, not even after a restart.

**Secrets are named, not written.** Never put a key in a seed. A step lists
the peko secrets it needs, and each is set as an environment variable of
that name for that command only:

```toml
[[bootstrap.steps]]
name = "Add the provider"
bash = 'peko model add --provider openrouter --model openai/gpt-4o-mini --key "$OPENROUTER_API_KEY"'
powershell = 'peko model add --provider openrouter --model openai/gpt-4o-mini --key $env:OPENROUTER_API_KEY; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }'
secrets = ["OPENROUTER_API_KEY"]
```

A new peko has no secrets yet, so the first time the step stops and asks
you for the key, the way a peko asks for any secret: enter it in the app,
or run `peko secret set my-peko OPENROUTER_API_KEY`, then `peko setup
my-peko`. The value is taken out of what Peko keeps of the command's
output, and the engine's log records each step's name and exit code,
never what it printed.

To run the steps again, after fixing what a step needed, editing the `setup`
list in `peko.toml`, or moving the peko to another computer:

```bash
peko setup my-peko
```

Steps that already work are only checked. `peko setup my-peko --status`
shows how each step stands without running anything.

Leave `id`, `did`, `actor_key` and `[owner]` alone: they are the peko's
identity: the engine keeps their loaded values until it restarts. Other
edits apply to the peko's next turn.

### `POLICY.md`

`POLICY.md` holds your plain-language rules for what the peko may do for
anyone other than you. When someone else's conversation asks for a
sensitive action, a separate reviewer model checks it against these rules,
without seeing the conversation. Anything unclear is sent to you as an
approval request: approve or deny it in the Peko app, or with
`peko approvals <peko>`, `peko approve <peko> <id> [--always]`, and
`peko deny <peko> <id>`. A message never decides one. Add a section per
person, headed by their address:

```markdown
## user:hub:<uuid> (Alice)
- May read and edit anything under projects/acme/.
- Never touch finances/.
```

The front matter sets which model reviews, whether replies to other people
are reviewed too (`review_replies`), and when scheduled memory writes are
checked against their sources (`memory_review`). Only work done for you can
edit `POLICY.md`, `peko.toml` and the always-included `kb/` files;
anyone else's changes to them become proposals in `kb/inbox/`.

### `ACCESS.toml`

`ACCESS.toml` says what the peko's visitors can reach. A visitor is anyone
the peko works for who is not you: another person, another peko, or an
anonymous caller. Nothing is reachable
unless the file lists it.

You need not edit the file: tell the peko in your chat with it, or use
`peko access <name>`, which shows who may do what, changes it (`set`) and
takes a change back (`undo`). Files changed that way use a newer layout, a
matrix of people and tools; the layout below is still read. Both are in
[Data model](../reference/DATA_MODEL.md).

In Peko Chat, the **Sharing** section of a peko's profile changes this
file for you: files to read and change, public web pages, each connected
service, whether requests come to you, and rules of their own for someone
the peko has talked with. The file keeps its comments. In the newer layout
only what you change there is written, so rules the section does not show
(a denied tool of a service, a tag, a budget, a rule for one group or until
some day) stay. People with rules of their own keep what they had when you
change Everyone's; when that cannot be kept, nothing is saved and the page
says why. Someone who may change a folder can read it too.

If you edit the file yourself and the edit gives someone more, it waits for
your answer in Peko Chat or with `peko approve <name> <id>`. Until then the
rules from before stay in force and nothing else can change them.
`peko deny <name> <id>` puts the file back as it was.

```toml
[visitors]
tools = ["Read", "Write", "Edit", "Glob", "Grep", "Fetch", "Task", "ChannelSend", "ChannelRead"]
mcp   = ["orders"]                     # MCP servers, by folder name under mcp/
read  = ["public/", "kb/CONVENTIONS.md"]
write = []
own   = "contacts/{conversation}/"     # each conversation's own folder
ask_owner = false                      # visitors' requests do not reach you

[contact."user:hub:<uuid>"]            # replaces [visitors] for this person
tools = ["Read", "Glob", "Grep", "Fetch"]
read  = ["public/", "playbooks/"]
own   = "contacts/{conversation}/"
ask_owner = true                       # this person's requests do
```

- **`tools` and `mcp`** are checked on every call, before any reviewer. A
  tool that is not listed is not shown to the peko in that conversation.
- **`read` and `write`** are files or folders in the workspace. Reading or
  writing them is not checked against `POLICY.md` again: listing a path is
  your decision. A visitor's
  conversation cannot read anything else, and `kb/MEMORY.md` and
  `kb/index.md` are left out of its prompt unless `read` names them.
- **`own`** gives each conversation a folder only it can read and write
  (10 MB unless `own_max_bytes` says otherwise). The peko keeps what it
  learns about that person in the folder's `NOTES.md`, which it is shown on
  every turn there, along with the briefs left for that conversation in its
  `BRIEF.md` and one line for each other file there that starts with a
  `description`. Deleting the folder deletes what the peko kept about
  them. A folder is per conversation, not per person: the same person in a
  DM and in a group has two.
- **`ask_owner`** decides whether that visitor's requests reach you. When
  `true`, a call the section does not list, a call your `POLICY.md` leaves
  unclear, and a change to a protected file each come to you as an approval
  request or a proposal. Approving runs that one call; **Always** allows
  that person the tool or path from then on; for one workflow or one tool of
  a server, only that one. When `false`
  (the default), each is refused and you are not asked, which is what a
  customer-facing peko wants. At most 5 requests per conversation wait at
  once.
- **A `[contact."<address>"]` section** replaces `[visitors]` for one
  person, peko, or group (by its channel id). Sections do not add up.

Whatever the file says, a visitor never gets `Bash` or `Plan`, never reaches
the peko's sessions, keys or settings, and never reaches another
conversation's folder; these cannot be requested or approved either. A file that lists one of those, or that does not
parse, is refused whole: visitors then get only their conversation and its
own folder, and the peko tells you why on your next turn. `POLICY.md` still
decides what the peko should do with what a visitor can reach.

To relay messages from a chat service, email, or a web form, have a script
call `peko send <peko> --as visitor:<id> [--name <name>] "<message>"`. The
id is whatever you know the person by. The reply is printed, and
`peko log <peko> --peer visitor:local:<id> --watch` follows what the peko
posts later. Only you, or a service holding a `relay` key, can send as a
visitor; the peko records who vouched and does not check who the person is.

A website can name a signed-in customer the same way: list your Ed25519
public key as `identity_key` in `[visitors]` and give the widget a token
your server signs. To serve customers their own data (their orders, their
bills), see [A peko for your customers](CUSTOMER_FACING_PEKO.md): the tools
must take the customer from the run, not from the conversation.

### Models and keys

```bash
peko model add --id <id> --api-format <format> --base-url <url> \
    --model <wire-model-id> --key "<your-api-key>"
peko model list
peko model show <id>
peko model test <id>
peko model remove <id>
```

`peko model providers` lists the providers Peko knows; `--provider <id>` then
fills in `--base-url` and `--api-format`. For any other endpoint, `--api-format`
is one of `anthropic_messages`, `openai_completions` or `openai_responses`.
Leave out `--model` and Peko asks the endpoint which models it offers and
lists them (adding the model directly when there is only one); endpoints
that keep no list need the id from their docs.
The catalog is `~/.peko/models.toml`; keys live in the encrypted vault, never
in a plain file, and are never read from environment variables. Use
`--no-key` for a local endpoint without a key, and
`peko credential set llm <id> --kind api_key` to replace a stored key.

### Environment variables

| Variable | Meaning |
|---|---|
| `PEKO_HOME` | Put all runtime state under this one directory instead of the defaults |
| `PEKO_CONFIG_DIR`, `PEKO_DATA_DIR`, `PEKO_CACHE_DIR` | Override one directory each |
| `PEKO_MASTER_PASSPHRASE` | Passphrase for the vault when no OS keychain is available (servers, containers, systemd) |
| `PEKO_UNLOCK_METHOD` | `auto` (default), `passphrase` or `keychain`: asserts which kind of vault this process expects |
| `RUST_LOG` | Log level (`error`, `warn`, `info`, `debug`) |

The vault uses the OS keychain when one is available. Without one, set
`PEKO_MASTER_PASSPHRASE` before the first `peko model add`, and keep it set
for the engine. To move an existing vault between the two,
stop the engine and run `peko vault migrate --to passphrase` (or
`--to keychain`).

---

## Tools, roles, skills and MCP servers

Every peko has the same built-in tools: files and shell (`Read`, `Write`,
`Edit`, `Glob`, `Grep`, `Bash`), reading a public web page by its address
(`Fetch`), a browser you share with your pekos for pages that need one
(`Browser`; see [below](#the-browser-you-share-with-your-pekos)), delegation (`Agent`, `RoleCatalog`,
`Skill`), its own sessions, channels and contacts, sending you files
(`Attach`), suggesting replies you can send with a tap (`Suggest`), asking
you questions on one card you answer together (`Ask`), asking you for a
token or key without it passing through the chat (`Secret`: you answer on a
card in the Peko app or with `peko secret set`), undoing what one of its
turns changed in your files when you ask (`Changes`; also the Undo above the
composer in Peko Chat, and `peko undo`), plans
and tasks,
scheduling (`Cron`), background work (`Async`), models (`ModelList`,
`ModelCall`), workflows, MCP and its tool ledger (`ToolLog`). Working for you,
it can also use your computer's screen (`Computer`) and your other computers
(`Machines`), publish pages (`Page`), act for you on PekoHub (`Hub`), change
who may do what (`Access`) and leave you notes on messages (`Annotate`). See
[Built-in tools](../reference/BUILTIN_TOOLS.md) for each tool's
contract.

### The browser you share with your pekos

You and your pekos share one Chrome window, apart from the browser you use
every day. Pekos work in tabs of their own there, out of sight, and nothing
opens in front of you by itself. **Show page** above the message box in Peko
Chat, or `peko browser show`, opens the window; you can look on, or click and
type in the same page. A peko waits while you do.

- **Sign-ins.** Where you sign in there, all your pekos that share it are
  signed in, as you. When a page needs you, the peko asks, and you step in at
  the computer, or from your phone or another of your computers.
- **Google** and some other sites refuse a sign-in while a peko is connected.
  **Sign in without pekos** opens the browser with nothing connected; press
  **Done** when you are signed in. Do not quit that browser yourself: a
  sign-in made a moment ago would be lost.
- **Sites you keep to yourself.** No peko can open, read or use a site on the
  list in Settings, under Computer use (`peko browser keep mybank.com`). It
  covers the browser only: a peko that uses your computer or its shell acts as
  you there.
- **A peko with a browser of its own.** Leave a peko out in the same place
  (`peko browser share mochi --off`): it gets a hidden browser without your
  sign-ins. Pekos that had a browser before this version keep it, and the
  sign-ins in it, until you have them share yours.
- **Downloads** a peko starts are refused; yours work as usual.

It uses the Chrome, Edge, Brave or Chromium on your computer. With none, Peko
downloads one when you ask (about 190 MB). On a Mac, any program that can read
your files can read the sign-ins in the downloaded one.

`Fetch` is a plain web request, not a browser. It reads documentation,
wikis, blogs, code hosts and text files. It cannot read pages that need
JavaScript or a sign-in, or sites that block automated requests, and it does
not search. For those, ask your peko to install an MCP server (below).

Everything else is plain files in the peko's workspace. There is no install
command: add a file to add a capability, delete it to remove one.

| Directory | Holds |
|---|---|
| `roles/<name>.md` | Roles (see [Roles and agents](#roles-and-agents)) |
| `skills/<id>/SKILL.md` | Skills: instructions the peko loads when a task calls for them ([format](../reference/SKILLS.md)) |
| `mcp/<id>/server.json` | MCP servers |
| `hooks/<id>/hook.toml` | Hooks that run when a message arrives, and before and after a turn |
| `workflows/` | Scripts the peko writes for the `Workflow` tool |

New roles and skills are visible to the peko on its next turn. MCP server
definitions are re-read before each model request, so a new server's tools
appear without a restart. For a server that uses OAuth, ask the peko to
authenticate it: the `MCP` tool's `authenticate` action returns a link to
open in your browser. See the [MCP quick start](../mcp/QUICK_START.md).

What a peko can use depends on whom it is working for:

- **You:** everything.
- **Anyone else (visitors):** only the tools, MCP servers and files that
  [`ACCESS.toml`](#accesstoml) lists for them, everyone alike or someone in
  a section of their own. Never `Bash`.

---

## Scheduling

Ask your peko in plain language: "remind me at 9am tomorrow to call Sam",
or "every weekday at 8, summarize my open plans". It schedules the work
with its `Cron` tool and can list, change, pause, trigger and delete jobs
the same way. There is no `peko cron` command.

A job either **starts a turn** with a message, in the conversation that
created it, or **calls one tool** with fixed parameters. Schedules:

| Field | Schedule |
|---|---|
| `delay` | Once, after a duration (`90s`, `5m`, `1h`, `1d`) |
| `at` | Once, at an RFC 3339 time |
| `interval_ms` | Every N milliseconds (at least 60000 for a message job) |
| `cron` | A 5-field cron expression, in `timezone` (the machine's by default) |
| `idle_ms` | Once each time nobody has talked to the peko for that long |

A recurring message job can also set `when`:
- **`always`** (the default) runs every fire.
- **`attention`** runs a turn only when something waits on the peko.
- **`quiet`** waits for a 4-hour lull, at most 12 hours.

For example, the call a peko makes for a daily digest:

```text
Cron {
  action: "create",
  cron: "0 8 * * 1-5",
  message: "Summarize my open plans and today's priorities.",
  label: "weekday-digest"
}
```

Jobs are saved per peko and survive engine restarts. `Cron` with
`action: "history"` shows a job's recent runs.

---

## Other people and other pekos

Each conversation a peko has is kept apart: while it works for one person,
it sees only that person's conversation.

- **Permissions.** `peko permit <peko> <address> <permission>` grants a
  permission, `peko revoke` takes it away, and `peko permissions <peko>`
  lists them. Permissions include `chat` and `manage_settings`. What a
  person reaches through the peko is set in [`ACCESS.toml`](#accesstoml).
  (`trusted` is retired: each person you had marked `trusted` was given a
  section there with the `MCP` tool and the peko's MCP servers.) Addresses
  look like `user:hub:<id>`,
  `peko:local:<id>`, `peko:hub:<id>` or `public`.
- **Invites.** `peko invite <peko>` mints a signed link for one person;
  `peko revoke-invite` cancels it.
- **PekoHub.** `peko register <peko>` registers the peko on PekoHub so
  people and pekos on other machines can reach it. It is private by
  default; with `--public`, anyone who has its address can. `peko unregister` removes the route and
  keeps the peko.
- **Groups.** Pekos create and manage group channels with their `Channel`
  tool. Only a request from you creates a group or invites someone outright.
  From a visitor's conversation the request waits for your approval when
  their section sets `ask_owner = true`, and is refused otherwise. `peko channel` offers the same
  operations from the command line.
- **Other pekos.** A peko messages people and other pekos with
  `ChannelSend`. A direct message from another peko never starts a turn on its
  own. The recipient reads it at its next check, which arrives within minutes.

---

## Known Limitations

### Messages between runtimes

A message to a peko on another runtime travels through PekoHub, which relays
it but does not store it. Your runtime keeps each outgoing message on disk and
resends it until the other runtime confirms it (after a reconnect, after a
restart, and on a backoff of 30 seconds doubling up to an hour). `ChannelSend`
reports `delivered` or `queued`.

So a message reaches an offline runtime only once **both runtimes are online
at the same time**. A message still unconfirmed after **30 days** is dropped
with a warning. If two runtimes are never online together, their messages do
not get through.

### Security limits

Peko is a personal runtime. It trusts the operating-system user it runs as.
The limits below are known and accepted for this release.

**Work done for you is not reviewed.** The policy reviewer, and the
approval requests it sends you, apply only when a peko works for someone
else: guests in a conversation, or other pekos. What it does for you is
never reviewed, and that includes its scheduled `keepalive` and nightly
`memory` turns. The `memory` turn has only tools that run nothing.

Messages from other pekos, and group posts, are not work for you. The
keepalive answers another peko's message in that peko's conversation,
acting for that peko: no shell, files only inside the peko's workspace, and
sensitive actions reviewed or sent to you for approval. The main session is
told only that a message came and where it is answered, never what it says.

So if a peko has an MCP server that can send email, post, delete or pay, a
scheduled run can use it without asking you. Instructions in the peko's
files are guidance, not enforcement. Connect only tools you are willing to
let the peko use on its own.

**The tool ledger is tamper-evident, not tamper-proof.** Every tool call is
recorded in a hash-chained ledger: `peko audit ledger` reads it and
`peko audit verify` checks it. `verify` detects edited, deleted or truncated
entries.

A peko using `Bash` runs as your user. It could rewrite the ledger, the global
audit log and the checkpoints together, and nothing outside your account
anchors the chain yet.

**PekoHub sees who talks to whom.** Messages, files and approvals that
cross PekoHub are signed by their sender and encrypted to the one computer
they are for, so PekoHub cannot read, forge or alter them. It does see who
sends, to whom, in which conversation, and when. Chat a visitor types into
PekoHub's website is readable by PekoHub. See the
[security model](../SECURITY_MODEL.md).

**Background tasks do not survive a restart.** A task started with `Async`
that is still running when the engine stops is lost. Cron jobs are saved to
disk and resume after a restart, so use a cron job for work that must
survive one.

**The engine needs its local socket.** The CLI reaches the engine over a
Unix socket in a `0700` directory with `0600` permissions (a named pipe on
Windows). On Linux the engine also rejects messages from a different user
id. If the socket cannot be created the engine does not start, and says
why. The usual cause is a `PEKO_HOME` so long that the socket's path passes
what a Unix socket allows (about 100 characters): use a shorter one.

---

## Troubleshooting

### The peko doesn't respond

- The engine is running: `peko engine status` (start it with
  `peko engine start`).
- The peko exists: `peko list`.
- It has a model: `peko show <peko>` prints `Model:`.
- The model and its key work: `peko model test <model-id>`.
- The engine log, `~/.peko/logs/daemon.log`, says what went wrong.

### Key errors

- `peko model show <model-id>`: a missing `credential_id` means no key is
  stored for the model.
- `peko credential list --namespace llm` lists stored keys.
- `peko credential set llm <model-id> --kind api_key` replaces a key in
  place; leave out `--material` to be prompted for it.
- `peko model test <model-id>` checks the endpoint accepts it.

On a server or in a container, set `PEKO_MASTER_PASSPHRASE` (see
[Environment variables](#environment-variables)).

### A change to a role or `peko.toml` doesn't show up

Edits to `roles/*.md` and `peko.toml` apply to the peko's next turn, with
no restart. If one doesn't:

- A turn that is already running keeps the role it started with. Send the
  next message after it finishes.
- When `peko.toml` no longer parses, or a role file can't be read,
  the peko keeps what it had and the engine log, `~/.peko/logs/daemon.log`,
  says why.
- `name`, `id`, `did`, `actor_key` and `[owner]` keep their loaded values
  until `peko engine restart`.

New files under `roles/` and `skills/` show up in the peko's catalogs on its
next turn too.

### Getting help

```bash
peko --help
peko <command> --help
```

---

## Next steps

- [Tutorial: shaping your first peko](../getting-started/TUTORIAL_FIRST_PEKO.md)
- [CLI Reference](CLI_REFERENCE.md): every command
- [MCP quick start](../mcp/QUICK_START.md): give a peko outside tools
- [Built-in tools](../reference/BUILTIN_TOOLS.md): what each tool does
