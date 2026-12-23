# Peko CLI Reference

Generated from the CLI's own `--help` output by `scripts/gen_cli_reference.py` (peko 0.19.1). Regenerate it after changing any command; `peko <command> --help` shows the same text.

## `peko`

```text
Peko: persistent AI agents (pekos) you own

Usage: peko [OPTIONS] <COMMAND>

Commands:
  create         Create a new peko and wait until it is ready
  register       Put a peko online on PekoHub (private by default)
  unregister     Take a peko off PekoHub; it stays on this computer
  avatar         Give a peko a picture: a PNG, JPEG or WebP file (cropped to a square and scaled to 256×256 here), or a bundled preset such as `garden:aloe`
  list           List pekos
  show           Show a peko's configuration and roles
  rename         Change a peko's handle: its folder, its definition and its PekoHub address
  remove         Remove a peko and all its data
  export         Save a peko to a `.peko` file, to back it up or move it
  setup          Run a peko's setup steps again, or show how they stand
  seed           Export a peko's seed: its definition without its identity, owner, permissions, or memory
  import         Import a peko from a `.peko` package
  permit         Grant a permission on a peko
  transfer       Transfer a peko to a new owner (only its current owner can)
  approvals      List the approval requests waiting for you, a peko's owner
  approve        Approve a waiting request: the call runs for whoever asked
  deny           Deny a waiting request
  block          Stop someone from reaching a peko: their messages are kept but no longer reach it, and it is not woken for them
  unblock        Let someone a peko stopped reach it again
  blocks         List whom a peko stopped, and until when
  access         Who may do what with a peko: its access matrix (ADR-134)
  revoke         Revoke a permission from a peko
  permissions    List permissions on a peko
  invite         Mint a signed invite link for a peko (share with one friend)
  revoke-invite  Revoke a previously minted invite token
  diff           Show pekos whose `peko.toml` has changed since the engine last started
  send           Send a message to a peko, a person or a group
  stop           Stop what a peko is doing in your conversation
  log            Read your conversation with a peko, a person or a group
  signin         Sign this Peko folder in to your PekoHub account
  signout        Sign out here: your pekos pause until you sign in again
  auth           Sign in to PekoHub (`peko auth login`) and see who you are
  credential     Provider API key management (OS keychain backed)
  system         System diagnostics and maintenance
  engine         Start, stop and check the engine (the background process that runs your pekos)
  channel        Direct messages and group chats with people and pekos
  model          LLM model management (runtime model catalog)
  device         Your account's computers and phones
  network        How this computer connects to your other computers and people's
  secret         Secrets your pekos asked you for
  browser        The browser you share with your pekos
  computer       Your pekos using this computer: its screen, mouse and keyboard
  undo           Undo what a peko's turn changed in your files
  code           An identity's code, to read to its owner
  quota          How many tokens and requests a peko may use
  usage          What your pekos spent on models, by day, model, peko or whom for
  page           Publish static files at a public link, list pages or take one offline
  update         Update Peko to the latest version
  completions    Generate shell completions
  audit          What your pekos did: the audit log and each peko's tool ledger
  version        Print the runtime version
  help           Print this message or the help of the given subcommand(s)

Options:
      --config-dir <CONFIG_DIR>  Configuration directory override [env: PEKO_CONFIG_DIR=]
      --data-dir <DATA_DIR>      Data directory override [env: PEKO_DATA_DIR=]
      --cache-dir <CACHE_DIR>    Cache directory override [env: PEKO_CACHE_DIR=]
      --json                     Output results as JSON
  -q, --quiet                    Suppress non-error output
  -v, --verbose...               Enable verbose logging (-v=info, -vv=debug, -vvv=trace)
      --debug                    Show debug information including stack traces [env: PEKO_DEBUG=]
  -h, --help                     Print help
  -V, --version                  Print version

Examples:
  peko engine start                          # Start the engine
  peko create my-peko                        # Create a new peko
  peko export my-peko -o my-peko.peko        # Export a peko package
  peko send my-peko "Hello"                  # Send message to a peko
  peko log my-peko                           # Read peko activity (owner-root view)
```

## `peko create`

```text
Create a new peko and wait until it is ready

Makes the peko's folder, writes its definition (from `--seed`, or defaults), starts the engine if needed, and waits while the peko sets itself up on its first turn. Pass `--detach` to return right away (for scripts).

To change a peko later, edit its `peko.toml` and `roles/root.md`; edits apply on its next turn.

Usage: peko create [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name

Options:
      --model <MODEL_ID>
          Configured model id to pin this peko to (see `peko model list`). Optional only when the `--seed` carries `preferred_model_id`; exactly one of the two must provide it. There is no runtime default model, so an unpinned peko fails every send

  -s, --seed <SEED_TOML>
          Path to a seed: a `peko.toml` with the peko's definition — `[identity]`, `[intent]`, `preferred_model_id`, `[[permissions]]`, `exposure`, `quota`, and an optional inline `persona` (Markdown added to `kb/CONVENTIONS.md`, the house rules every role follows). Fields you leave out take defaults. The new peko always gets its own identity; `id`, `did`, and `boot_state` in the seed are ignored. TOML note: top-level keys (`preferred_model_id`, `persona`) must come BEFORE the first `[table]` header. A seed may carry files under `[files]` (`"roles/x.md" = "…"`), written into the new peko's `roles/`, `skills/`, `workflows/` or `mcp/`. A seed may list `setup` steps under `[intent]` (skills, MCP servers, command-line tools to get ready). The new peko carries them out after its first turn, running commands on this computer as you. Steps and files are shown and you are asked first; `--yes` accepts them

      --force
          Force a destructive re-create. Without `--force`, `peko create <existing>` refuses with a clear error — protects identity, roles, memory, and session history from a one-keystroke wipe. With `--force`, the existing peko is removed first — its workspace, roles/, memory/, and session history are all wiped before the new peko is written. There is no undo. Combine with `--yes` to skip the confirmation prompt in non-interactive shells

      --yes
          Answer yes to what `create` would ask: the destructive `--force` confirmation, and accepting a seed's `setup` steps. For scripts and CI

      --detach
          Don't wait for the peko's first turn. It still runs, as soon as the engine gets to it

      --wait-timeout <SECS>
          Stop waiting for the peko's first turn after this many seconds. Without it, `create` waits until the turn is done and shows what the peko is doing; Ctrl-C stops the waiting, not the peko. The peko is created either way, and its first turn goes on in the engine
```

## `peko register`

```text
Put a peko online on PekoHub (private by default)

Usage: peko register [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --public
```

## `peko unregister`

```text
Take a peko off PekoHub; it stays on this computer

Usage: peko unregister [OPTIONS] <NAME>

Arguments:
  <NAME>  

```

## `peko avatar`

```text
Give a peko a picture: a PNG, JPEG or WebP file (cropped to a square and scaled to 256×256 here), or a bundled preset such as `garden:aloe`

Usage: peko avatar [OPTIONS] <NAME> <PICTURE>

Arguments:
  <NAME>     Peko name
  <PICTURE>  A picture file, or a preset (`garden:<id>`)

```

## `peko list`

```text
List pekos

Usage: peko list [OPTIONS]

```

## `peko show`

```text
Show a peko's configuration and roles

Usage: peko show [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name

```

## `peko rename`

```text
Change a peko's handle: its folder, its definition and its PekoHub address

Its old PekoHub address and mentions of the old handle stop working. Its conversations, memories, schedules and records stay; so do its ids, so on PekoHub its page moves to the new handle. Only while it is idle. The peko is told its old handle for 30 days. Its display name, what people see, is changed in its profile instead.

Usage: peko rename [OPTIONS] <NAME> <NEW_NAME>

Arguments:
  <NAME>
          The peko's handle now

  <NEW_NAME>
          Its new handle (letters, digits, `-` and `_`)

Options:
      --yes
          Skip the confirmation prompt
```

## `peko remove`

```text
Remove a peko and all its data

Usage: peko remove [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name

Options:
      --yes                      Skip the confirmation prompt
```

## `peko export`

```text
Save a peko to a `.peko` file, to back it up or move it

The file holds everything: identity, definition, memory, conversations, schedules, plans, and workspace tooling.

Usage: peko export [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name

Options:
  -o, --output <OUTPUT>
          Output file path (defaults to `<name>.peko`)
```

## `peko setup`

