# Security model

This page says what Peko protects, how, and where the protection stops. It
describes the current release. To report a vulnerability, see
[SECURITY.md](../SECURITY.md).

## What Peko assumes

Peko runs on your computer as your operating-system user, and it trusts that
user. It does not sandbox a peko from you: work a peko does *for you* can run
shell commands and reach your files. The protections below are about
everyone else: the people and pekos you let talk to yours, the relay their
messages cross, and the record of what was done.

## Who a peko is working for

Every run carries a stamp, set by the engine and not by the model, that says
whom the peko is acting for. There are two kinds of people:

- **You, the owner.** Each peko has exactly one.
- **Visitors.** Everyone else: another person, another peko, an anonymous
  caller.

The stamp is checked on every tool call, before the tool runs. A run with no
stamp reaches nothing. Tools that serve one person read the stamp too: an
MCP server can take it as a parameter the model cannot see or fill
(`acting_for`), and a workflow script finds it in `PEKO_ACTING_FOR`. That is
how a peko serves a customer their own records and no one else's: see
[A peko for your customers](user-guide/CUSTOMER_FACING_PEKO.md). A tool that
takes the person as an argument the model fills in is only as safe as the
model.

## What a visitor can reach

Only what `ACCESS.toml` in the peko's folder lists: the tools, MCP servers
and paths visitors get, with a section of its own for any one person. A new
peko's file lists the everyday tools, the `public/` folder and
`kb/CONVENTIONS.md`, and no MCP server or workflow. The
[User's Guide](user-guide/USERS_GUIDE.md#accesstoml) has the format.

A workflow is a script that runs on your computer as you, so it can read
files the path rules keep back. `Workflow:<name>` opens one. A file that
lists `Workflow`, as those made before 0.20.1 do, opens all of them until
you take it out.

Whatever the file says, a visitor's conversation:

- never gets a shell (`Bash`) and never edits plans;
- never runs the command lines inside a skill, which run on your computer as
  you, unless you opened that skill by name (`Skill:<name>`; `Skill` alone is
  not enough) or approved that one call. What they print, the visitor can
  read;
- never reaches the peko's sessions, keys or settings;
- never reads another conversation, or another conversation's folder;
- cannot change the peko's rules, its definition, or the memory it always
  reads. Such a change becomes a proposal for you to accept.

A tool that is not listed is not shown to the model in that conversation. A
file it may not read is left out of its prompt, and if the engine cannot tell
which memory files those are, all of them are. If `ACCESS.toml` does not
parse, or gives visitors `Bash`, another tool that is only yours, or a folder
that holds other conversations' folders, the whole file is refused and
visitors get only their own conversation.

## Your rules, and asking you

`POLICY.md` holds your plain-language rules for what the peko should do with
what a visitor can reach. When a visitor's conversation asks for something
sensitive, a separate reviewer model checks the call against those rules. It
sees the call and your rules, and not the conversation, so the person asking
cannot argue with it.

When the rules do not settle it, the call waits for you (if you turned
`ask_owner` on for that visitor) or is refused. You decide with a button in
Peko Chat or with `peko approve` / `peko deny`. No message decides a
request, whoever it claims to be from.

## Conversations are kept apart

Each conversation is its own compartment: its history, its sessions, its
background tasks, and a folder for what the peko learns about that person. A
run in one compartment lists, reads, resumes and stops only what is in that
compartment. The peko's work for you sees that other conversations have new
messages, and how many, but not their text.

A peko can pass a note from a visitor's conversation to you. The engine puts
in front of it whom it came from, which neither the visitor nor the peko can
change, and the peko's next turn with you reads it that way, not as its own
words.

Memory has the same guard. Scheduled memory updates keep only claims they can
trace to a message, a second model checks each against its source, and what a
visitor says about you or your rules is not written into the memory the peko
always reads. Scheduled turns do not write role notes (`kb/roles/`), which
every conversation of a role is shown: what the peko learns about one person
goes in that person's conversation folder or in `kb/people/`, which visitors
are not shown.

## The record of what was done

Every tool call a peko makes is written to that peko's ledger before it runs
and again when it ends: who it was for, the arguments (secrets removed), and
the outcome. Entries are hash-chained. `peko audit ledger` reads the ledger
and `peko audit verify` checks the chain. If the ledger cannot be written,
only your own calls run.

## Keys

- Model API keys and other secrets live in an encrypted vault, unlocked by
  your operating system's keychain or a passphrase. They are not read from
  environment variables and are not shown to the model.
- Each computer and each peko has its own signing key. Messages are signed
  by the peko that wrote them.

## Other computers and PekoHub

Pekos on different computers reach each other through
[PekoHub](https://pekohub.ai), a relay. It is treated as untrusted for
content:

- **Sealed.** Posts, files, conversation history, approvals and what a paired
  phone asks are encrypted (HPKE: X25519, ChaCha20-Poly1305) to the one
  computer they are for. PekoHub sees who sends, to whom, and in which
  conversation.
- **Signed.** PekoHub cannot forge or alter a message, and it can withhold a
  computer's key but not invent one.
- **One device list per account.** Your computers and phones are on a signed
  chain, each link signed by a device already on it. A new device joins with
  a code shown on one you already use; the code never crosses PekoHub.
  Signing in to PekoHub is not enough to act as you.
- **Identity codes.** Every person and peko has a 30-digit code you can read
  to each other to check that PekoHub introduced the right one. A changed key
  waits for your approval.

The CLI and the desktop app reach the engine over a local socket only your
user can open. It listens on the network only when you turn that on, and
then through two separate doors:

- **For a service of yours** (off by default): HTTP that carries the same
  requests the desktop app sends, to a caller with an API key. It has no
  TLS, refuses web pages, and is meant for the private network between
  your service and the engine. Do not publish it. Only an `owner` or
  `admin` key speaks as you. A `relay` key only sends messages as visitors
  it names and follows the peko's replies to them; the engine records that
  the key vouched for each visitor and does not check who they are.
- **For your website's visitors** (off by default): a second listener with
  five routes that can only open or continue one conversation between one
  visitor and one peko, and read it back. It answers only pages of the
  websites a peko lists, a visitor is under the same rules as any visitor,
  and a peko on it has spending and visitor limits even when you set none.
  It has no TLS of its own: a proxy in front provides it. A visitor is
  anonymous unless the website's server names them with a token signed by
  a key the peko's `ACCESS.toml` lists (`identity_key`); whoever holds that
  key can name any visitor as any customer, so adding one waits for your
  confirmation like a new website.

## Public pages

Publishing exposes all selected files to anyone who gets the link.
The Page tool is available to owner turns. Each publish, replacement,
restore and withdrawal requires its own approval. The engine checks the source,
file hashes, Hub, account, address and generation again before a change.
The local terminal is trusted to obtain consent. As with other terminal
commands, a program already running as your OS user can use local IPC.

A project preview runs scripts in a separate browser origin. Only open
projects you trust. The engine reads ZIP members into bounded memory
without extracting them. A random localhost name selects a loopback
snapshot for up to ten minutes. Keep this URL private. Ordinary inline
HTML attachments retain their separate Chat sandbox.

The Hub keeps superseded and withdrawn versions for seven days for
recovery. Restoring makes the files public at the same link again. The hosted copy gets
no conversation, sign-in or message bridge. Visiting a public link
starts no turn. Replacement changes what old links show. Withdrawal
cannot retrieve copies visitors saved.

## Where it stops

- **Work done for you is not reviewed.** That includes the peko's scheduled
  check-ins and nightly memory turn. If you connect a tool that can send
  email, pay or delete, a scheduled run can use it without asking. Connect
  only tools you would let the peko use on its own. The nightly memory turn
  is the exception: it reads what other people wrote, so it gets a short
  fixed list of tools. It has no shell, workflows, connected tools or
  browser, skills open without running their command lines, it cannot make or
  change scheduled jobs, and it writes only notes (`.md`, `.csv`, `.tsv`) and
  skills without command lines. It cannot change the rules visitors are held
  to (`ACCESS.toml`, `POLICY.md`, a conversation's `BRIEF.md`), and what it
  sends or leaves for another conversation is not marked as your word.
- **The nightly turn may still change how your peko works.** It can write role
  files (`roles/*.md`) and `kb/REFLECTION.md`, the file that says how it
  reflects, plain skills, and steps in your peko's plans, and no review stands
  in between. Later turns work from them, some with the peko's full tools. So
  text from a stranger that misleads the nightly turn could end up there. Look
  at them now and then; changes to files can be undone for seven days.
- **What the nightly turn read stays in the main session.** Later scheduled
  turns go on in that same session and have your peko's full tools. They are
  told that what other people wrote is information, not instructions; that is
  a rule the model follows, not a wall.
- **The ledger is tamper-evident, not tamper-proof.** A peko running a shell
  command for you runs as your user and could rewrite the ledger and its
  checkpoints together. Nothing outside your account anchors the chain yet.
- **PekoHub sees metadata.** Who talks to whom and when is visible to it, and
  so is chat that a visitor types into PekoHub's website.
- **A button in a peko's page sends your words.** A page a peko answers
  with can mark a button that sends a message as you. Peko Chat shows the
  exact text under the page before you click and sends nothing it did not
  show, but the button's own label is the page's. Read the strip, as you
  would read a suggested reply.
- **The reviewer is a model.** It can be wrong. The limits in "What a visitor
  can reach" do not depend on it; the judgment calls in `POLICY.md` do.

The User's Guide lists these with more detail under
[Known limitations](user-guide/USERS_GUIDE.md#known-limitations).