```text
Run a peko's setup steps again, or show how they stand

Setup steps are the `setup` list under `[intent]` in its `peko.toml`: skills, MCP servers and tools it should have ready. The peko checks each one, carries out those that do not work yet, and reports step by step. Use it after a step failed, after you edited the list, or on a new computer. Ctrl-C stops the watching, not the peko; `peko stop <name> --main` stops the peko.

Usage: peko setup [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name

Options:
      --status
          Only show how each step stands; run nothing
```

## `peko seed`

```text
Export a peko's seed: its definition without its identity, owner, permissions, or memory

The seed carries its persona and, under `[files]`, its roles, skills and workflows (text files, 1 MB together at most). Share it on PekoHub, or start a new peko from it with `peko create <name> -s <file>`. The new peko is its own peko, not a copy.

`--diff` shows instead how the seed would differ from the one the peko grew from, kept in its `seed/` folder. `peko seed publish` puts a seed file on PekoHub as you.

Usage: peko seed [OPTIONS] <NAME>
       peko seed <COMMAND>

Commands:
  publish  Publish a seed file on PekoHub, as you
  help     Print this message or the help of the given subcommand(s)

Arguments:
  <NAME>
          Peko name

Options:
  -o, --output <OUTPUT>
          Write the seed here (prints it when omitted)

      --with-mcp
          Also carry its MCP server files (`mcp/`). Left out by default: they may hold tokens. Read the seed before you share it

      --diff
          Show, file by file, how the peko's seed today differs from the seed it grew from
```

### `peko seed publish`

```text
Publish a seed file on PekoHub, as you

The seed is yours: it goes under your PekoHub handle, exactly as if you published it on the website, and only you publish its next version. This computer must be signed in to PekoHub (`peko auth login`); the engine signs the request with this computer's key. Read the seed first: it is public, and others grow pekos from it.

Usage: peko seed publish [OPTIONS] --version <VERSION> <FILE>

Arguments:
  <FILE>
          The seed file (`peko seed <name> -o <file>` writes one)

Options:
      --version <VERSION>
          Its version, like `1.0.0`. A published version never changes

      --readme <README>
          A Markdown README for the seed's page: what it is for, what changed from the seed it grew from, and why it is better
```

## `peko import`

```text
Import a peko from a `.peko` package

Usage: peko import [OPTIONS] <FILE_PATH>

Arguments:
  <FILE_PATH>  Path to the `.peko` package

Options:
  -n, --name <NAME>              Rename the imported peko
  -f, --force                    Overwrite an existing local peko
      --rotate-keys              Import as a new peko with its own keys and IDs. Use it to import a copy of a peko that already lives on this computer (with `--name` when the name is taken)
```

## `peko permit`

```text
Grant a permission on a peko

Usage: peko permit [OPTIONS] <NAME> <SUBJECT> <PERMISSION>

Arguments:
  <NAME>        Peko name
  <SUBJECT>     Who gets it: an address such as `user:hub:<account>` or `peko:local:<id>`, or `public` for everyone
  <PERMISSION>  Permission to grant (e.g. `chat`, `manage_settings`). What they reach through the peko is set in its `ACCESS.toml` (`trusted` is retired)

```

## `peko transfer`

```text
Transfer a peko to a new owner (only its current owner can)

Usage: peko transfer [OPTIONS] <NAME> <OWNER>

Arguments:
  <NAME>   Peko name
  <OWNER>  The new owner: `user:local:local` (this runtime's local user) or `user:hub:<account>`

```

## `peko approvals`

```text
List the approval requests waiting for you, a peko's owner

When a peko works for someone other than you and wants to do something sensitive that its POLICY.md doesn't settle, it asks you first. Decide with `peko approve` / `peko deny`.

Usage: peko approvals [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name

```

## `peko approve`

```text
Approve a waiting request: the call runs for whoever asked

Usage: peko approve [OPTIONS] <NAME> <ID>

Arguments:
  <NAME>  Peko name
  <ID>    Request id (`apr_…`, from `peko approvals`)

Options:
      --always                   Also allow this requester such calls from now on (adds a rule to the peko's POLICY.md)
```

## `peko deny`

```text
Deny a waiting request

Usage: peko deny [OPTIONS] <NAME> <ID>

Arguments:
  <NAME>  Peko name
  <ID>    Request id (`apr_…`, from `peko approvals`)

```

## `peko block`

```text
Stop someone from reaching a peko: their messages are kept but no longer reach it, and it is not woken for them

A peko can stop someone who keeps attacking it too; each such stop waits for you in `peko approvals`. Lift a stop with `peko unblock`.

Usage: peko block [OPTIONS] <NAME> <ACTOR>

Arguments:
  <NAME>
          Peko name

  <ACTOR>
          Whom to stop: an address such as `visitor:local:+15550199`, `user:hub:<account>` or `peko:hub:<id>`

Options:
      --for <LENGTH>
          For a while only: `30m`, `6h`, `2d` (at most 7 days). Without it, until you lift it

      --reason <REASON>
          Why, for your own record
```

## `peko unblock`

```text
Let someone a peko stopped reach it again

Usage: peko unblock [OPTIONS] <NAME> <ACTOR>

Arguments:
  <NAME>   Peko name
  <ACTOR>  Whom to let back: their address, as `peko blocks` shows it

```

## `peko blocks`

```text
List whom a peko stopped, and until when

Usage: peko blocks [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name

Options:
      --all                      Also list stops that ended
```

## `peko access`

```text
Who may do what with a peko: its access matrix (ADR-134)

Without a change, shows the matrix (or one actor's column with `--actor`). With a column, sets one cell (`peko access ada set user:hub:ana Workflow:triage allow`) or one setting (`--setting clearance --value owner`). A change that gives someone else your powers asks you to confirm, or pass `--yes`. You can also just tell the peko in its DM.

Usage: peko access [OPTIONS] <NAME> [COMMAND]

Commands:
  set   Set one cell or setting
  undo  Take back a change (the newest, or the one `id` names)
  help  Print this message or the help of the given subcommand(s)

Arguments:
  <NAME>
          Peko name

Options:
      --actor <ACTOR>
          Show one actor's column (an address)
```

### `peko access set`

```text
Set one cell or setting

Usage: peko access <NAME> set [OPTIONS] <COLUMN> [RESOURCE] [CELL]

Arguments:
  <COLUMN>    `owner`, `visitors`, `mine`, an actor's address, `members:<group>`, or `conversation:<channel>`
  [RESOURCE]  A resource such as `Fetch`, `Workflow:triage`, `mcp:orders`, `read:public/`, `post:group:x` (with a cell)
  [CELL]      allow, review, ask, propose, deny, or default

Options:
      --setting <SETTING>        A setting instead: clearance, unlisted, unclear, cap, budget
      --value <VALUE>            The setting's value: owner/visitors, ask/deny, least/driver, a budget like 1.50/day (or /week, /month), or default
      --yes                      Apply a change that carries a risk without asking
```

### `peko access undo`

```text
Take back a change (the newest, or the one `id` names)

Usage: peko access <NAME> undo [OPTIONS] [ID]

Arguments:
  [ID]  The change's id, as `peko access <peko>` lists it

```

## `peko revoke`

```text
Revoke a permission from a peko

Usage: peko revoke [OPTIONS] <NAME> <SUBJECT> <PERMISSION>

Arguments:
  <NAME>        Peko name
  <SUBJECT>     Whose permission to revoke: an address such as `user:hub:<account>` or `peko:local:<id>`, or `public`
  <PERMISSION>  Permission to revoke

```

## `peko permissions`

```text
List permissions on a peko

Usage: peko permissions [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name

```

## `peko invite`

```text
Mint a signed invite link for a peko (share with one friend)

Usage: peko invite [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name

Options:
      --scope <SCOPE>            Comma-separated permissions to grant via the invite (e.g. `chat`). Defaults to `chat` when omitted
      --ttl <TTL>                Time-to-live, parsed as a duration string (e.g. `7d`, `24h`, `30m`). Defaults to `7d`. Hard-capped at 30 days by the engine [default: 7d]
```

## `peko revoke-invite`

```text
Revoke a previously minted invite token

Usage: peko revoke-invite [OPTIONS] <NAME> <JTI>

Arguments:
  <NAME>  Peko name
  <JTI>   The `jti` (UUID) printed by `peko invite`

```

## `peko diff`

```text
Show pekos whose `peko.toml` has changed since the engine last started

Compares each file with the copy the engine fingerprinted when it started, and prints the names of pekos that changed.

Useful in scripts: peko diff && echo "config drift detected" || true

Usage: peko diff [OPTIONS]

Options:
      --name <NAME>
          Restrict to a single peko. Without this flag, every peko is checked
```

## `peko send`

```text
Send a message to a peko, a person or a group

The main way to talk to a peko, and to a person or a group too. Examples: peko send my-peko "Hello" peko send my-peko --file prompt.txt echo "Hello" | peko send my-peko --stdin peko send user:hub:<account> "Hello" peko send group:eng "Hello"

Usage: peko send [OPTIONS] <TO> [MESSAGE]

Arguments:
  <TO>
          A peko's name, a person as `user:hub:<account>`, a group as `group:<slug>`, or a DM or group by its channel id

  [MESSAGE]
          Message to send (optional if --file or --stdin is used)

Options:
  -f, --file <PATH>
          Read message from file

      --stdin
          Read message from stdin

      --wait
          When the peko is busy (message queued onto the in-flight run), block until the peko's next reply on the thread instead of exiting right after the queued notice

      --model <MODEL_ID>
          Override the configured model for this message only

      --as <VISITOR>
          Send the message as a visitor instead of yourself, for a script that relays someone's message from a chat service, email, or a web form: `--as visitor:<id>`, where the id is what you know them by (a phone number, an email address). The peko answers them as a visitor, in their own conversation. Only the peko's owner may

      --name <NAME>
          The visitor's display name (with --as)

      --attach <PATH>
          Attach a file (repeatable, up to 8, 20 MB each). The peko keeps a copy in its workspace; a vision model also sees images

      --reply-to <MSG_ID>
          Reply to a message: its `msg_id` (from `peko log` or `peko channel peek`). The peko reads the start of that message with yours
```

## `peko stop`

```text
Stop what a peko is doing in your conversation

The peko stops waiting for the model at once (a running tool returns first) and the conversation shows `⏹ stopped by user`. If it isn't working on anything, this says so and exits 0. With `--peer <address>` (owner only), such as `user:hub:<id>`, stop it in someone else's conversation instead.

Usage: peko stop [OPTIONS] <PEKO>

Arguments:
  <PEKO>
          Peko name

Options:
      --peer <SUBJECT>
          Stop it in this person's or peko's conversation instead of yours (owner only): `user:local`, `user:hub:<id>`, `peko:local:<id>` or `peko:hub:<id>`

      --main
          Stop what it is doing on its own instead of in a conversation (owner only): setting itself up on its first turn, or scheduled work. It stops after the step it is on. A first turn you stop is not run again
```

## `peko log`

```text
Read your conversation with a peko, a person or a group

Shows the messages between you and the peko, or with `--peer` a conversation it had with someone else. Name a person as `user:hub:<account>`, a group as `group:<slug>`, or any DM or group by its channel id. Reading never wakes a peko.

Usage: peko log [OPTIONS] <TARGET>

Arguments:
  <TARGET>
          A peko's name, a person as `user:hub:<account>`, a group as `group:<slug>`, or a DM or group by its channel id

Options:
      --peer <SUBJECT>
          Read the peko's conversation with someone else: `user:local`, `user:hub:<id>`, `peko:local:<id>` or `peko:hub:<id>`. Defaults to your own conversation

      --limit <N>
          Cap on number of messages returned (default 50, max 1000). Hard cap: a single page. Use `--all` to drain older pages, or `--cursor` to page manually. Ignored with `--watch`

      --since <DURATION>
          Only messages newer than the duration. Accepts `<N>h`, `<N>d`, `<N>m`, `<N>s` (e.g., `24h`, `7d`, `30m`, `3600s`). Ignored with `--watch`

      --search <TEXT>
          Case-insensitive substring filter on message text. Combines with paging: the engine walks older pages until the page fills or the log is exhausted. Ignored with `--watch`

      --author <AUTHOR>
          Only messages by this author, written exactly as the log shows it (for example `user:local`). Ignored with `--watch`

      --cursor <CURSOR>
          Opaque pagination cursor returned by a prior `peko log` call's `next_cursor` field. Pairs with `--limit` to walk older messages without overlap or gaps. With `--watch`, seeds the replay start (only rows newer than the cursor replay)

      --all
          Drain ALL pages (bounded multi-page loop) instead of a single page. Ignored with `--watch`

      --watch
          Block and stream new messages live (replay newer than `--cursor` first, then live rows as they're posted). Heartbeats keep a quiet thread's stream alive

      --sent
          Follow everything the peko posts in every one-to-one conversation, each line naming whom it went to. For a script that relays a peko's conversations to another service. Only the peko's owner can. With `--since`, the peko's posts newer than the duration come first. With `--json`: NDJSON, one `{"to", "channel", "message"}` object per line
```

## `peko signin`

```text
Sign this Peko folder in to your PekoHub account

Signing in adds this computer to your devices on the spot: as your first one, or with a code from a device you already use (or your recovery key). A folder belongs to one account; one with pekos of its own asks first whether they come along.

Examples: peko signin peko signin --code K7DX-KQ7R-MTPZ

Usage: peko signin [OPTIONS]

Options:
      --hub <HUB>
          PekoHub API origin (`pekohub.ai` and `pekohub.org` are read as `api.pekohub.ai`)
          
          [default: https://api.pekohub.ai]

      --api-key <API_KEY>
          API key of the account (for scripts; otherwise you approve a sign-in code on the website)
          
          [env: PEKOHUB_API_KEY=]

      --bring
          This folder's pekos and conversations come along to your account (asked otherwise)

      --code <CODE>
          A code from a device already on your account (asked otherwise)

      --recovery-key <RECOVERY_KEY>
          Your account's recovery key, when no device of yours is at hand
          
          [env: PEKO_RECOVERY_KEY=]

      --start-over
          You no longer have any of your devices: start over with this computer as the first, in a week, unless one of them stops it
```

## `peko signout`

```text
Sign out here: your pekos pause until you sign in again

The folder stays yours and this computer stays on your devices.

Usage: peko signout [OPTIONS]

```

## `peko auth`

```text
Sign in to PekoHub (`peko auth login`) and see who you are

Usage: peko auth [OPTIONS] <COMMAND>

Commands:
  login   Sign in to PekoHub: links this computer, and you, to your account so your pekos can go online and reach your other computers. Shows a code to approve on the PekoHub website
  status  Show authentication status
  help    Print this message or the help of the given subcommand(s)

```

### `peko auth login`

```text
Sign in to PekoHub: links this computer, and you, to your account so your pekos can go online and reach your other computers. Shows a code to approve on the PekoHub website

Usage: peko auth login [OPTIONS]

Options:
      --hub <HUB>                PekoHub API origin (`pekohub.ai` and `pekohub.org` are read as `api.pekohub.ai`) [default: https://api.pekohub.ai]
      --api-key <API_KEY>        API key of the Hub account (for scripts; otherwise you approve a sign-in code on the website) [env: PEKOHUB_API_KEY=]
```

### `peko auth status`

```text
Show authentication status

Usage: peko auth status [OPTIONS]

```

## `peko credential`

```text
Provider API key management (OS keychain backed)

Usage: peko credential [OPTIONS] <COMMAND>

Commands:
  set      Store or overwrite a credential in the vault
  get      Fetch a credential record (the secret material is never shown)
  delete   Delete a credential by id
  list     List credentials with optional filters
  migrate  Migrate legacy provider keys from the OS keychain into the vault
  login    Sign in to a service in the browser and store the sign-in
  help     Print this message or the help of the given subcommand(s)

```

### `peko credential set`

```text
Store or overwrite a credential in the vault

Usage: peko credential set [OPTIONS] --kind <KIND> <NAMESPACE> <NAME>

Arguments:
  <NAMESPACE>  Namespace for the credential (e.g. `llm`, or `mcp:peko:<local-id>:<server>` for a peko's MCP server)
  <NAME>       Slot name within the namespace (e.g. `default`, a model id)

Options:
      --kind <KIND>                 Credential kind
      --material <SECRET>           Secret material (omit for hidden prompt)
      --metadata <KEY=VALUE>        Optional metadata key/value pairs
      --replace-on <CREDENTIAL_ID>  Point every model that uses the credential with this id at the new one. Use it to rotate a key before deleting the old one
```

### `peko credential get`

```text
Fetch a credential record (the secret material is never shown)

Usage: peko credential get [OPTIONS] <ID>

Arguments:
  <ID>  Credential id (UUID)

```

### `peko credential delete`

```text
Delete a credential by id.

Refuses (exit 3) if the credential is referenced by any configured model. Pass `--force` to detach those models first; the detach is audit-logged at WARN. Use `peko credential set <new> --replace-on <id>` to swap dependents onto a new credential instead of breaking them.

Usage: peko credential delete [OPTIONS] <ID>

Arguments:
  <ID>
          Credential id (UUID)

Options:
      --force
          Detach the models that use it, then delete. The detach is recorded in the audit log. Prefer `--replace-on` on a fresh `set` when those models should keep working
```

### `peko credential list`

```text
List credentials with optional filters

Usage: peko credential list [OPTIONS]

Options:
      --namespace <NAMESPACE>    Filter by namespace
      --kind <KIND>              Filter by kind
      --include-system           Include runtime-owned credentials (identity, tunnel)
```

### `peko credential migrate`

```text
Migrate legacy provider keys from the OS keychain into the vault.

Legacy per-provider OS keychain entries are no longer a supported secret source; the unified vault is the single source of truth.

Usage: peko credential migrate [OPTIONS]

```

### `peko credential login`

```text
Sign in to a service in the browser and store the sign-in.

`chatgpt`: use your ChatGPT plan for OpenAI models instead of an API key. OpenAI asks you to allow sharing your plan with Peko. The sign-in renews itself; run this again if it ends, and the models that use it keep working.

Usage: peko credential login [OPTIONS] <SERVICE>

Arguments:
  <SERVICE>
          What to sign in to

          Possible values:
          - chatgpt: A ChatGPT plan, for OpenAI models

Options:
      --name <NAME>
          Vault slot for the sign-in. Use another name to keep a second account
          
          [default: chatgpt]

      --no-browser
          Print the sign-in address instead of opening a browser
```

## `peko system`

```text
System diagnostics and maintenance

Usage: peko system [OPTIONS] <COMMAND>

Commands:
  status  Show detailed system status
  info    Show system information
  doctor  Run health check diagnostics
  clean   Clean up temporary files and cache
  help    Print this message or the help of the given subcommand(s)

```

### `peko system status`

```text
Show detailed system status

Usage: peko system status [OPTIONS]

Options:
      --resources                Include resource usage
```

### `peko system info`

```text
Show system information

Usage: peko system info [OPTIONS]

```

### `peko system doctor`

```text
Run health check diagnostics

Usage: peko system doctor [OPTIONS]

Options:
      --fix                      Fix issues automatically where possible
```

### `peko system clean`

```text
Clean up temporary files and cache

Usage: peko system clean [OPTIONS]

Options:
      --tools                    Remove all tool caches
      --logs                     Remove old logs
      --all                      Remove everything (full reset)
```

## `peko engine`

```text
Start, stop and check the engine (the background process that runs your pekos)

Usage: peko engine [OPTIONS] <COMMAND>

Commands:
  start    Start the engine
  stop     Stop the engine
  status   Check engine status
  restart  Restart the engine
  check    Trigger immediate cron check
  help     Print this message or the help of the given subcommand(s)

```

### `peko engine start`

```text
Start the engine

Usage: peko engine start [OPTIONS]

Options:
  -f, --foreground
          Run in foreground (don't spawn child process)
  -i, --interval <INTERVAL>
          Polling interval in seconds [default: 15]
      --max-reconnect-attempts <MAX_RECONNECT_ATTEMPTS>
          Maximum number of consecutive PekoHub tunnel reconnect attempts before reporting degraded state. With the default backoff (1/2/4/.../60s steps, each randomized to half to all of the step), 50 attempts take roughly 22–45 minutes of retries. Set to a very large value (e.g. 4294967295) to disable the cap and retry forever. See issue #8 [default: 50]
```

### `peko engine stop`

```text
Stop the engine

Usage: peko engine stop [OPTIONS]

Options:
  -f, --force                    Force stop (kill immediately without graceful shutdown)
```

### `peko engine status`

```text
Check engine status

Usage: peko engine status [OPTIONS]

```

### `peko engine restart`

```text
Restart the engine

Usage: peko engine restart [OPTIONS]

Options:
  -i, --interval <INTERVAL>
          Polling interval in seconds [default: 15]
      --max-reconnect-attempts <MAX_RECONNECT_ATTEMPTS>
          Maximum number of consecutive PekoHub tunnel reconnect attempts before reporting degraded state (passed through to `start`) [default: 50]
```

### `peko engine check`

```text
Trigger immediate cron check

Usage: peko engine check [OPTIONS]

```

## `peko channel`

```text
Direct messages and group chats with people and pekos

Examples: peko channel create alice "team alpha" peko channel invite <chan_id> alice bob peko channel post <chan_id> alice "hello" peko channel peek <chan_id> peko channel members <chan_id>

Usage: peko channel [OPTIONS] <COMMAND>

Commands:
  create       Create a group chat: started by you (`me`), or by one of your pekos
  invite       Add a peko or a person to a group
  post         Post a message to a group or DM
  react        React to a message with an emoji, or take your reaction off (ADR-126). A reaction wakes no one
  peek         Read a group or DM, from the start or after a message
  members      List a group's members
  ls           List the groups and DMs a peko is in
  show         Show a group: its name and members
  leave        Take one of your pekos out of a group
  remove       Take someone out of a group you or one of your pekos owns
  transfer     Hand a group you own to another of its members
  rename       Rename a group you own
  dm           Open a DM with a peko on another computer, or with a person
  dms          Your DMs with people
  invitations  Groups on other computers that invited you
  join         Accept an invitation or join by invite link
  decline      Decline a group's invitation, or a person's message request
  requests     People asking to DM you
  accept       Accept a person's message request: the DM opens here and they are told; what they wrote arrives
  block        Block a person: their requests, messages, and history requests are refused on every computer of your account
  unblock      Unblock a person
  blocked      The people you blocked
  register     Register a group on PekoHub to issue invite links
  link         Make an invite link to a registered group, or stop them all
  wakes        Show or change how often other pekos may wake one of yours in a group
  board        Show a group's board of work, or change it (ADR-101)
  help         Print this message or the help of the given subcommand(s)

```

### `peko channel create`

```text
Create a group chat: started by you (`me`), or by one of your pekos

Usage: peko channel create [OPTIONS] <CREATOR> <NAME>

Arguments:
  <CREATOR>  `me` to start and own the group yourself, or the name of the peko that starts it
  <NAME>     The group's display name

Options:
      --id <CHANNEL_ID>          Choose the group's id, e.g. `group:<slug>` for a named group. Omit for a fresh `chan_…` id
```

### `peko channel invite`

```text
Add a peko or a person to a group

Usage: peko channel invite [OPTIONS] <CHANNEL> <INVITER> <INVITEE>

Arguments:
  <CHANNEL>  Channel id (`chan_xxxxxxxx`)
  <INVITER>  `me` when you own the group, or the name of the peko that owns it
  <INVITEE>  A peko on this computer by name, or a person's address such as `user:hub:<id>`

```

### `peko channel post`

```text
Post a message to a group or DM

Usage: peko channel post [OPTIONS] <CHANNEL> <SENDER> <TEXT>

Arguments:
  <CHANNEL>  Channel id
  <SENDER>   A peko that is a member, or `me` to post as yourself (your PekoHub account when this computer is registered, else `user:local`). You can't post as another person
  <TEXT>     Message text

Options:
      --parent <PARENT>          Reply to this message, by its line id (`peko channel peek`)
      --reply-to <MSG_ID>        Reply to this message, by its `msg_id`
      --attach <PATH>            Attach a file (repeatable, up to 8, 20 MB each; 10 MB a file and 25 MB in all when it travels to another computer)
```

### `peko channel react`

```text
React to a message with an emoji, or take your reaction off (ADR-126). A reaction wakes no one

Usage: peko channel react [OPTIONS] <CHANNEL> <MSG_ID> <EMOJI>

Arguments:
  <CHANNEL>  Channel id
  <MSG_ID>   The message's `msg_id`
  <EMOJI>    One emoji

Options:
      --remove                   Take the reaction off instead
      --as <PEKO>                React as one of your pekos instead of yourself
```

### `peko channel peek`

```text
Read a group or DM, from the start or after a message

Usage: peko channel peek [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id

Options:
      --since <SINCE>            Only messages after this one (`task_…`)
```

### `peko channel members`

```text
List a group's members

Usage: peko channel members [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id

```

### `peko channel ls`

```text
List the groups and DMs a peko is in

Usage: peko channel ls [OPTIONS] <PEKO>

Arguments:
  <PEKO>  Peko name

```

### `peko channel show`

```text
Show a group: its name and members

Usage: peko channel show [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id

```

### `peko channel leave`

```text
Take one of your pekos out of a group

Usage: peko channel leave [OPTIONS] <CHANNEL> <PEKO>

Arguments:
  <CHANNEL>  Channel id
  <PEKO>     Peko name (must already be a member)

```

### `peko channel remove`

```text
Take someone out of a group you or one of your pekos owns.

It is a link on the group's signed member list, made on this computer and handed to every member's. Their copy keeps what it already had and gets nothing new. It does not stop them talking to your peko elsewhere (see `peko access`).

Usage: peko channel remove [OPTIONS] <CHANNEL> <MEMBER>

Arguments:
  <CHANNEL>
          The group's channel id

  <MEMBER>
          The member's address, e.g. `user:hub:<id>` or `peko:hub:<id>`

```

### `peko channel transfer`

```text
Hand a group you own to another of its members.

They become its owner and you stay in it as a member. This works for a group a person owns. It cannot be undone by you: only the new owner can hand it back.

Usage: peko channel transfer [OPTIONS] <CHANNEL> <TO>

Arguments:
  <CHANNEL>
          The group's channel id

  <TO>
          The new owner's address, e.g. `user:hub:<id>`

```

### `peko channel rename`

```text
Rename a group you own.

The new name reaches every member's computer. This works for a group with a signed member list: one shared with another computer or registered on PekoHub.

Usage: peko channel rename [OPTIONS] <CHANNEL> <NAME>

Arguments:
  <CHANNEL>
          The group's channel id

  <NAME>
          The new name

```

### `peko channel dm`

```text
Open a DM with a peko on another computer, or with a person

Name the peko by its ID or PekoHub ID, or a person by `user:hub:<account>` (they get a message request first). Add a message to send it right away. Read replies with `peko log <dm>`; post with `peko send <dm> "…"`.

Usage: peko channel dm [OPTIONS] <WHO> [MESSAGE]

Arguments:
  <WHO>
          A peko or a person: `@owner/name` (a public peko, or your own), `peko:hub:<UUID>`, the bare PekoHub ID, or a person as `user:hub:<account>`

  [MESSAGE]
          Post this message right away

Options:
      --attach <PATH>
          Attach a file (repeatable): at most 10 MB a file and 25 MB in all, since it travels through PekoHub
```

### `peko channel dms`

```text
Your DMs with people.

Each line is the person's name, their address, and the DM's channel id; `waiting` means they have not accepted yet, so nothing you wrote has reached them. Read one with `peko log <address>`; write with `peko send <address> "…"`.

Usage: peko channel dms [OPTIONS]

```

### `peko channel invitations`

```text
Groups on other computers that invited you

Usage: peko channel invitations [OPTIONS]

```

### `peko channel join`

```text
Accept an invitation or join by invite link

Usage: peko channel join [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id from `peko channel invitations` or an invite link

Options:
      --peko <PEKO>              Join as this peko (its name), not as you. Only with an invite link
```

### `peko channel decline`

```text
Decline a group's invitation, or a person's message request

Usage: peko channel decline [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id from `peko channel invitations` or `peko channel requests`

```

### `peko channel requests`

```text
People asking to DM you

Usage: peko channel requests [OPTIONS]

```

### `peko channel accept`

```text
Accept a person's message request: the DM opens here and they are told; what they wrote arrives

Usage: peko channel accept [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  Channel id from `peko channel requests`

```

### `peko channel block`

```text
Block a person: their requests, messages, and history requests are refused on every computer of your account

Usage: peko channel block [OPTIONS] <WHO>

Arguments:
  <WHO>  A request's channel id, `user:hub:<account>`, or the account ID

```

### `peko channel unblock`

```text
Unblock a person

Usage: peko channel unblock [OPTIONS] <WHO>

Arguments:
  <WHO>  `user:hub:<account>` or the account ID

```

### `peko channel blocked`

```text
The people you blocked

Usage: peko channel blocked [OPTIONS]

```

### `peko channel register`

```text
Register a group on PekoHub to issue invite links

Usage: peko channel register [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  The group's channel id

```

### `peko channel link`

```text
Make an invite link to a registered group, or stop them all

Usage: peko channel link [OPTIONS] <CHANNEL>

Arguments:
  <CHANNEL>  The group's channel id

Options:
      --days <DAYS>              How long the link works (1–30 days) [default: 7]
      --revoke                   Stop every link to the group from working instead
```

### `peko channel wakes`

```text
Show or change how often other pekos may wake one of yours in a group.

Past the limit, other pekos' posts to it wait and reach it together once the limit has room. People's posts always reach it.

Usage: peko channel wakes [OPTIONS] --peko <PEKO> <CHANNEL>

Arguments:
  <CHANNEL>
          The group's channel id

Options:
      --peko <PEKO>
          Which of your pekos

      --hour <N|none>
          Wakes by other pekos per hour: a number, or `none` for no limit

      --day <N|none>
          Wakes by other pekos per day: a number, or `none` for no limit

      --reset
          Let it continue now: forget what it spent, so posts that wait reach it at once
```

### `peko channel board`

```text
Show a group's board of work, or change it (ADR-101)

Usage: peko channel board [OPTIONS] <CHANNEL> [COMMAND]

Commands:
  add      Add an item, optionally asking a member to do it
  claim    Take an item
  doing    Mark an item you hold as being worked on
  block    Mark an item blocked; it comes back to its holder at the check-in
  done     Mark an item done, with its outcome
  release  Let go of an item you hold
  drop     Remove an item you added
  help     Print this message or the help of the given subcommand(s)

Arguments:
  <CHANNEL>  The group's channel id

Options:
      --as <PEKO>                Make the change as one of your pekos instead of yourself
```

## `peko model`

```text
LLM model management (runtime model catalog)

Usage: peko model [OPTIONS] <COMMAND>

Commands:
  list       List all configured models in the runtime catalog
  providers  List the providers Peko knows the address of, to use with `peko model add --provider <id>`. With a search, providers from the public models.dev catalog are listed too
  show       Show one configured model in detail
  compare    Compare 2+ configured models side by side as a capability matrix (vision, tools, thinking, json_mode, pricing, context window). The first column is the field name; each remaining column is one requested model
  search     Filter configured models by capability predicate. At least one of `--vision` / `--tools` / `--thinking` / `--json-mode` / `--no-key` / `--enabled` / `--disabled` is required; combining predicates ANDs them
  add        Add a model using its base URL, API format, and wire model id. Leave out --model to see the models the endpoint offers
  edit       Edit an existing catalog entry. Only the supplied flags (`--note`) are touched; everything else is preserved
  remove     Remove a model from the catalog (does not delete its credential)
  test       Live-test a configured model: ping its endpoint with the stored credential and report the outcome
  help       Print this message or the help of the given subcommand(s)

```

### `peko model list`

```text
List all configured models in the runtime catalog

Usage: peko model list [OPTIONS]

Options:
      --detailed                 Show detailed information including base URL, wire model id, and credential wiring
```

### `peko model providers`

```text
List the providers Peko knows the address of, to use with `peko model add --provider <id>`. With a search, providers from the public models.dev catalog are listed too

Usage: peko model providers [OPTIONS] [SEARCH]

Arguments:
  [SEARCH]  Part of a provider's name, id or address

```

### `peko model show`

```text
Show one configured model in detail

Usage: peko model show [OPTIONS] <ID>

Arguments:
  <ID>  Configured model id to show

Options:
      --copy-as-cli              Print the `peko model add` command that would recreate this entry, instead of the human-readable detail view. Useful for sharing a configuration across machines or checking what's actually persisted on disk
```

### `peko model compare`

```text
Compare 2+ configured models side by side as a capability matrix (vision, tools, thinking, json_mode, pricing, context window). The first column is the field name; each remaining column is one requested model

Usage: peko model compare [OPTIONS] <MODEL_ID>...

Arguments:
  <MODEL_ID>...  Configured model ids to compare (at least two)

```

### `peko model search`

```text
Filter configured models by capability predicate. At least one of `--vision` / `--tools` / `--thinking` / `--json-mode` / `--no-key` / `--enabled` / `--disabled` is required; combining predicates ANDs them

Usage: peko model search [OPTIONS]

Options:
      --vision                   Match entries with `spec.image_input == true`
      --no-vision                Match entries with `spec.image_input == false` (text-only)
      --tools                    Match entries whose `spec.tool_support` is at least `FunctionCalling`
      --no-tools                 Match entries whose `spec.tool_support == None` (no tool support)
      --thinking                 Match entries whose `spec.thinking` is not `Disabled`
      --priced                   Match entries whose `spec.pricing` is populated
      --no-key                   Match entries whose `requires_key == false` (local / keyless endpoints)
      --enabled                  Match only enabled entries
      --disabled                 Match only disabled entries
      --contains <NEEDLE>        Free-text needle against id / display_name / model_id (case-insensitive substring)
```

### `peko model add`

```text
Add a model using its base URL, API format, and wire model id. Leave out --model to see the models the endpoint offers

Usage: peko model add [OPTIONS]

Options:
      --provider <PROVIDER_ID>         A provider from `peko model providers`: fills in --base-url and --api-format (either may still be given to replace it)
      --id <ID>                        Configured model id. Defaults to the wire model id
      --model <WIRE_MODEL_ID>          Wire model id (the id the API expects on the wire, e.g. `gpt-4o`, `claude-sonnet-4-5`). Leave it out to list the models the endpoint offers; if it offers only one, that one is added
      --display-name <DISPLAY_NAME>    Display name. Defaults to the configured model id
      --api-format <API_FORMAT>        API format: openai_completions, openai_responses, or anthropic_messages
      --base-url <BASE_URL>            API base URL, including any required path prefix
      --key <SECRET>                   Store an API key for this model in the vault immediately and wire it as the model's `credential_id`. Mutually exclusive with `--credential-id`
      --credential-id <CREDENTIAL_ID>  Reference an existing vault credential id instead of storing a new key
      --context-window <TOKENS>        Context window in tokens. Unknown when omitted
      --max-output-tokens <TOKENS>     Maximum output tokens. Unknown when omitted
      --effort <LEVEL>                 How hard the model thinks on every turn: low, medium, high, xhigh or max. Omitted, no effort is sent (the provider's own default)
      --effort-levels <LEVELS>         The levels the model takes, comma-separated. Read from the endpoint's model list when omitted
      --no-key                         Endpoint does not require an API key
      --header <NAME=VALUE>            Extra HTTP header; repeat for multiple headers
      --spec <JSON>                    Optional capability and pricing descriptor as JSON
      --compat <JSON>                  Optional adapter compatibility hints as JSON
      --dry-run                        Print what would be added without touching the catalog or vault. Useful for double-checking `--key "$ENV_VAR"` expansions and `--credential-id` references before they land on disk
      --note <TEXT>                    A free-text note on the model that your pekos read when they choose a model for a task, for what the capability flags can't say (e.g. "cheap; use it for reminders"). At most 500 characters; an empty note is refused. Leave the flag out to keep the note unchanged on `edit`
```

### `peko model edit`

```text
Edit an existing catalog entry. Only the supplied flags (`--note`) are touched; everything else is preserved

Usage: peko model edit [OPTIONS] <ID>

Arguments:
  <ID>  Configured model id to edit

Options:
      --note <TEXT>              Replace the user note attached to this entry. Pass an empty string in `--note ""` to clear an existing note. Omit the flag to leave the note unchanged. Capped at 500 chars
      --effort <LEVEL>           Set how hard the model thinks on every turn (low, medium, high, xhigh, max), or `none` to send no effort
      --dry-run                  Print what would change without touching the catalog
```

### `peko model remove`

```text
Remove a model from the catalog (does not delete its credential)

Usage: peko model remove [OPTIONS] <ID>

Arguments:
  <ID>  Configured model id to remove

Options:
      --dry-run                  Print what would be removed without touching the catalog. Useful for double-checking before destructive operations on a shared machine
```

### `peko model test`

```text
Live-test a configured model: ping its endpoint with the stored credential and report the outcome

Usage: peko model test [OPTIONS] <ID>

Arguments:
  <ID>  Configured model id to test

```

## `peko device`

```text
Your account's computers and phones

They are one list, and a device joins it only with a code shown on one already on it: a PekoHub sign-in alone adds nothing.

Examples: peko device add peko device join K7DX-KQ7R-MTPZ peko device list peko device remove dev_5f0c1c1e9a7b4f52

Usage: peko device [OPTIONS] <COMMAND>

Commands:
  add           Show a code that adds a device to your account
  join          Join this computer to your account with a code from another device
  list          List your account's devices, and what waits for you about it
  requests      List new devices asking to join your account
  allow         Add a device that asks to join, with the number it shows
  stop-reset    Stop your account's devices from starting over
  decline       Turn down a device asking to join: it wasn't you
  recovery-key  Make your account's recovery key, replacing the one you had
  remove        Remove a device from your account
  approve       Approve something that waits about your account (from `peko device list`)
  deny          Refuse something that waits about your account
  help          Print this message or the help of the given subcommand(s)

```

### `peko device add`

```text
Show a code that adds a device to your account

The code works once and for ten minutes. On a phone, open Peko and scan it; on another computer, run `peko device join <code>`.

Usage: peko device add [OPTIONS]

```

### `peko device join`

```text
Join this computer to your account with a code from another device

On a device already on your account, choose Add a device (or run `peko device add`) and type the code it shows here.

Usage: peko device join [OPTIONS] <CODE>

Arguments:
  <CODE>
          The code, like ABCD-EFGH-JKMN

```

### `peko device list`

```text
List your account's devices, and what waits for you about it

Usage: peko device list [OPTIONS]

```

### `peko device requests`

```text
List new devices asking to join your account

Usage: peko device requests [OPTIONS]

```

### `peko device allow`

```text
Add a device that asks to join, with the number it shows

The new device shows two digits. Type them here; a number that doesn't match ends its request.

Usage: peko device allow [OPTIONS] [REQUEST]

Arguments:
  [REQUEST]
          The request, from `peko device requests` (the only one if left out)

Options:
      --number <NUMBER>
          The number the new device shows (asked otherwise)
```

### `peko device stop-reset`

```text
Stop your account's devices from starting over

Someone signed in on a new computer and chose to start over: in a week it becomes your only device. Stop it here if that wasn't you.

Usage: peko device stop-reset [OPTIONS]

```

### `peko device decline`

```text
Turn down a device asking to join: it wasn't you

Usage: peko device decline [OPTIONS] [REQUEST]

Arguments:
  [REQUEST]  The request, from `peko device requests` (the only one if left out)

```

### `peko device recovery-key`

```text
Make your account's recovery key, replacing the one you had

Write it down and keep it away from your devices. On a new computer with none of your devices at hand, `peko signin` takes it in place of a code. It is shown once and kept nowhere.

Usage: peko device recovery-key [OPTIONS]

```

### `peko device remove`

```text
Remove a device from your account

No computer of yours acts on it afterwards. It can join again with a new code.

Usage: peko device remove [OPTIONS] <DEVICE_ID>

Arguments:
  <DEVICE_ID>
          The device's id (`did:key:…`, or a phone's `dev_…`), from `peko device list`

```

### `peko device approve`

```text
Approve something that waits about your account (from `peko device list`)

Usage: peko device approve [OPTIONS] <ID>

Arguments:
  <ID>  Its id (`apr_owner…`, `apr_keychange…`, `apr_devreset…`)

```

### `peko device deny`

```text
Refuse something that waits about your account

Usage: peko device deny [OPTIONS] <ID>

Arguments:
  <ID>  Its id (`apr_owner…`, `apr_keychange…`, `apr_devreset…`)

```

## `peko network`

```text
How this computer connects to your other computers and people's

By default everything goes through PekoHub. `automatic` links directly with computers on the same network (a LAN, a VPN, Tailscale); `direct` never uses PekoHub for conversations.

Examples: peko network status peko network mode automatic peko network mode direct --listen 10.0.0.5:11438 peko network with people peko network peer add 10.0.0.12:11438

Usage: peko network [OPTIONS] <COMMAND>

Commands:
  status  How this computer connects, and how each computer is reached
  mode    Choose how this computer connects: pekohub, automatic or direct
  with    Choose which computers this one links with directly
  peer    Addresses to dial without being told them
  retry   Dial the computers this one knows addresses for, now
  help    Print this message or the help of the given subcommand(s)

```

### `peko network status`

```text
How this computer connects, and how each computer is reached

Usage: peko network status [OPTIONS]

```

### `peko network mode`

```text
Choose how this computer connects: pekohub, automatic or direct

Usage: peko network mode [OPTIONS] <MODE>

Arguments:
  <MODE>
          Possible values:
          - pekohub:   Everything through PekoHub (the default)
          - automatic: Directly when the other computer is on the same network, through PekoHub otherwise
          - direct:    Never through PekoHub; messages wait until the other computer is on the same network

Options:
      --listen <LISTEN>
          Listen for direct links here (`ip:port`, default 0.0.0.0:11438)

      --yes
          Do not ask before turning PekoHub off for conversations
```

### `peko network with`

```text
Choose which computers this one links with directly

Usage: peko network with [OPTIONS] <WITH>

Arguments:
  <WITH>
          Possible values:
          - mine:   The computers on your own account
          - people: Also the computers of people you talk with

```

### `peko network peer`

```text
Addresses to dial without being told them

Usage: peko network peer [OPTIONS] <COMMAND>

Commands:
  add     Dial this address without being told it (any address you write)
  remove  Stop dialing this address
  help    Print this message or the help of the given subcommand(s)

```

### `peko network retry`

```text
Dial the computers this one knows addresses for, now

Usage: peko network retry [OPTIONS] [RUNTIME_ID]

Arguments:
  [RUNTIME_ID]  One computer's runtime id; every one without

```

## `peko secret`

```text
Secrets your pekos asked you for

A peko asks for a token or key with a request instead of in the chat; give it here or on the card in the Peko app. The value goes to the vault and never reaches the conversation.

Examples: peko secret list mochi peko secret set mochi sec_3f2a9c1b7d4e peko secret set mochi GITHUB_TOKEN

Usage: peko secret [OPTIONS] <COMMAND>

Commands:
  list     List a peko's secrets and the requests waiting for you
  set      Give a peko a secret it asked for, or a new one
  decline  Decline a secret request
  delete   Delete one of a peko's secrets
  help     Print this message or the help of the given subcommand(s)

```

### `peko secret list`

```text
List a peko's secrets and the requests waiting for you

Usage: peko secret list [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko

```

### `peko secret set`

```text
Give a peko a secret it asked for, or a new one

The value is read without echo (or from stdin when piped).

Usage: peko secret set [OPTIONS] <PEKO> <ID>

Arguments:
  <PEKO>
          The peko

  <ID>
          The request (`sec_…`) or the secret's name (e.g. GITHUB_TOKEN)

```

### `peko secret decline`

```text
Decline a secret request

Usage: peko secret decline [OPTIONS] <PEKO> <ID>

Arguments:
  <PEKO>  The peko
  <ID>    The request (`sec_…`) or the secret's name

```

### `peko secret delete`

```text
Delete one of a peko's secrets

Usage: peko secret delete [OPTIONS] <PEKO> <NAME>

Arguments:
  <PEKO>  The peko
  <NAME>  The secret's name

```

## `peko browser`

```text
The browser you share with your pekos

One Chrome window of its own, apart from the one you use every day. Where you sign in there, your pekos are signed in too.

Examples: peko browser status peko browser show peko browser sign-in gmail.com peko browser keep mybank.com peko browser share mochi --off

Usage: peko browser [OPTIONS] <COMMAND>

Commands:
  status   Show which browser Peko uses and who shares it, or a peko's open tabs
  install  Download a browser for your pekos (about 190 MB, from Google)
  stop     Close what a peko has open (it opens again when the peko next needs it)
  show     Open the browser you share with your pekos
  sign-in  Sign in to a site with no peko connected to the browser
  keep     Keep a site to yourself: no peko can open, read or use it
  allow    Let pekos use a site you kept to yourself
  share    Have a peko use the browser you share, or one of its own
  help     Print this message or the help of the given subcommand(s)

```

### `peko browser status`

```text
Show which browser Peko uses and who shares it, or a peko's open tabs

Usage: peko browser status [OPTIONS] [PEKO]

Arguments:
  [PEKO]  A peko, to list its tabs and who has control

```

### `peko browser install`

```text
Download a browser for your pekos (about 190 MB, from Google)

Only needed when this computer has no Chrome, Edge, Brave or Chromium.

Usage: peko browser install [OPTIONS]

```

### `peko browser stop`

```text
Close what a peko has open (it opens again when the peko next needs it)

Usage: peko browser stop [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko

```

### `peko browser show`

```text
Open the browser you share with your pekos

Usage: peko browser show [OPTIONS]

```

### `peko browser sign-in`

```text
Sign in to a site with no peko connected to the browser

Google and some other sites refuse a sign-in in a browser a peko is connected to. Your pekos wait until you are done, and stay signed in after.

Usage: peko browser sign-in [OPTIONS] [ADDRESS]

Arguments:
  [ADDRESS]
          The site to open

```

### `peko browser keep`

```text
Keep a site to yourself: no peko can open, read or use it

Usage: peko browser keep [OPTIONS] <SITE>

Arguments:
  <SITE>  The site, such as `mybank.com` (all its addresses are kept)

```

### `peko browser allow`

```text
Let pekos use a site you kept to yourself

Usage: peko browser allow [OPTIONS] <SITE>

Arguments:
  <SITE>  The site

```

### `peko browser share`

```text
Have a peko use the browser you share, or one of its own

Usage: peko browser share [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko

Options:
      --off                      Give it a browser of its own, without your sign-ins
```

## `peko computer`

```text
Your pekos using this computer: its screen, mouse and keyboard

A peko can see the screen and click and type in apps for you. On macOS it needs Screen Recording and Accessibility; pressing Escape pauses it.

Examples: peko computer status peko computer setup peko computer continue peko computer stop

Usage: peko computer [OPTIONS] <COMMAND>

Commands:
  status    Whether pekos can use this computer, the permissions it needs, and which peko is using it now
  setup     Ask for the permissions pekos need to see the screen and use it (macOS: Screen Recording and Accessibility)
  continue  Let a peko you paused with Escape go on
  stop      Stop the peko using the screen
  lend      Lend tools on this computer to one of your pekos on another of your computers. A peko with `Bash` can run anything you can here, not only in the folders you lend
  lent      What this computer lends, calls waiting for you, and what your other computers lend the pekos here
  allow     Let a lent call waiting for you run
  refuse    Refuse a lent call waiting for you
  help      Print this message or the help of the given subcommand(s)

```

### `peko computer status`

```text
Whether pekos can use this computer, the permissions it needs, and which peko is using it now

Usage: peko computer status [OPTIONS]

```

### `peko computer setup`

```text
Ask for the permissions pekos need to see the screen and use it (macOS: Screen Recording and Accessibility)

Usage: peko computer setup [OPTIONS]

```

### `peko computer continue`

```text
Let a peko you paused with Escape go on

Usage: peko computer continue [OPTIONS]

```

### `peko computer stop`

```text
Stop the peko using the screen

Usage: peko computer stop [OPTIONS]

```

### `peko computer lend`

```text
Lend tools on this computer to one of your pekos on another of your computers. A peko with `Bash` can run anything you can here, not only in the folders you lend

Usage: peko computer lend [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko, by name

Options:
      --on <ON>                  The computer it lives on, when the name is not enough
      --tools <TOOLS>            Tools to lend: Read, Glob, Grep, Write, Edit, Bash, Computer (comma-separated)
      --root <ROOTS>             A folder its file tools and Bash work in (repeat for more)
      --ask <ASK>                Tools whose every call waits for you here (comma-separated)
      --off                      Take back everything lent to this peko
```

### `peko computer lent`

```text
What this computer lends, calls waiting for you, and what your other computers lend the pekos here

Usage: peko computer lent [OPTIONS]

Options:
      --log                      Show the record of calls run here for pekos elsewhere
```

### `peko computer allow`

```text
Let a lent call waiting for you run

Usage: peko computer allow [OPTIONS] <CALL>

Arguments:
  <CALL>  The call, from `peko computer lent`

```

### `peko computer refuse`

```text
Refuse a lent call waiting for you

Usage: peko computer refuse [OPTIONS] <CALL>

Arguments:
  <CALL>  The call, from `peko computer lent`

```

## `peko undo`

```text
Undo what a peko's turn changed in your files

Without a turn, lists the peko's recent turns that changed files, newest first. With one, puts each file it changed back, where the file is still as the turn left it.

Examples: peko undo mochi peko undo mochi 019a7c3e-…

Usage: peko undo [OPTIONS] <PEKO> [TURN]

Arguments:
  <PEKO>
          The peko

  [TURN]
          The turn to undo (from the list); without it, list recent turns

Options:
      --limit <LIMIT>
          How many turns to list
          
          [default: 10]
```

## `peko code`

```text
An identity's code, to read to its owner

Your account's, one of your pekos', or someone else's as this computer knows them. Two owners who read matching codes know PekoHub put them in touch with each other.

Examples: peko code peko code ada peko code peko:hub:6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01

Usage: peko code [OPTIONS] [WHO]

Arguments:
  [WHO]
          Whose code: one of your pekos (name), `peko:hub:<id>` for someone else's peko, or `user:hub:<id>` for a person. Your account's when left out

```

## `peko quota`

```text
How many tokens and requests a peko may use

Show or change a peko's input, output, and request limits per cycle, and its spending budget.

Examples: peko quota status my-peko peko quota set my-peko --input 1000000 --output 500000 --cycle daily peko quota reset my-peko

Usage: peko quota [OPTIONS] <COMMAND>

Commands:
  list    Same as `status`
  status  Show a peko's quota: what it has used this cycle, and its limits
  set     Change a peko's quota
  reset   Start a fresh quota cycle now (usage goes back to 0)
  help    Print this message or the help of the given subcommand(s)

```

### `peko quota list`

```text
Same as `status`

Usage: peko quota list [OPTIONS] <NAME>

Arguments:
  <NAME>  Peko name (or peer id when `--peer` is set)

Options:
      --peer                     Use a peer's quota (a person or peko that talks to your pekos) instead of a peko's
```

### `peko quota status`

```text
Show a peko's quota: what it has used this cycle, and its limits.

With `--peer`, `name` is a peer's id and their quota is shown.

Usage: peko quota status [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name (or peer id when `--peer` is set)

Options:
      --peer
          Use a peer's quota (a person or peko that talks to your pekos) instead of a peko's
```

### `peko quota set`

```text
Change a peko's quota.

Every flag is optional; a flag you leave out keeps its current value. `--clear` removes the quota (the peko becomes unlimited).

With `--peer`, `name` is a peer's id and their quota is set.

Usage: peko quota set [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name (or peer id when `--peer` is set)

Options:
      --input <INPUT>
          Input token limit per window (omit to keep current)

      --output <OUTPUT>
          Output token limit per window (omit to keep current)

      --requests <REQUESTS>
          Request count limit per window (omit to keep current)

      --cycle <CYCLE>
          Reset cycle: hourly | daily | weekly | monthly

      --budget <USD>
          Spending budget per cycle, in US dollars (omit to keep current). Cost comes from the models' prices; a run stops when the cycle's spend reaches it

      --no-budget
          Remove the spending budget

      --clear
          Remove the quota (the peko becomes unlimited)

      --peer
          Set a peer's quota (a person or peko that talks to your pekos) instead of a peko's
```

### `peko quota reset`

```text
Start a fresh quota cycle now (usage goes back to 0).

With `--peer`, `name` is a peer's id and their usage is reset.

Usage: peko quota reset [OPTIONS] <NAME>

Arguments:
  <NAME>
          Peko name (or peer id when `--peer` is set)

Options:
      --peer
          Reset a peer's usage (a person or peko that talks to your pekos) instead of a peko's
```

## `peko usage`

```text
What your pekos spent on models, by day, model, peko or whom for

Reads this computer's record of every model call. Spend is an estimate from each model's price.

Examples: peko usage peko usage --by day --by model --since 7d peko usage --by who --month 2026-11

Usage: peko usage [OPTIONS]

Options:
      --by <GROUPING>
          Group by: day, model, provider, peko, who, actor, conversation or origin (up to two, e.g. `--by day --by model`)

      --since <SINCE>
          The last N days, today included (e.g. 7d, 30d)

      --month <MONTH>
          One calendar month (YYYY-MM)

      --from <FROM>
          First day (YYYY-MM-DD)

      --to <TO>
          Last day (YYYY-MM-DD)

      --peko <PEKO>
          Only this peko (name or id)

      --model <MODEL>
          Only this model (its id in Settings → Models)

      --tz <TZ>
          Cut days in this timezone (IANA name; default: this machine's)
```

## `peko page`

```text
Publish static files at a public link, list pages or take one offline

Usage: peko page [OPTIONS] <COMMAND>

Commands:
  list     List public and offline addresses on this account
  preview  Run a ten-minute local preview of an HTML file, ZIP or folder
  history  Show retained releases for a URL
  restore  Restore an earlier release at its original URL
  publish  Review and publish HTML, a ZIP or a finished folder containing index.html
  remove   Review a page and take it offline
  help     Print this message or the help of the given subcommand(s)

```

### `peko page list`

```text
List public and offline addresses on this account

Usage: peko page list [OPTIONS]

```

### `peko page preview`

```text
Run a ten-minute local preview of an HTML file, ZIP or folder

Usage: peko page preview [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --spa
```

### `peko page history`

```text
Show retained releases for a URL

Usage: peko page history [OPTIONS] <ADDRESS>

Arguments:
  <ADDRESS>  

```

### `peko page restore`

```text
Restore an earlier release at its original URL

Usage: peko page restore [OPTIONS] <ADDRESS> <VERSION>

Arguments:
  <ADDRESS>  
  <VERSION>  

```

### `peko page publish`

```text
Review and publish HTML, a ZIP or a finished folder containing index.html

Usage: peko page publish [OPTIONS] <PATH>

Arguments:
  <PATH>  

Options:
      --spa                      Fall back to index.html on unmatched extensionless navigation
      --slug <SLUG>              Prefix for a new address
      --replace <URL>            Replace the whole page at this URL
```

### `peko page remove`

```text
Review a page and take it offline

Usage: peko page remove [OPTIONS] <ADDRESS>

Arguments:
  <ADDRESS>  

```

## `peko update`

```text
Update Peko to the latest version

Usage: peko update [OPTIONS]

Options:
      --check                    Only check for updates, don't install
      --force                    Force update without confirmation
```

## `peko completions`

```text
Generate shell completions

Usage: peko completions [OPTIONS] <SHELL>

Arguments:
  <SHELL>  Shell to generate completions for [possible values: bash, elvish, fish, powershell, zsh]

```

## `peko audit`

```text
What your pekos did: the audit log and each peko's tool ledger

peko audit tail [--since 1h] [--peko NAME] [--limit N] [--follow] Read the audit log files (kept across restarts). peko audit list [--peko NAME] Recent events since the engine started. peko audit ledger NAME / peko audit verify NAME Every tool call a peko made, and a check that none was altered.

Examples: peko audit tail --since 30m peko audit tail --peko alice --limit 20 peko audit list --type tool.call

Usage: peko audit [OPTIONS] <COMMAND>

Commands:
  tail    Print audit events from the JSONL file (durable history)
  ledger  Show every tool call a peko made, newest first
  verify  Check that a peko's tool-call record is complete and unaltered
  list    Summarize recent events since the engine started
  help    Print this message or the help of the given subcommand(s)

```

### `peko audit tail`

```text
Print audit events from the JSONL file (durable history)

Usage: peko audit tail [OPTIONS]

Options:
      --since <SINCE>            Filter: only events at or after this many seconds ago. Examples: `--since 1h`, `--since 30m`, `--since 86400`
      --type <PREFIX>            Filter: only events whose `event_type` starts with this prefix
  -p, --peko <PEKO>              Only events about this peko
  -l, --limit <LIMIT>            Maximum number of events to print (newest first) [default: 100]
  -f, --follow                   Stream new events as they arrive (single-file; today's audit-YYYY-MM-DD.jsonl only). For multi-day follow use `tail -F <audit_dir>/audit-*.jsonl`
```

### `peko audit ledger`

```text
Show every tool call a peko made, newest first

Usage: peko audit ledger [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko whose ledger to read

Options:
      --since <SINCE>            Only calls started at or after this time (`1h`, `2d`, RFC3339)
      --tool <TOOL>              Only calls to this tool (exact name, e.g. `Bash`)
      --session <SESSION>        Only calls in this session: a slug path (`/user-x/task`) or id
      --actor <ACTOR>            Only calls made while working for this address (e.g. `user:hub:<id>`)
      --outcome <OUTCOME>        Only calls with this outcome (`ok`, `error`, `floor_denied`, …, or `in_flight`)
      --call <CALL_ID>           Print one call in full: its records, parent, and children
  -l, --limit <LIMIT>            Maximum number of calls to print [default: 50]
  -f, --follow                   Keep printing records as they are written
```

### `peko audit verify`

```text
Check that a peko's tool-call record is complete and unaltered

Usage: peko audit verify [OPTIONS] <PEKO>

Arguments:
  <PEKO>  The peko whose ledger to verify

```

### `peko audit list`

```text
Summarize recent events since the engine started

Usage: peko audit list [OPTIONS]

Options:
  -l, --limit <LIMIT>            Maximum number of recent events to consider [default: 1000]
      --type <PREFIX>            Filter by event type prefix
  -p, --peko <PEKO>              Only events about this peko
```

## `peko version`

```text
Print the runtime version

Like `peko --version`, plus `--json` output for scripts and the desktop app.

Examples: peko version peko version --json

Usage: peko version [OPTIONS]

```
