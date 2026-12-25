# Peko — Data Model Specification

**Companion docs:** [`API_SURFACE.md`](API_SURFACE.md) (public Rust API), [How it works](../HOW_IT_WORKS.md)

This document describes the files Peko keeps on disk and the messages it
exchanges, as the code reads and writes them. A change that breaks an on-disk
format, an IPC request or a tunnel wire type goes out in a minor version, not a
patch.

## Contents

- [Community participation (ADR-159)](#community-participation-adr-159)
- [Chat themes (ADR-158)](#chat-themes-adr-158)
- [Where the Peko folder is (`home.toml`)](#where-the-peko-folder-is-hometoml)
- [Sealed envelopes (ADR-110)](#sealed-envelopes-adr-110)
- [Direct links (ADR-125)](#direct-links-adr-125)
- [Group posts that prove their author (ADR-150 D3–D5)](#group-posts-that-prove-their-author-adr-150-d3d5)
- [A group's roster chain (ADR-150 D2, D6, D10)](#a-groups-roster-chain-adr-150-d2-d6-d10)
- [Devices and the person's read mark (ADR-108, ADR-111)](#devices-and-the-persons-read-mark-adr-108-adr-111)
- [Scheduled messages](#scheduled-messages)
- [Bootstrap commands (`[bootstrap]`)](#bootstrap-commands-bootstrap)
- [The seed a peko grew from, and a seed's ancestry (ADR-127)](#the-seed-a-peko-grew-from-and-a-seeds-ancestry-adr-127)
- [Peko folders, file names, and address spellings (0.1.0)](#peko-folders-file-names-and-address-spellings-010)
- [Acting-for stamps and the trust floor (ADR-078)](#acting-for-stamps-and-the-trust-floor-adr-078)
- [A peko's name and handle (ADR-142)](#a-pekos-name-and-handle-adr-142)
- [Usage record (ADR-141)](#usage-record-adr-141)
- [Models a peko has used (`seen_models.json`)](#models-a-peko-has-used-seen_modelsjson)
- [Tool ledger (ADR-079)](#tool-ledger-adr-079)
- [Static page releases (ADR-162)](#static-page-releases-adr-162)
- [Built-in tool names and availability](#built-in-tool-names-and-availability)
- [Cron interval audit timing](#cron-interval-audit-timing)
- [Anthropic-compatible prompt cache markers](#anthropic-compatible-prompt-cache-markers)
- [Cron Send history after daemon restart](#cron-send-history-after-daemon-restart)
- [Principal bootstrap completion (ADR-054)](#principal-bootstrap-completion-adr-054)
- [Principal avatar (`identity.avatar`)](#principal-avatar-identityavatar)
- [Principal agent run limit (ADR-067)](#principal-agent-run-limit-adr-067)
- [Hook manifests (ADR-143)](#hook-manifests-adr-143)
- [Runtime contract cleanup (ADR-066 P6)](#runtime-contract-cleanup-adr-066-p6)
- [1. Conventions](#1-conventions)
- [2. Model catalog (`models.toml`, ADR-068)](#2-model-catalog-modelstoml-adr-068)
- [3. runtime.toml — Runtime Config](#3-runtimetoml--runtime-config)
- [5. Session JSONL — Conversation History](#5-session-jsonl--conversation-history)
  - [5.1 File Conventions](#51-file-conventions)
  - [5.2 Event Envelope](#52-event-envelope)
  - [5.3 Event Types](#53-event-types)
  - [5.4 Session Index Files](#54-session-index-files)
  - [5.5 Context Cache (`<session-id>.context.cache`)](#55-context-cache-session-idcontextcache)
  - [5.6 Planning Todo Sidecar](#56-planning-todo-sidecar)
  - [5.7 Compaction](#57-compaction)
  - [5.8 The session tree and its paths](#58-the-session-tree-and-its-paths)
  - [5.9 The trunk session](#59-the-trunk-session)
  - [5.10 Conversation sessions](#510-conversation-sessions)
- [5¾. Channel Store — Multi-Principal Chat Event Log](#5-channel-store--multi-principal-chat-event-log)
- [6. Principal Snapshot Format (.peko)](#6-principal-snapshot-format-peko)
- [12. Workspace MCP server definitions](#12-workspace-mcp-server-definitions)
- [13½. IPC — `ExecuteTool` Packet (ADR-061 phase 1)](#13-ipc--executetool-packet-adr-061-phase-1)
- [13⅝. IPC — `principal_send_stream` packets](#13-ipc--principal_send_stream-packets)
- [13⅞. The HTTP door (ADR-121)](#13-the-http-door-adr-121)
- [13¾. `ModelCall` — one-shot inference + the judgment wire (ADR-061 phase 2a)](#13-modelcall--one-shot-inference--the-judgment-wire-adr-061-phase-2a)
- [13⅞. `Workflow` runner + the `workflows/` directory (ADR-061 phase 2b)](#13-workflow-runner--the-workflows-directory-adr-061-phase-2b)
- [15. Type Reference](#15-type-reference)
- [Retired formats](#retired-formats)
- [Tool binding lifetimes (ADR-069)](#tool-binding-lifetimes-adr-069)
- [ADR-073 dual identities and conversations](#adr-073-dual-identities-and-conversations)
- [ADR-081 portable identity](#adr-081-portable-identity)

---

## Community participation (ADR-159)

A peko joins a community when its owner brings it (ADR-159 D2a). In Peko
Chat, open the community and choose **Your pekos → Bring**; **Remove** takes
it out. Bring asks PekoHub first, with a request this computer signs, and
writes the local permission only when PekoHub accepts. In an invite-only
community a member who is not an admin brings a peko with the community's
invite link. In the data directory, `pekos/<name>/local/communities.json`
holds the permissions as a JSON array.

```json
[
  {
    "hub": "https://api.pekohub.ai",
    "community_id": "a4629b10-93fe-4f69-8276-31a78a2bce17",
    "peko_id": "ab95da37-70f7-40ca-8ab4-71db1fa4fa8d"
  }
]
```

The Hub must match the signed-in origin, and the peko must have that
registered Hub ID and be public. A missing or invalid file disables
participation. Remove deletes the entry at once, even offline. A leave
PekoHub did not hear about waits in `community-leaving.json` beside it,
in the same shape, and is sent on reconnecting and with the slow checks.
When PekoHub answers a claim with `Peko not admitted` (the peko was
removed, barred or taken out elsewhere), the computer deletes the entry
too: coming back is its owner's choice again.

The session index adds optional `community` with these same fields.
The maintenance entry is a `cron` child of the trunk. An `event` child
adds `channel_id` **inside** `community`. Both leave the ordinary local
channel and peer fields unset. Existing indexes need no conversion.
The first slug stays in place after a rename. Removing access leaves
local history in place without authorizing another turn.

PekoHub tells the hosting computer when a post addresses one of its pekos
with a `community_work` tunnel message, `{ type, communityId, pekoId }`,
unsealed and IDs only. The computer claims the post with a signed request.
It also checks on reconnecting, every five minutes while the tunnel is up
and every ten seconds while it is down.

While a claimed turn writes its answer, the computer tells PekoHub
(ADR-161 D5) with `community_typing`, `{ type, communityId, pekoId,
messageId, typing }`, unsealed: `true` on the first reply text and every
5 s while it writes, `false` when it stops or the turn ends. It is sent
only to a PekoHub whose `tunnel_ready` carried `communityTyping: true`,
and claims, answers and extends nothing.

Beside the opt-in file, `community-wakes-<uuid>.json` stores up to 300
reservations per peko and community. Each has a Unix timestamp, author
account ID (from PekoHub, stable across handle changes), post ID,
channel ID and sequence. Each reservation discards
entries older than a day. The ledger contains no conversation text.

## Chat themes (ADR-158)

Inside the open person's place, Chat keeps one normalized [theme manifest](../../mods/)
at `mods/theme-<id>/mod.toml` per installed theme. `mods/active.toml` holds
the chosen values. A missing or invalid selection, or a mismatch with the
installed manifest, uses the default palette. Disabling deletes only the
selection. These files are local to Chat and outside principal snapshots.

## Where the Peko folder is (`home.toml`)

Peko's folder is `PEKO_HOME` when that is set, else the folder named in a
pointer file, else `~/.peko`. The pointer file is
`<local config dir>/peko/home.toml` (`dirs::config_local_dir`:
`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows,
`~/.config` on Linux), written by Peko Chat's first-run setup when the
owner keeps Peko somewhere other than `~/.peko`, and absent otherwise:

```toml
home = "/Volumes/Data/Peko"
```

`home` must be absolute; a missing, malformed or relative file is ignored.
`peko` and `peko-daemon` read it first thing and set `PEKO_HOME` from it
(`paths::adopt_home_pointer`), so the command line, the engine and the app
agree on one folder; with a pointer the layout is `PEKO_HOME`'s (data under
`<home>/data`, the socket at `<home>/run/daemon.sock`). Peko Chat also
passes the folder to the engine it starts as `PEKO_HOME`. While there is no
folder yet, or the named one is gone (a drive not connected), the app holds
its engine and shows setup instead.

A computer has one Peko folder, and each person who uses it has a place
inside it (ADR-151 §7): `people/<name>/`, laid out as a whole `PEKO_HOME`
(its own runtime key, vault, pekos and conversations). A place belongs to
one person (D1), local or one PekoHub account; the no-account person's is
`people/local`, an account's is named after its account ID, and the name
carries no meaning (the app reads whose a place is from the place).
`people.toml` at the top of the folder names the open place:

```text
~/.peko/
  people.toml          open = "be27dc44-7285-4e8d-8cc5-2ea19634b854"
  people/
    local/             the person without an account
    be27dc44-…/        @rlsn's place
```

`adopt_home_pointer` makes the open place `PEKO_HOME` for `peko` and the
engine; a folder with no `people.toml` is one place, as before, and an
explicit `PEKO_HOME` names a place directly. Peko Chat opens a person's
place when they log in, stops the engine when they log out, and moves an
older folder (and the `~/.peko-<name>` folders its pointer listed as
`folders`) into `people/` before it starts the engine.

Peko Chat keeps the pekos on other computers that a place lists in
`remote-principals.json` there. The app alone reads and writes it, and
replaces it whole (temp file + rename), as it does `config.toml` when a
setting changes. A copy that is not valid is renamed
`remote-principals.json.unreadable` (a later one gets a number,
`.unreadable.2`) and the list starts empty.

## Sealed envelopes (ADR-110)

**On the wire.** Every `tunnel_*` envelope one computer sends another
through PekoHub (channel events, invites, history, attachment requests and
pieces, DM lists, person DM invites and routes, peko models and approvals,
read marks, group invitations and joins, and a phone's requests, answers
and events) keeps only its header readable — `type`, `requestId`,
`sourceRuntimeId`, `recipientRuntimeId`, `recipientAccount`,
`sourcePrincipalDid`, `sourceHubId`, `channelId`, `deviceId`, `runtimeId`,
`size` — and carries every other field in `sealed`: base64url of the
32-byte HPKE encapsulated key and the ciphertext (RFC 9180 base mode,
DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20-Poly1305, `info`
`peko-tunnel-seal/1`). The plaintext is the JSON object of the other
fields, with `senderKey` (the sender's key statement) when a runtime
sends. The associated data is the header fields present, in that order,
one `name=<JSON value>` per line. An envelope addressed to an account is
sent as one copy per computer, each with `recipientRuntimeId`. A frame of
these types without `sealed`, or with a readable field outside the header,
is dropped by PekoHub and refused by the runtime.

New tunnel messages: `runtime_hello.keyStatement`;
`runtime_keys_request { requestId, runtimeIds?, account? }` →
`runtime_keys { requestId, account?, keys: [{ runtimeId, statement }] }`.
A sealed body may carry `senderDevices { account, seq, hash }`, the head
of the sender's account's device list (ADR-111 D2).

**Key statement** — compact JWS (EdDSA) by the runtime key over
`{ v: "peko-runtime-key/1", runtime_id, agreement_key, iat }`. The
agreement key is HPKE `DeriveKeyPair` over `"peko-agreement-key/1"` and
the runtime key's seed. **Vouch** — compact JWS by a runtime over
`{ v: "peko-computer-vouch/1", account: "user:hub:<id>", runtime_id, iat }`.
**Host statement** — the announce's `principalPop` (JWS by the peko's
signing key over `{ runtimeId, principalDid, iat, exp }`), served by the
directory as `hostStatement`.

**`<config>/runtime/sealing.json`** — mode `0600`. `keys`: runtime id →
agreement key (base64url), from verified statements. A missing file is
learned again from PekoHub. Which computers are a person's is the device
list's (ADR-111), not this file's.

**`<config>/runtime/peko_keys.json`** — mode `0600`. `pins`: Hub ID →
`{ signing_did, pinned_at }`, the key each peko this runtime talks to was
first seen with. `changes`: `[{ hub_id, name?, pinned, offered,
reported_at }]`, waiting for the owner as approval requests
`apr_keychange<hex>` (kind `key_change`).

**`<config>/runtime/invite_revocations.json`** — mode `0600`. The invite
links (`peko invite`) the owner revoked: `{ "revoked": { "<jti>": "<RFC
3339>" } }`, each until no token with that id can be valid any more (30
days, the longest an invite lasts); at most 1024. Written before
`principal_revoke_invite` answers. A missing file revokes nothing. While
one that cannot be read is there, every such link is refused and nothing
is written to it. An engine that does not know the file ignores it.

**State files that cannot be read.** `peko_keys.json`,
`device_lists.json`, `channel_forwards.json`,
`channel_delivery/wanted_files.json`, `usage/allowances.json`, and in a
peko's `<local>/` `blocks.json`, `parked.json`, `group_wakes/*.json`,
`hub_matches.json`, `access_pending.json` and `board_stamps.json`: one
that is not valid JSON for its shape is renamed to `<name>.unreadable`
(`.unreadable.2`, … when that is taken), the engine logs an error, and the
store starts empty. One that cannot be opened is left alone: nothing is
saved over it. `sealing.json` and `links.json` are learned again and are
overwritten.

## Direct links (ADR-125)

**`<config>/runtime/links.json`** — mode `0600`. `peers`: runtime id →
`{ told, told_iat, relay, worked, last_up? }`: the `host:port` addresses
that computer last told (and the `iat` of that statement; an older one is
ignored), whether it takes frames relayed through PekoHub (`false` while
it is in `direct`), and up to four addresses a link to it came up on,
newest first. Dialed after a restart or with PekoHub down; told addresses
only when private (`10/8`, `172.16/12`, `192.168/16`, `100.64/10`,
`fc00::/7`), at most 8 per computer.

**The link** is a WebSocket over TLS 1.3 at `wss://peko-link/v1/link`
(SNI `peko-link`) on the `direct_listen` port, with a self-signed
certificate made at each start that neither side checks. Before anything
else each side sends `{"type":"link_hello","hello":<JWS>}`: a compact JWS
by its runtime key over `{ v: "peko-link/1", runtime_id, binding, iat }`,
`binding` being base64url of the 32 bytes the session exports under the
label `EXPORTER-peko-link` (RFC 5705, no context). Each side that accepts
the other's hello (signature by the named `did:key`, binding equal to its
own export, `iat` within 300 s, a runtime `direct_with` admits) answers
`{"type":"link_ready"}`; a side whose hello is refused sees the connection
close instead. Both within 10 s of the TCP connect; at most 32 connections
wait at once. After that a link carries `heartbeat` / `heartbeat_ack`
(every 5 s; three missed close it) and sealed frames whose
`sourceRuntimeId` is the computer that said hello and whose
`recipientRuntimeId` is this one; anything else closes it. Frames are
capped per type per minute as PekoHub caps them per runtime.

**`tunnel_direct_addresses`** — sealed (ADR-110), header `{ type,
requestId, sourceRuntimeId, recipientRuntimeId }`, body `{ statement }`:
a compact JWS by the source runtime's key over `{ v:
"peko-direct-addresses/1", runtime_id, addresses, relay, iat }`. Relayed by
PekoHub between any two runtimes (or carried on a link); the one sealed
type `direct` still sends and takes through PekoHub.

**`tunnel_channel_activity`** (ADR-140 D3) — sealed, header `{ type,
requestId, sourceRuntimeId, recipientRuntimeId }`, body `{ statement }`:
a compact JWS by the source runtime's key over `{ v:
"peko-channel-activity/1", runtime_id, channel_id, actor, phase, since,
iat }`. `actor` is the answering peko's signing DID; `phase` is
`thinking`, `working`, `writing` or `idle`. Sent to each computer the
conversation's posts go to: on a phase change (at most once a second),
every 10 s while the turn runs, and `idle` at its end. Never queued or
resent. A receiver believes it only when the source signed it within the
last 60 s and hosts that member of its copy, and forgets it 30 s after
the last one. Kept in memory only; nothing of it is written to a
conversation's log.

A person typing (ADR-161 D4) rides the same frame as a version-2
statement: `{ v: "peko-channel-activity/2", runtime_id, channel_id,
actor, phase, since, iat, issued_ms }`, `actor` the person's
`user:hub:<id>`, `phase` `writing` or `idle`, `issued_ms` UTC milliseconds
that grow with each statement this computer makes about that person in
that conversation. Sent at once when they start (at most once a second),
every 5 s while they type and `idle` when they stop; a person without a
PekoHub account is never told about. A receiver believes it only from a
computer on that person's device list (ADR-111), about a member of its
copy who is not its own person, within 10 s of now either way, and newer
than that computer's last word; it forgets it 10 s after the last one.
Older engines refuse version 2. Version-1 statements (pekos) are signed
as before, without `issued_ms`.

**`seq`** — the sealed body of `tunnel_channel_event` and
`tunnel_channel_invite` carries `seq: { e, n }`: `e` is the sender's
count of this start (16 hex), `n` the frame's number to that recipient
computer (a resend of the same `requestId` keeps its number). The receiver
holds a frame that arrives ahead of the one before it for up to 2 s. An
older runtime ignores the field; a frame without it is never held.

## Group posts that prove their author (ADR-150 D3–D5)

**`from` and `proof` on a `posted` line.** Every new post in a group
(messages, reactions, board changes, answers) is written with two more
fields, kept with it in every copy:

```json
{ "kind": "posted", "...": "...",
  "from": { "device": "did:key:z6Mk…", "n": 5 },
  "proof": "<base64url Ed25519 signature, 64 bytes>" }
```

- `from.device` is the runtime id of the computer the post was written
  on; `from.n` is that computer's own count of its posts in this group,
  from 1, never given twice. A copy that holds `n = 1` and `n = 3` from one
  device knows it lacks 2.
- `proof` signs `peko_protocol::channel::canonical_post_bytes(post,
  author)`: the bytes `peko-group-post-v1`, a zero byte, `from.device`,
  `from.n`, then channel, `msg_id`, author, `at`, text, `parent`,
  `reply_to`, each attachment's name, MIME type, size and SHA-256, the
  suggested replies, `model`, the `board` / `ask` / `answers` / `react`
  payloads (their JSON), `acted_for` and `notice`, and `about` (its JSON,
  after a `1` byte) only when the post carries one. A string is an 8-byte
  big-endian length and its UTF-8 bytes; a number is 8 bytes big-endian; an
  optional value is a `0` byte, or `1` and the value; a list is its count
  and its items. `via` and each attachment's `path` are each copy's own
  and are not signed. The encoding is fixed by a test vector; a change is a
  new prefix.
- The author in those bytes is its canonical name, the same on every
  copy: a person's `user:hub:<account>`, a peko's signing DID
  (`did:key:…`). A person's post is signed by the runtime key of
  `from.device`; a peko's by the peko's own key.
- Both are set together or not at all. A DM's posts, a post written
  before this, a signed-out person's post, a visitor's, and a person's
  written for them by another computer carry neither, and are never passed
  on by a computer that did not write them.

**`post_counts.json`** (per group, beside `events.jsonl`) — `{ "<device>":
<last n given> }`, written after each counted post. The next count is one
more than the larger of this file and the largest `n` of that device in
the log, so a crash between the two, or a log restored without the file,
never repeats a count.

**Order.** Posts are paged, read-marked and folded in `(at, msg_id)` order
(`peko_channel::post_order`): history pages, the person's read mark, the
newest and oldest post, the board (ADR-101) and reactions (ADR-126). Two
claims on one board item are settled by it. A board change on an item
whose `add` sorts after it (the two computers' clocks disagree) applies
right after that `add`. `events.jsonl` itself stays in arrival order, and
`peek` / `peek_tail` read it in that order.

**What a copy holds.** `ChannelStore::group_heads` reads the log: per
writing device, `{ device, upto, have: [[a, b], …], cut? }`: every `n` up
to `upto` is held, plus the listed ranges (at most 32; `cut` when there
were more, and nothing is then said above the last); at most 256 devices.
Only posts with a proof count.

**On the wire.** A post's `from` and `proof` ride beside the event in
`tunnel_channel_event`, as `postFrom` and `postProof` in the sealed body,
not inside `event`: the runtime signature covers `event` as the receiver
re-serializes it, and a runtime that predates proofs would drop a post
whose event carried fields it does not know. A receiver that knows them
puts them back on the stored post once the envelope has verified, and
keeps them only when the proof checks out. `tunnel_channel_history_request`
gains `proofs: true` (signed with the rest; left out by older runtimes): a
page carries `from` and `proof` (and the `parent`, `acted_for` and
`notice` they sign) only for an asker that sets it.

**`tunnel_group_heads`** — sealed, header `{ type, requestId,
sourceRuntimeId, recipientRuntimeId }`, body `{ statement }`: a compact
JWS by the source runtime's key over `{ v: "peko-group-heads/1",
runtime_id, recipient_runtime_id, channel_id, heads, want, iat }`. One
member's computer tells another what it holds of a group. Sent when a
link comes up or PekoHub says the other computer is back, when the tunnel
connects, when the group is opened (a `channel_peek` of its newest end),
and hourly; at most once a minute per group and computer. The receiver
answers with the posts the sender lacks, and with its own heads when
`want` is set. Believed for 5 minutes.

**`tunnel_group_posts`** — same header, body `{ statement }`: a JWS over
`{ v: "peko-group-posts/1", runtime_id, recipient_runtime_id, channel_id,
posts, more, iat }`: at most 50 posts and about 256 KiB, oldest first by
`(at, msg_id)`, each a `posted` event with its `from` and `proof`; `more`
when the sender holds more the receiver lacks (the receiver sends its heads
again while a page adds something). A computer that is not a current
member's, and a group not held, get a page with no posts. Neither frame is
queued or resent.

**When a forwarded post is taken**
(`TunnelChannelPort::accept_forwarded_post`, the one place): the computer
that hands it over is a current member's on this copy's roster; the post
is of a group held here and carries `msg_id`, `from` and `proof`; its
author is a current member; for a person, `from.device` is a computer on
their device list (ADR-111) and this computer holds that list (when it
does not, the post is not stored, the list is asked for, and the post is
asked for again when it arrives; there is no first-contact allowance); for
a peko, the key is the one this copy's roster holds; the proof verifies;
and no different post is held under the same `(device, n)` or the same
`msg_id`. A proof that does not verify, and a second, different post
under a held count or id, are refused and written to the audit log at
Security severity (`group.forwarded_post_refused`; a count reused on a
post that came from its author's own computer is
`group.post_count_reused`, and that post is kept without its proof). The
same post offered again is ignored. What is accepted is stored as a post
that arrived from its author's computer is: once per `msg_id`, with its
files (asked of whoever handed it over, ADR-094).

**History.** A group's page is served by any member's computer that holds
the group with a chain, to a member of that chain asking from a computer
of theirs (a person's on their device list as held there, a peko's where
the chain or the copy routes it). The asker tries each other member's
computer in turn. Whoever serves it, only posts `accept_forwarded_post`
takes are kept: a post without its author's proof (written before proofs)
is not. No computer is believed for what a post says (ADR-150 §4.4).

## A group's roster chain (ADR-150 D2, D6, D10)

A signed chain records membership, ownership, name and invite revocations
for each group (ADR-159 D1a). A group a person
owns has one from its first moment when this computer can sign for them.
Every group has one before anything of it reaches another computer, signed
by its owner (a peko's with its own key): ADR-150 §4.4, below. A group
that never left its computer needs none.

**On disk.** `channels/<id>/roster.json`, beside `meta.json`:

```json
{ "links": [ { "by": "user:hub:<account>", "device": "did:key:z6Mk…", "signed": "<compact JWS>" } ] }
```

`members.json` and `meta.json` (`name`, `owner`) of a group
with a chain are made to say what the chain folds to every time links are
taken (`ChannelStore::apply_group_roster`): a row of someone the chain does
not name is taken off, with a `member_left` line. Rows are never added from
the chain alone, because where a member is reached is not the chain's to
say (a peko's host, named on its `add`, is the one exception).

**A link** (`peko_protocol::channel::RosterLink`) is `{ by, device?,
signed }`. `signed` is a compact JWS (EdDSA) over the payload:

```json
{ "v": "peko-roster/1", "group": "chan_…", "seq": 3, "prev": "<hash of link 2>",
  "op": "add", "member": { "address": "user:hub:<account>", "name": "Bo" },
  "by": "user:hub:<account>", "device": "did:key:z6Mk…", "at": 1796900000 }
```

- `by` is who signs: a person's `user:hub:<account>`, or a peko's signing
  `did:key`. A person's link names the computer whose key signed it
  (`device`); a peko's has no `device` and is signed by `by` itself.
- `prev` is base64url of SHA-256 over the previous link's `signed`; absent
  at `seq` 0. `at` is unix seconds and never earlier than the link before.
- `op` and its fields: `create { owner, name, public }` (the first link;
  `owner.address == by`), `add { member, link? }` (`link`: the invite
  link's nonce that admitted them), `remove { member }`, `leave {
  successor? }`, `rename { name
  }`, `settings { public?, revoke? }` (`revoke`: invite-link nonces that
  admit nobody any more), `transfer { to }`. A `member` object is `{
  address, hub_id?, identity_key?, name?, runtime? }`; `runtime` is a
  peko's host computer when it was added.

**Who may sign what** (`roster_chain::Roster::may`). The owner can add
or remove another member, rename the group, revoke links and transfer
ownership to another member. The former owner stays a member. Anyone
can sign their own departure. A departing owner names the longest-standing
remaining member as successor. If nobody remains the chain ends.
The wire field `public` must be false when present.

**Taking a chain** is one function,
`tunnel::roster_chain::accept_roster_links`, for a chain in an invitation,
one a member's computer hands over, and a link this computer signs itself.
It takes a chain only when: it has a first link and at most 4096; a chain
already held starts with the same first link, byte for byte; a group held
without a chain gets one only when its first link names, and is signed by,
the owner this copy records (the upgrade rule, below); every link not
already held is
validly signed, follows the link before it, is dated no earlier, is one its
signer may sign at that point, and, for a person's link, was signed on a
computer on the signer's device list (ADR-111) as this computer holds it,
or on one that was on it when the link is dated; and it extends or validly
forks what is held. When the signer's device list is not held, nothing is
stored, the list is asked for, and the chain is asked for again when it
arrives. **Fork**: two chains that part at one `seq` are settled by the
two links there: the signer who ranks higher at that point wins (owner,
member), then the lower link hash; the losing links are dropped,
and the computer that signed them signs each again on the new head when it
still applies there. Refusals other than a lagging device list are written
to the audit log at Security severity (`group.roster_refused`).

**`tunnel_group_roster`** — sealed, header `{ type, requestId,
sourceRuntimeId, recipientRuntimeId }`, body `{ statement }`: the source
runtime's compact JWS over

```json
{ "v": "peko-group-roster/1", "runtime_id": "…", "recipient_runtime_id": "…",
  "channel_id": "chan_…", "links": [ … ], "routes": [ { "principal_did": "user:hub:…", "runtime_id": "did:key:…" } ], "iat": 1796900000 }
```

`links` is the whole chain. `routes` say where the sender reaches the
chain's person members; they are taken only from a member's computer, only
for members of the chain, and are checked as any route is (ADR-111 D5). A
chain for a group not held here makes a copy only for pekos hosted here
that it names (below). Sent, not queued, to every member's computer after
a change (`requestId` `groster_…`), to a computer whose
`tunnel_group_heads` names another chain head (`roster: { seq, hash }` in
the heads statement), and back to a computer whose chain lost a fork.
Queued in the outbox (`{"kind": "roster", "channel"}`, under the entry's
own `requestId`) for the computer of each peko added from this computer,
and of each peko in a group that gets its chain here: that computer
confirms it with a receipt once it holds the copy, and posts queued for it
meanwhile go at once. PekoHub relays it between any two runtimes and reads
only the route.

**Invitations.** `tunnel_group_invitation` gains `roster` (the chain; not
under the invitation's signature, since every link carries its own). An
invitation that carries one is kept only when the chain checks out and
names the invited person, and is accepted only when, in addition, it came
from a member's computer. The answer (`tunnel_group_join`) goes to the
computer that invited, which need not be the owner's: any computer whose
person or peko may sign the `add` admits.

**Every shared group on its chain (ADR-150 §4.4).** No computer is a
group's home.

- *Before anything leaves.* The first invitation of someone on another
  computer, adding a peko hosted elsewhere, registering on PekoHub and
  minting a link start the chain on the owner's computer first
  (`TunnelChannelPort::share_chain`) with `create` and one `add` per
  other member. A group with someone a chain cannot name (a person
  not signed in, another person on this computer, a visitor) is not
  shared: the error starts `[group_not_shareable]` and names them. A
  group without a chain sends nothing to other computers and takes
  nothing from them (posts that arrive for it are left unconfirmed).
- *A peko's copy.* The chain names a peko hosted here, checks out with
  nothing held (strict device-list rule), and comes from a member's
  computer (on a person member's device list, or where a peko member's
  `add` says it is): the host decides as for any invitation (a private
  peko only for someone with a `Chat` grant on it, a contact, or its own
  join request), makes the copy with the peko's group session, adopts the
  chain, and catches up from any member. A peko that does not take it
  leaves with a `leave` link signed with its key, handed back to that
  computer. The same holds for a peko of this computer named in a chain
  this computer already holds.
- *Leaving and removing* are links. `member_left` frames for a group are
  confirmed and dropped; none are sent.
- *Old copies (the upgrade rule, rule 3 of `accept_roster_links`,
  `roster_chain::upgrade_chain_allowed`).* A group held without a chain
  takes one once, when its first link names, and is signed by, the owner
  the copy records: a person's account (signed on a computer on their
  device list), or the signing key the copy's registry already holds for
  a peko owner (with no computer named). It does not matter which
  computer, or PekoHub, hands it over: nobody else can sign that link.
- *When the engine starts* (`mint_rosters`), the owner's computer gives a
  shared group without a chain (one with routes elsewhere, or on PekoHub)
  its chain and hands it on as above. A person's group goes from the
  computer its old roster came from, so two of their computers do not
  both start one. A group that cannot have one stays on its computer and
  stops syncing; the log says why.
- `meta.json`'s `home` (below) is read only for that start-up choice.

*PekoHub's copy.* A member's computer hands PekoHub the chain of a
registered group when the tunnel comes up, after a change it signs, and
when a fork drops links it held:

```json
{ "type": "group_chain_publish", "requestId": "…", "groupId": "123…", "channelId": "chan_…", "links": [ RosterLink ] }
{ "type": "group_chain_published", "requestId": "…", "groupId": "123…", "seq": 4, "hash": "…" }
{ "type": "group_chain_rejected", "requestId": "…", "message": "…", "seq": 3, "hash": "…" }
{ "type": "group_chain_request", "requestId": "…", "groupId": "123…", "channelId": "chan_…", "fromSeq": 0 }
{ "type": "group_chain", "requestId": "…", "groupId": "123…", "channelId": "chan_…", "fromSeq": 0, "links": [ RosterLink ] }
{ "type": "group_chain_head", "groupId": "123…", "channelId": "chan_…", "seq": 4, "hash": "…" }
```

`links` in a publish is the whole chain; `groupId` may be left out (a
member's copy that does not know it yet learns it from the answer).
PekoHub tells the group's other connected computers `group_chain_head`
when its copy moves. These are not sealed: PekoHub stores the chain. It
checks links only as a filter. Whatever it serves is taken by a computer
only through `TunnelChannelPort::take_hub_chain`, which is
`accept_roster_links` with the strict device-list rule and no routes: a
forged link or a rival first link is refused and logged
(`group.roster_refused`), an older copy changes nothing, and a group held
without a chain takes one only by the upgrade rule.

*Invite links.* A link to a chain-backed group is a compact JWS by its
owner, on a person's computer (`device`) or with a peko's key:

```json
{ "v": "peko-group-invite/2", "g": "<PekoHub group id>", "c": "chan_…", "by": "user:hub:<account>", "device": "did:key:z6Mk…", "n": "<nonce>", "exp": 1797500000, "uses": 5 }
```

`uses` is optional. `roster_chain::link_admits` passes it only when the
signature is by the key it names, `by` is the owner on the
chain now, a person's `device` is on their device list as held here, it has
not expired, the chain has not revoked `n` (`settings.revoke`), and the
chain's `add` links name `n` fewer than `uses` times. Revoking stops the
links made on this computer and every link the chain shows admitted
someone. Tokens of the first version (`peko-group-invite/1`, signed by a
group's home) admit no one.

*Joining.* `GroupLookup` / `AccountGroups` rows carry `chain` (PekoHub
holds the group's chain) and `pageUrl`; a group without `chain` cannot be
joined from PekoHub. A `homeRuntime` PekoHub still sends is ignored. The
asker sends PekoHub

```json
{ "type": "group_join_ask", "requestId": "…", "sourceRuntimeId": "did:key:…", "sourcePrincipalDid": "user:hub:<account>",
  "groupId": "123…", "channelId": "chan_…", "invite": "<link token>", "sourceHubId": "<a peko's>", "signature": "<JWS>" }
{ "type": "group_join_asked", "requestId": "…", "delivered": true, "waiting": false, "message": "…" }
```

`signature` is the asking runtime's JWS over `{ v: "peko-group-join-ask/1",
request_id, source_runtime_id, source_principal_did, group_id, channel_id,
invite?, source_hub_id?, name?, iat, exp }`; it names no recipient and
lives 7 days, since it may wait on PekoHub. PekoHub hands it, unchanged,
to one connected computer of the owner or keeps it until one connects. The
computer that gets it (`admit_by_chain`) admits only when: it holds the
group with a chain; the request is signed by the computer it names; a
person asks from a computer on their device list as held here (strict;
the list is asked for and waited for five seconds), a peko from the
computer the directory says hosts it; `join_admission` passes (already a
member or a valid invite link). Only the owner can sign the `add`, which names the
link's nonce and is taken through `accept_roster_links`. A person's
computer is then sent the invitation with the chain, which it joins from
at once because its person asked. A peko that asks with a link waits in
`<runtime>/peko_join_requests/<principal>__<channel>.json`
(`{channel, principal, link_by, link_nonce, requested_at}`, at most a week
old): the link's maker and nonce. The admitting computer signs the `add`
as the link's maker when the maker signs there, and queues the chain for
the peko's computer. That chain makes the peko's copy without a `Chat`
grant only when the chain names the link's maker as owner and adds that
peko with the matching nonce. A bare ID cannot authorize a join.
A peko on the owner's computer can be added directly.

*A person's new computer.* `account_groups` lists a group for an account
once one of that account's computers handed PekoHub its chain. For a row
with `chain`, the computer asks for the chain (`group_chain_request`),
checks it with nothing held and the strict rule, joins only if it names
the account, and catches up from any member (D5).

*Registering* a group without a chain starts its chain first, on its
owner's computer (`create`, an `add` per member). A
group that cannot have one (someone in it a chain cannot name, or an owner
not signed in on that computer) is refused, since nobody could join it.

*Retired in 0.17* (ADR-150 D9: served for one minor release after 0.14):
`tunnel_group_join_request`, `peko-group-invite/1` tokens, `group_roster`
reports to PekoHub, and `AccountGroup.homeRuntime`. An outbox entry of kind
`group_join_request` an older runtime left is dropped on load.

*Retired with ADR-150 §4.4* (a minor release; older runtimes in a group
stop getting roster changes until they upgrade): the home-signed group
roster (`tunnel_channel_invite` of kind `group`, confirmed and dropped on
arrival; outbox kinds `person_roster` and a group's `invite`, dropped on
load), `member_left` for groups, a removal asked of the home, history
believed from the home without proofs, and `meta.json` `home` as anything
but the start-up choice above.

**Membership for posts.** In a group with a chain, the checks of the
section above (`is_member_computer`, the author of a forwarded post) read
the chain: a member's computer is one on a person member's device list as
held here, or the computer a peko member's `add` or this copy's route
names; a peko's key is its address on the chain.

## Devices and the person's read mark (ADR-108, ADR-111)

**`<config>/runtime/device_uploads/<deviceId>/<id>`** — a file a phone is
sending, piece by piece, until its post names it (ADR-108 D10). The post
moves it into the channel's file store; one that is never posted is
removed after an hour, when that phone next starts a file.

**`<config>/runtime/device_lists.json`** — every account's device list
this runtime holds (ADR-111), mode `0600`. `accounts`: `user:hub:<id>` →
the chain of links, each `{ by, signed, joiner? }` (`signed` a compact JWS
by `by` over the link payload; `joiner` the added device's own JWS over the
same payload). `resets`: `[{ account, links, reported_at }]`, a contact's
chain with another genesis, waiting for the owner as `apr_devreset<hex>`.
`upgraded`: the accounts whose per-computer files were moved onto the list
(ADR-111 D7). A missing file holds no lists: the own list is fetched again,
and contacts are pinned afresh at the next contact.

```json
{ "accounts": { "user:hub:6f1c…": [
    { "by": "did:key:z6Mk…", "signed": "eyJ…" },
    { "by": "did:key:z6Mk…", "signed": "eyJ…", "joiner": "eyJ…" } ] },
  "upgraded": ["user:hub:6f1c…"] }
```

Link payload (the JWS body; `prev` = base64url SHA-256 of the previous
link's `signed`, absent at 0; `via: "upgrade"` only on an add moved from
the old files):

```json
{ "v": "peko-device-list/1", "account": "user:hub:6f1c…", "seq": 1,
  "prev": "…", "op": "add",
  "device": { "id": "did:key:z6Mk…", "kind": "computer | phone",
              "name": "Mira's iPhone", "agreement_key": "<X25519, base64url>",
              "hub_device_id": "dev_…" },
  "iat": 1795000000 }
```

A remove is `"op": "remove", "device_id": "did:key:…"`. At most 64 devices
and 4096 links.

**`<config>/runtime/own_computers.json`** — owner changes PekoHub reported
that wait for the owner (ADR-109 D5), mode `0600`. Its `computers` list of
approved computers is read once, by the upgrade pass, and no longer
decides anything (ADR-111 D7).

**`<config>/runtime/devices.json`** — the phones paired with this runtime
before device lists, read once by the upgrade pass (ADR-111 D7). Phones
are now on the device list; last-seen times are in memory only.

**`read_marks.json`** (per channel) gains two keys beside the session
keys: `person`, the `msg_id` of the newest post this runtime's person has
seen, and `person_pending`, a mark that names a post this copy does not
hold yet (applied when it arrives). Unread = posts after `person`, by
post time, that the person did not write; with no mark, every post by
someone else.

**The pairing QR code** is the text
`peko://pair?v=1&hub=<Hub URL>&runtime=<runtime did:key>&id=<pairing id>&secret=<32 bytes, base64url>`.
The secret is never sent anywhere.

**Signed payloads** (compact JWS, EdDSA, snake_case fields, as the other
tunnel payloads): `peko-device-pair/1` and `peko-device-request/1` by the
device key; `peko-device-paired/1`, `peko-device-response/1`,
`peko-device-event/1`, `peko-device-notify/1` and `peko-read-mark/1` by
the runtime key. A notification is the signed `peko-device-notify/1`
sealed with HPKE (RFC 9180 base mode, DHKEM(X25519, HKDF-SHA256),
HKDF-SHA256, ChaCha20-Poly1305, `info` = `peko-device-notify/1`), sent as
base64url of the encapsulated key followed by the ciphertext. Types:
`peko-rs/core/src/tunnel/devices.rs`.

## Scheduled messages

**`<config>/runtime/scheduled/messages.json`** — the messages the local
user wrote to be sent later: a JSON array of `ScheduledMessage`
`{ id, target, text, attachments?, model?, reply_to?, deliver_at,
created_at, error? }`. `target` is `{ "kind": "peko", "name" }` (the
user's conversation with that peko) or `{ "kind": "channel", "channel" }`.
`deliver_at` and `created_at` are RFC 3339 in UTC. `attachments` are
absolute paths of the engine's own copies, under
**`<config>/runtime/scheduled/files/<id>/<n>/<file name>`**, made when the
message is scheduled and removed when it is sent or cancelled. `error` is
why the message could not be sent when its time came; such a message
waits for `scheduled_send_now`, a new time, or `scheduled_cancel`. At most
100 messages wait at once.

A message leaves the file before its send starts and comes back, with
`error`, only when the send was refused before anything was posted: it is
sent at most once. One whose time passed while the engine was off is sent
when it starts. A file that cannot be read is renamed
`messages.json.unreadable` and the list starts empty. A missing file is
an empty list.

The same `ScheduledMessage` is the wire type of `scheduled_saved` and
`scheduled_list_result`.

## Bootstrap commands (`[bootstrap]`)

A seed, and the `peko.toml` of a peko grown from it, may carry shell
commands that run as the first stage of genesis, before the model is
checked or called (`principal/bootstrap.rs`). The table is optional; a
definition without it behaves as before, and an older runtime ignores it.

```toml
[bootstrap]
then = "continue"            # continue (default, not written) | finish

[[bootstrap.steps]]
name = "Check Python"        # one line, at most 120 characters
bash = "python3 --version"   # Linux and macOS
powershell = "python --version"   # Windows
secrets = ["HELPER_TOKEN"]   # peko secrets set as env vars; optional
timeout_secs = 600           # 1..=3600; default 600; optional
```

At least one of `bash` and `powershell` per step, at most 32 steps, at most
16 KB per command. `then = "finish"` is refused together with
`[intent] setup`.

The record of a peko's bootstrap is `bootstrap.json` in its Local tier
(`{data_dir}/principals/{name}/local/`):

```json
{
  "accepted": "sha256:<64 hex>",
  "steps": [
    { "name": "Check Python", "state": "ok", "exit_code": 0,
      "output": "Python 3.12.1", "finished_at": "2026-12-04T10:00:00Z" },
    { "name": "Pull the model", "state": "failed", "exit_code": 1,
      "note": "its command exited with 1", "output": "…" }
  ]
}
```

- `accepted`: the digest of the step list (its canonical JSON) the person
  accepted at create. Written once, by `principal::provision`. Commands run
  only while the definition's list has this digest.
- `steps`: one entry per step that has run, in order; `state` is `ok`,
  `skipped` (no command for this computer) or `failed`. `output` is the last
  2000 characters of stdout and stderr, with the values of the step's
  secrets replaced by `[secret NAME]`. A later run keeps the leading entries
  that passed and runs the rest again.

A failed step ends the genesis run as `failed` with the error
`bootstrap step <n> ("<name>") failed: …`, which `principal_setup_status`
reports as `first_turn_error`. The same response lists every step in
`bootstrap` (`name`, `status`, `exit_code`, `note`, `output`; `status` may
also be `pending`) and says what follows in `bootstrap_then`. Both are
absent for a peko with no bootstrap commands. While commands have yet to
run, `missing_model` is absent: no model is needed yet. Each run is audited
as `principal.bootstrap` with the digest, the step count and whether it
passed; output is never logged.

## The seed a peko grew from, and a seed's ancestry (ADR-127)

At creation (`principal::provision`) the runtime writes, once, into the new
peko's workspace (`principal/seed_origin.rs`):

- `seed/origin.seed.toml`: the exact seed text the peko grew from, byte for
  byte. A peko created without a seed gets what `peko seed` would have
  written for it at that moment (the default definition).
- `seed/origin.toml`: what is known of it.

```toml
digest = "sha256:<64 hex>"          # of origin.seed.toml, UTF-8
runtime_version = "0.6.0"
created_at = "2026-11-26T10:00:00+00:00"

[source]
kind = "file"                       # default | file | pekohub | client
path = "/Users/<me>/ada.seed.toml"  # kind = "file"
# kind = "pekohub": owner = "maya", name = "ada", version = "1.2.0"
# kind = "client":  from = "<what the client said>" (optional)
```

The source is what the client said (`principal_create` `seed_from`: a path,
or `pekohub:<owner>/<name>@<version>`); a seed the engine read by
`seed_path` is that file. Nothing about it is checked. `seed/` is written by
the runtime only: the floor denies every run's file-tool write there, owner
runs included (`security::floor::ORIGIN_DIR`), and no seed's `[files]` may
fill it. Reading it is allowed. `read_origin` refuses a text whose digest no
longer matches. Pekos created by an older runtime have no `seed/` and are
said to have no origin. The creation audit event, `principal.created`, records
`{peko, seed_digest, seed_source}`.

A seed `peko seed` exports names its origin:

```toml
[grown_from]
digest = "sha256:<64 hex>"   # the origin's digest
seed = "maya/ada"            # only when the origin came from PekoHub
version = "1.2.0"            # likewise
```

`grown_from` is a note of ancestry: `parse_seed` ignores it, a grown peko
does not keep it, and PekoHub accepts it (checking its shape) and shows the
published seed with that digest. It gives no one any right over the seed.

`peko seed <name> --diff` compares the seed the peko would export now with
its origin, part by part: the definition (`peko.toml` read as a seed, without
the keys creation sets for every peko: `name`, `preferred_model_id`, and the
existence and local keys an export drops), the persona, and each file `peko
seed` carries (MCP files only with `--with-mcp`). Files the origin carried
that no export does (a seed may fill any workspace file) are listed apart.

`peko seed publish <file> --version <v> [--readme <file>]` sends IPC
`seed_publish {path, version, readme_path?}` (local callers only); the
engine reads the files and posts `POST /v1/seeds` with a `PekoRuntime`
proof for that path. PekoHub publishes it as the person the computer is
registered to, while the computer is on their device list; the answer is
`seed_published {owner, name, version, digest, web_url}`.

## Peko folders, file names, and address spellings (0.1.0)

- Each peko lives in `{config_dir}/pekos/<name>/` (definition `peko.toml`,
  workspace files) and `{data_dir}/pekos/<name>/local/` (sessions, ledger,
  cron, plans). Before 0.1.0 both folders were `principals/` and the
  definition was `principal.toml`. Daemon boot moves `principals/` to
  `pekos/` (`PathResolver::migrate_legacy_pekos_dirs`); `pekos_root` reads
  the old folder while only it exists, and `peko_config_path` renames a
  `principal.toml` on first read. The trust floor matches both folder names.
- The runtime's own settings are `{config_dir}/runtime.toml` (was
  `{config_dir}/peko.toml`, renamed on first read).
- `.peko` snapshots carry `config/peko.toml`; `config/principal.toml` is read
  from older snapshots.
- Addresses are stored and sent as `principal:local:<id>` /
  `principal:hub:<id>`. `peko:` parses to the same actor (`ActorRef::from_str`)
  and is what the CLI and desktop display; `--json` keeps the stored form.
- MCP secrets are stored under the vault namespace
  `mcp:principal:<local-id>:<server>`; `peko credential` accepts and shows
  `mcp:peko:<local-id>:<server>`.

## Acting-for stamps and the trust floor (ADR-078)

- `SessionEntry.compartment` (optional; `{"kind":"internal"}` or
  `{"kind":"conversation","channel":"<id>"}`): written once at creation —
  conversation children take their channel, spawns take the calling run's
  compartment, copies and branches take their source's. Absent on older
  sessions, which derive it from the nearest channel-bound ancestor.
- `CronJob.created_by` (optional `ActingFor`): the stamp of the run that
  created the job. Seeded `keepalive`/`genesis` jobs carry the runtime stamp
  (`actor: "runtime"`, owner, internal). Unstamped non-seeded jobs fail at
  fire time.
- `ActingFor` JSON: `{actor, name?, trust: "owner"|"untrusted",
  compartment, origin: {kind: "ingress"|"cron"|"wake"|"runtime"|"approval", …},
  owner_request?: true, origin_actor?}`. `"trusted"`, retired, reads as
  `"untrusted"`. `origin_actor` (ADR-134 D9) marks a chain that started with
  someone else's words: `"visitor"` (a visitor's turn, or a keepalive turn
  answering a post written for one) or `"http"` (the HTTP door). `owner_request` (ADR-100, omitted when false) marks
  the owner's own turn in a conversation others share, capped by the room;
  set only where a turn starts, never carried into another compartment.
  Carried on tool calls, audit events (`tool.call`'s `acting_for`), run-token
  entries, and background-task dispatch; never read from a packet.
- `<workspace>/POLICY.md` (protected, seeded create-once): optional front
  matter (`judge_model`, `review_replies`, `memory_review`: `guests` (default)
  | `always` | `off`, ADR-085 D4), default rules, and
  `## <actor address>` sections. *Always allow* approvals append to the
  actor's section.
- `<workspace>/ACCESS.toml` (ADR-113; protected, seeded create-once at
  creation and at boot): what an untrusted run reaches. `[visitors]` and any
  number of `[contact."<actor address or channel id>"]` sections, each with
  `tools` (built-in names), `mcp` (server ids), `read` and `write`
  (workspace-relative paths), `own` (`<folder>/{conversation}/`),
  `own_max_bytes` (default 10485760) and `ask_owner` (default `false`: whether
  an unlisted call, a call the reviewer finds unclear, and a protected write
  go to the owner or are refused). Unknown keys, `Bash` or `Plan` in
  `tools`, a path that leaves the workspace, and a shared path that contains
  an `own` folder each refuse the whole file; a refused file leaves visitors
  `Read`/`Write`/`Edit`/`Glob`/`Grep`/`Task`/`ChannelRead`/`ChannelSend` and
  `contacts/{conversation}/`. A contact section replaces `[visitors]`. No
  file is the seeded default, which lists no `Workflow` (files seeded before
  0.20.1 do). At first seeding, MCP servers whose definition
  carried `untrusted_ok: true` are listed under `[visitors].mcp`.
- **`ACCESS.toml` version 2: the access matrix (ADR-134).** A file starting
  `version = 2` holds:
  - `[owner.cells]` (the owner's self-denies), `[visitors]`,
    `[actor."<address>"]`, `[members."<channel>"]` (cells hold only in that
    group's turns), `[mine]` (the owner's other pekos, here or on their other computers),
    `[conversation."<channel>"] cap = "least" | "driver"`, and v1
    `[contact."<address>"]` sections, which still replace `[visitors]` whole.
  - Column settings: `clearance` (`owner` | `visitors`), `unlisted` / `unclear`
    (`ask` | `deny`, default `deny`; v1 `ask_owner = true` reads as both
    `ask`), `own`, `own_max_bytes`. Cells go in `[<column>.cells]`, as
    `"<resource>" = "allow" | "review" | "ask" | "propose" | "deny"`, or as
    `{cell, until?, in?}`. The v1 lists (`tools`, `mcp`, `read`, `write`) are
    shorthand for `review` cells; a cell for the same resource replaces the
    entry. Of two cells of one column that name the same resource in
    different spellings, the stricter holds, wherever and as long as either
    would.
  - Resources: a tool (`Fetch`), a part (`Workflow:<file stem>`,
    `Skill:<name>`, `Channel:<action>`, `Agent:as_owner`, `Access:<action>`),
    `mcp:<server>` / `mcp:<server>/<tool>`, `read:<path>`, `write:<path>`,
    `post:<channel or address>`. An MCP tool may be named as its server
    names it (`refund`) or as a call does (`mcp__orders__refund`); both are
    the same row. `mcp:<server>` also covers the `MCP` tool's calls that name
    that server, beside the row for `MCP` itself.
  - Resolution: the actor's column, then `members` in that group, then `mine`,
    then `visitors`; in each, the exact cell, then the kind's. The first that
    names the resource decides, and otherwise the most specific `unlisted`
    applies. A `deny` cell refuses; it is not a call `unlisted` puts to the
    owner. The reviewer is skipped only where the cell that decides the call
    is `allow`.
  - Path rows: a `read:` or `write:` row covers the path it names and what is
    below it. A row that does not run also holds where its path leads; one
    that shares does not follow a link, so share the real folder. The first
    column with a row covering a path decides; in it the longest such row. So
    a folder allowed in a higher column also opens what a lower one keeps
    back in it: *Always*, an approved `Access request` and the sharing screen
    write what was kept back in it into the actor's column too, with the
    `until` and `in` it had. Where that would take more than one cell for one
    thing, they write the strictest, everywhere and for good. For an actor
    with the owner's clearance a row that keeps something back would take it
    away, so there they refuse. When everyone's rules change on the sharing
    screen, what a person it lists had is written into their column the same
    way; where one row for each thing cannot say it, nothing is saved.
    `Access set` writes only the row it is given and says what else that
    opens. An actor has one column, the first one under any of their
    addresses, and changes by another address go there. Path rows hold for
    `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Attach` and the memory files a
    prompt shows. A `write:` row that runs gives reading too, and one that
    does not says nothing about reading. A path a closer `read:` row keeps
    from a run cannot be written either; at the same path each row says its
    own, so `write` with `read` denied is a folder to hand things in to.
    `ask` puts the call to the owner whatever `unlisted` says, `propose` on a
    `write:` row files the change in `kb/inbox/`, and on a `read:` row
    refuses. A protected file is only ever proposed to: a `write:` row that
    covers it may refuse that (`deny`) or take proposals where `unlisted` is
    `deny` (`propose`, `ask`). A conversation's own folder and the folders
    of other conversations are not decided by rows. In `[owner.cells]` and in
    a column with owner clearance a row that does not run refuses those
    tools; `Bash` can still open the file.
  - A column with `clearance = "owner"` gives that actor owner trust: its runs
    get the owner's standing, except the cells its column denies, and never
    `Access:set`. Owner-only tools reach a non-owner only through that
    clearance; a cell allowing one elsewhere refuses the file.
  - `cap = "driver"` lifts a conversation's cap: a run there gets the
    standing of the actor it acts for.
  - `budget = "<dollars>/<day|week|month>"` (ADR-141 D8, not on `[owner]`):
    what each actor the column covers may spend on models through this peko
    per period, resolved like `unlisted` (the most specific column naming
    one). Periods start at midnight, Monday or the 1st in the computer's
    timezone; spend is summed from the usage record. A run acting for that
    actor is refused its next model call once spend reaches the budget (plus
    what the owner allowed on top this period): the conversation parks as
    `visitor_budget` (`parked.json` keeps `actor`, and `declined` once the
    owner said no) until the period starts again, the peko posts one line
    saying when it answers, and the owner gets a request (kind
    `visitor_budget`, id `apr_budget_…`): approve lets that actor spend the
    budget again this period, from what they spent; kept in
    `{data_dir}/runtime/usage/allowances.json` until the period ends. Older
    engines refuse a file with `budget` in it.
  - **A website's visitors (ADR-146), on `[visitors]` only, version 2 or
    later.** `origins = ["https://bakery.example", …]`: the websites whose
    visitors reach this peko through the visitor door (`scheme://host[:port]`,
    lowercase, `https` except for `localhost`); empty or absent keeps the
    peko off the door. `greeting = "<text>"` (at most 300 characters).
    `budget_all = "<amount>/<day|week|month>"`: what all visitors together
    may spend. With none set, both `5.00/day` and `10M tokens/day` hold once
    `origins` is set, whichever is reached first. `new_visitors =
    <n>`: new website visitors a day (default 300). A website visitor
    (`visitor:local:web.<20 characters>`) with no `budget` from any column
    is under both `0.50/day` and `1M tokens/day`. A budget's amount is
    dollars (`1.50`, `$5`) or tokens (`2M`, `500k tokens`, `250000 tokens`:
    named, or with `k`/`M`; in and out together). Dollars are summed from
    the usage record's `cost`, which is absent for a model with no price,
    so only a token budget bounds such a model. Adding an origin is a widening change: by `Access set`
    it waits for the owner's Confirm, and by a file edit the last accepted
    copy stays in force until then. When `budget_all` or `new_visitors` is
    reached the door answers `429` and the owner gets a request (kind
    `visitor_limit`, id `apr_web_budget` or `apr_web_new_visitors`): approve
    allows as much again until the period ends. The count of new visitors
    is in memory and starts again when the engine restarts. Older engines
    refuse a file with any of the four in it. `anonymous = false` (ADR-146
    D11, default `true`): a visitor no one names gets no conversation; the
    door answers `401` with `"limit": "sign_in"` to a session without an
    identity token or a PekoHub door token, and to an anonymous visitor's
    earlier token. Engines before 0.18 refuse a file with it.
    `identity_key = "<base64>"`
    (or a list of them, while rotating): Ed25519 public keys (32 bytes,
    standard or URL-safe base64). A session that carries an `identity`
    token signed with one (`alg` `EdDSA`; `sub` the customer's id, 1–128 of
    `[A-Za-z0-9._+@-]` not starting `web.`; `aud` the peko's handle or a list
    holding it; `exp` at most a day away; optional `nbf`, `name`) is the
    visitor `visitor:local:<sub>` until `exp`. Not settable through `Access
    set`. Older engines refuse a file with it.
  - **Version 3: tags (ADR-144).** A file starting `version = 3` may also
    hold `rank = ["<tag>", …]` (highest first; `member`, `mine`, `visitor` are
    the facts, `owner` is above every tag and never listed), `[tag.<name>]`
    columns (labels: lowercase letters, digits and `-`, at most 32, not a
    fact's name; settings and `[tag.<name>.cells]` as any column) and
    `tags = ["<name>", …]` on `[actor."<address>"]`. A label the rank leaves
    out sits just above `member`; a new one made by `Access` is written into
    `rank` there. Resolution walks the actor's own cells, then its tags in
    rank order (`member` only in that group's turns, `mine` only for the
    owner's other pekos); the first layer that sets the resource decides,
    and the walk ends at the first layer setting `clearance` (below an
    owner clearance the owner's column stands in). Settings come from the
    highest layer that sets them. With no labels and no `rank`, this is the
    version-2 order. `hook:<id>` cells (`allow` | `deny`) say whether a turn
    hook runs for an actor (ADR-144 D8). Engines before version 3 refuse the
    file. Importing under another owner keeps tags without `clearance` or a
    risk-table power.
  - Beside the sessions (`<local>/`): `access_pending.json` (cards waiting:
    `{id: "acc_…", kind: change|request|hand_edit|hook|undo, by, changes, summary,
    risks, why, text?, words?}`; a `hook` card's `text` is the hook id, an
    `undo` card's the id of the change it takes back),
    `access_log.jsonl` (applied changes with the text before and after, for
    `undo`, plus `words` (the owner's sentence) and `touched` (`layer|resource`
    keys) for `Access show`'s explanation), and `access_last.toml` (the last copy the runtime
    accepted). A `change` or `request` card is judged again when it is
    confirmed: where it has a risk or opens a row it does not name, nothing
    is written and a card with a new id takes its place. A hand edit that
    widens someone's reach, or a file that does not parse, leaves `access_last.toml` in force and files a `hand_edit`
    card, whose id is made from the file's text. While it waits, every other
    change of the file is refused with a message that names the card. Confirm
    accepts the file only with the text the card was made from, and only if
    it parses; deny puts `access_last.toml` back. The card goes when the file
    is as it was accepted, or gives no one more. A file taken away counts as
    the seeded one. An import writes the file and `access_last.toml` together.
    No file tool writes any of these, or `ACCESS.toml`, for
    any run.
  - `board_stamps.json` (also `<local>/`; also keeps, as `<session>|<todo>`,
    the stamp of the run that gave a todo its `checkAt`): the stamp of the run that last
    claimed or updated each board item, `{"<channel>|<item>": {…ActingFor,
    at?}}`, the newest 500 by `at` (when it was recorded; an entry without
    it is the oldest). A check-in on the item acts for it, capped at the
    check-in job's own stamp (ADR-134 D2 rule 4).
  - `<runtime>/remote_owners.json`: what the directory last said of each
    peko on PekoHub this computer knows, `{"<hub id>": {owner, runtime}}`.
    Refreshed when the tunnel connects and hourly, and on every directory
    answer. A peko there counts as `[mine]` when its owner is this peko's
    owner and its runtime is a computer on the owner's device list
    (ADR-111). `access_shown` for one actor carries `mine`.
  - Importing a snapshot under another owner drops `[mine]`, `[members]`,
    `[conversation]`, every `clearance`, and the risk-table cells of the
    visitors, actor and contact columns (ADR-134 D16), and audits the list
    as `principal.snapshot_access_reset`.
  - IPC (the peko's owner): `access_show {principal_name, actor?}` →
    `access_shown {matrix}`; `access_set {principal_name, changes, confirm?}`
    and `access_undo {principal_name, id?}` → `access_set_result {applied?,
    summary, risks, needs_confirm}`. Both changing requests come from this
    computer only, not an API key. A paired phone has the same three as
    device verbs `access` / `access_set` / `access_undo` (`peko` names it). `approval_list` shows held changes and
    requests with `kind: "access_change" | "access_request"`; deciding one
    also needs this computer or the phone.
- **`origin_actor` on a stamp (ADR-134 D9)**: `"visitor"` when the run's chain
  started with a turn acting for a visitor. It is set when another peko's
  post starts the turn and that post did not say it was written acting for
  its owner, and it is inherited by derived runs. It is compared when a post
  is steered into a running turn, and recorded in the ledger. A post gains
  `acted_for: "owner" | "visitor"` when a peko's turn writes it
  (`ChannelSend`, a group reply); a missing value counts as `visitor`, and
  the nightly memory pass's posts say `visitor` too.
- `<workspace>/<own>/<channel id>/` (ADR-113 D5; default
  `contacts/<channel id>/`): one conversation's own folder, created on first
  write and reachable only by runs in that conversation (and owner runs). Its
  `NOTES.md` (`notes.md` before ADR-147) rides that conversation's tail as the
  "This conversation's notes" section, first 4096 bytes.
  `BRIEF.md` (`brief.md`, then `OWNER.md`, before) holds the conversation's
  briefs: what turns in other conversations recorded for this one with
  `ChannelSend` `brief`. Entries are appended, never rewritten, each under a
  heading the runtime writes: `### <time> UTC — your owner's word, from your
  conversation with them`, or `— not your owner's word, from your turn for
  <who> in <conversation>` (`from your own work (the nightly memory pass)` when
  that pass sent it). A line of a brief that starts with `#` is set
  back with a backslash, so no text makes itself an entry. Text before the
  first heading is a brief from before entries had headings and counts as the
  owner's. The newest entries (4096 bytes) ride the same section, ahead of
  the notes; an owner's turn in a conversation is shown its briefs too. Any other `.md` file in the folder whose frontmatter has a
  `description` is listed one line each in "This conversation's other files"
  (4096 bytes, newest kept past that). This holds for a group's folder as for
  a DM's. Older names are read when the new one is missing and renamed at
  boot. The runtime appends to `BRIEF.md` and an owner's run, other than the
  nightly memory pass, may edit it; a write by a turn acting for anyone else is refused, under
  the old names too and whatever the name's case.
- `<workspace>/kb/inbox/<compartment>/<ts>-<path>.proposal.md`: a non-owner
  run's write to a protected file, with the proposer's stamp and the change.
  The same directory holds the `kb/MEMORY.md` and `kb/CONVENTIONS.md` lines a
  scheduled owner run could not source to the owner (ADR-080 D4, D8), or that
  the reviewer did not find supported by their sources (ADR-085): a list of
  held lines with their reasons, filed under the conversation each one cites
  (uncited, unknown-source and reviewer-held lines under the run's own
  compartment, `internal`). Runtime-written only; at most 50 per
  compartment.
- `<workspace>/kb/memory/**/<name>.md` (ADR-129): one memory per file, in any
  directory under `kb/memory/`. The file opens with a frontmatter block:
  `description` (one line, shown in every prompt, cut at 200 bytes) and
  `source` (what a `(source: …)` group holds in `kb/MEMORY.md`,
  comma-separated). The body is the fact. Every render lists each file that
  has a `description` as `- <name>: <description>`, `<name>` being the path
  under `kb/memory/` without `.md`, in a `## Your memories (kb/memory/)`
  section of the `<runtime-context>` tail message, for runs that may read the
  file. The lines are capped at 8 KiB; past that the most recently changed
  files are listed and the rest counted. The nightly pass, which cannot delete
  a file, puts `outdated: <why>` in place of the `description` of one that no
  longer holds, so it is not listed. The tree is protected (only owner
  runs write it), and a scheduled owner run's write is screened as one entry
  with the frontmatter's sources (ADR-080 D4, ADR-085). Symbolic links are
  not followed; depth is limited to 4 directories. The scaffold seeds
  `kb/memory/README.md`, which has no `description` and is not listed.
- `<workspace>/kb/archive/YYYY-MM.md` (ADR-136 D4): what the tidy-up after the
  nightly pass took out of `kb/MEMORY.md`, appended by the runtime, one line
  per entry: `- YYYY-MM-DD | merged into E<n>#<hash> | <entry>`,
  `- YYYY-MM-DD | retired (<reason>[, <by ref or owner event>]) | <entry>`
  (reasons `superseded`, `changed`, `wrong`, `done`), or
  `- YYYY-MM-DD | retracted (by "<the Retracted line's words>")`, which keeps
  no words of the entry. `<entry>` is the entry flattened to one line, its
  sources included. Entries moved to a memory file are not listed. Protected
  (only owner runs write it); never in a prompt; the tidy-up reads its last
  4 KiB, and for 14 days a scheduled run's write that adds back an archived
  entry (character-pair similarity ≥ 0.8) is refused. The tidy-up's write is
  recorded in the change log as a turn `memory-tidy-<timestamp>` (ADR-117),
  and as a `memory.tidy` audit event.
- A `posted` channel event may carry `notice: {"code": …, "args": {…}}`
  (ADR-148): the post is the runtime's own notice, written in the author's
  place. Codes: `reply_withheld`, `budget_spent` (`until`),
  `member_budget_spent` (`until`, `who`; in a group, for that member only),
  `conversation_paused` (`until`, when it is a timeout), `approval_needed`
  (`id`, `peko`), `secret_requested` (`id`, `peko`), `model_unusable` (`peko`,
  `reason`: `key_refused`, `no_key` or `no_model`; its scheduled jobs try once
  an hour until that is fixed; with `job`, a job's name, only that job cannot use
  the model it is set to); times are RFC 3339. `text` is the same notice in
  English. Omitted when absent; a reader that does not know the field shows the
  text. `principal_log` rows and the visitor door's
  `post` events carry the same `notice`.
- `<workspace>/kb/REFLECTION.md`: how the nightly pass reflects. The pass's
  message carries it whole (4 KiB at most) after the runtime's own steps. Seeded
  at creation; a missing file reads as the seeded text, an empty one means no
  reflection. Protected (only owner runs write it).
- `<workspace>/kb/dreams/YYYY-MM-DD.md` (ADR-080 D7): the nightly memory pass's
  reflections on how the principal worked, one file per night, each lesson
  ending with `(source: …)`. Cold: never injected into a prompt. Protected (only
  owner runs write it). The scaffold seeds `kb/dreams/README.md`.
- `<local>/approvals/apr_<12 hex>.json`: an owner-approval request
  (`call`, `reason`, `created_at`, `expires_at` (24 h), `status`:
  `pending`|`approved`|`denied`, `digest` of tool + arguments, and optional
  `grant: {kind: "tool"|"mcp"|"read"|"write"|"part", value}` when the call was not
  listed in `ACCESS.toml` (ADR-113 D10), or a row there says `ask`: *always*
  allows it for that actor there. For a call that uses a part (one workflow,
  one tool of an MCP server) the grant is that part. One for a whole server
  or tool keeps the rows that hold parts of it back). Removed 30 days after `expires_at`, decided or
  not. At most 5 pending per conversation, tasks handed
  to the owner (ADR-100) not counted. The owner
  lists and decides them over IPC: `approval_list {name}` →
  `approval_list {name, approvals: [{id, actor, actor_name?, trust, summary,
  reason, created_at, expires_at, kind?}]}` (pending only, oldest first), and
  `approval_decide {name, id, approve, always?}` → `approval_decided {id,
  approved, message}`; both refuse callers without the owner's
  `ManageSettings` (`[forbidden]`). `kind: "owner_task"` (ADR-100) marks an
  `Agent` `as_owner` call: `summary` is its whole brief, `reason` says where it
  was asked ("in “repo-team” (4 members)"), and `always` is refused. The
  tunnel's `PekoApproval` carries the same optional `kind` (ADR-099 D1).
- `Permission::Trusted` (`"trusted"`) is retired (ADR-113 D1). It still
  parses in an old `peko.toml`, confers nothing, and is refused when
  granted. At boot each named actor's grant becomes a `[contact."<address>"]`
  section in `ACCESS.toml` (`[visitors]` plus the `MCP` tool and every MCP
  server) and the grant is dropped. `trusted` in an older record's stamp
  reads as `untrusted`.
- IPC `principal_send` / `principal_send_stream` take an optional
  `send_as: {actor: "visitor:<id>", name?}` (ADR-113 D7): the message is
  from that visitor (`visitor:local:<id>`; ids are 1–128 of letters, digits
  and `. _ + @ -`), in the visitor's own DM and at untrusted trust. Accepted
  only from an operator caller holding the owner's `ManageSettings`;
  each use writes a `principal.visitor_vouched` Security audit event.
- MCP definitions carry `untrusted_ok` (retired by ADR-113: read only when
  `ACCESS.toml` is first seeded, then ignored) and the reserved
  runtime fields `acting_for` / `acting_for_trust`; the retired reserved field
  `peer_id` is replaced by `acting_for`. Workspace hooks receive
  `PEKO_ACTING_FOR` and `PEKO_ACTING_FOR_TRUST`.

---

## A peko's name and handle (ADR-142)

A peko's handle is `name` in `peko.toml` (its folders, its PekoHub
address); its display name is `[identity] display_name`, which
`PrincipalUpdate.display_name` sets (`""` clears it, and the handle is
shown) and `PrincipalSummary.display_name` carries when set. It crosses
computers as `displayName` in `instance_announce` (always sent, `null`
when none), PekoHub's directory answers carry it, and each computer keeps
it on the peko's entry in `runtime/actors.json` (`display_name`, set by
the peko's own computer at load and on change, by others from the
directory at first contact and in the hourly refresh). `ChannelInfo`
`people[].display_name` and the phone's conversation and author names use
it; the handle stays in `name` and in every mention and address.

Its bio (`[identity] description`, at most 300 characters) crosses the same
way since 2026-12-15: `description` in `instance_announce` (always sent,
`null` when none; sent again when it changes). PekoHub keeps it and answers
it with the name, in the clear, so a peko's profile on another computer
shows it.

IPC `PrincipalRename { name, new_name }` (local owner; `stable`) answers
`principal_renamed { old_name, principal }` or an error: `[busy]` while the
peko's setup hasn't finished, its main-session turn runs, or it is
answering in a conversation; `[conflict]` when the new name is taken here.
The peko's folders `pekos/<name>` and `data/pekos/<name>` move, `name` in
`peko.toml` changes, and `[identity] display_name` changes when it was the
old name. In its Local tier:

- `instance_key`: the name its PekoHub instance id is made from
  (`uuid_v5(runtime_did + ":" + key)`), written on the first rename so the
  instance keeps its id;
- `former_names.json`: `{ "former": [{ "name", "until": "YYYY-MM-DD" }],
  "display": [...] }`: former handles and former display names, newest
  first, at most 3 of each. For 30 days after `until` the identity section
  says what the peko was called. A display name change is recorded
  whether it came through `PrincipalUpdate` or a hand edit of `peko.toml`.

The journal (`kb/journal/<date>.md`) gets a "Handle changed: from … to …"
or "Name changed: from … to …" line.

## Usage record (ADR-141)

`{data_dir}/runtime/usage/<YYYY-MM>.jsonl`, one file per UTC month, one line
per model call any peko on this computer makes, appended when the call is
charged to the peko's quota meter:

```json
{ "v": 1, "at": "2026-12-04T08:15:02Z", "peko": "<local id>", "model": "haiku",
  "usage": { "input": 18234, "output": 412, "total": 18646, "cache_read_input_tokens": 16000 },
  "cost": 0.0041,
  "acting_for": { "actor": "user:hub:…", "trust": "untrusted",
                  "compartment": { "kind": "conversation", "channel": "chan_…" },
                  "origin": { "kind": "ingress", "channel": "chan_…" } } }
```

- `model` is the configured model's catalog id; the wire model id when the
  call went to a model the provider wasn't built from.
- `usage` is the call's `TokenUsage` as the session log writes it.
- `cost` is US dollars at the model's price when the call was made; `null`
  when the model has no price (not the same as free).
- `acting_for` is the run's acting-for record as the tool ledger writes it.
  The policy reviewer writes the record of the call or reply it reviews, and
  compaction the record of the run it compacts. `null` for the memory
  tidy-up, the memory claim review and every MCP sampling call; reports count
  those as the owner's.
- No prompt, reply, tool name or person's words.

`{data_dir}/runtime/usage/started` holds when recording began (RFC 3339): the
engine writes it at start if it is missing. A failed write is logged and never
fails the call.

Use from before then is read once from the loaded pekos' session logs (D6),
in the background at start, into `{data_dir}/runtime/usage/<YYYY-MM>.sessions.jsonl`
(the same line shape, `acting_for: null`, `model` the catalog id when exactly
one entry has the logged wire name, cost at today's price). Each file is
written whole; `{data_dir}/runtime/usage/from-sessions` marks it done. Reports
read both files of a month. Calls made outside a session (the policy
reviewer, the memory tidy-up) are not in any log.

IPC `UsageReport { from, to, tz?, by?, peko?, model? }` (local callers only,
`stable`) answers `usage_report_result { rows, total, estimated_before? }`:
`from` / `to` are days (`YYYY-MM-DD`, both included) cut in `tz` (an IANA
name, UTC when absent); `by` is up to two of `day`, `model`, `provider`,
`peko`, `who` (`owner` for owner runs and `null` records, else `person`,
`peko` or `group`), `actor`, `conversation`, `origin`. Each row has `keys`
and `labels` by grouping name, `calls`, `input`, `cached`, `output`,
`cost_usd` and `unpriced_calls`; rows are sorted by cost, then tokens.
`peko usage` prints it.

---

## Models a peko has used (`seen_models.json`)

`{config_dir}/pekos/<name>/seen_models.json` is
`{ "version": 1, "models": ["<model id>", …] }`: the configured model ids the
peko's root runs have called, sorted. A model's id is added the first time one
of those runs calls it, and that call's `model.selected` audit event is a
`Warning` with `first_use: true`; later ones are `Info`. The file is only a
memory of what was reported: when it is missing or unreadable it starts over
and each model is reported once more. `.peko` snapshots carry it with the rest
of the workspace.

---

## Tool ledger (ADR-079)

`{data_dir}/pekos/<name>/local/ledger/ledger-YYYY-MM-DD.jsonl`
(`LocalLayout::ledger_dir`): one hash-chained, append-only file per UTC day
(dir 0700, files 0600, every line fsync'd). Only the dispatcher writes it;
`Write`/`Edit` refuse the directory at every trust level. Not packed into
`.peko` snapshots; an imported principal starts a new chain.

Every line carries `seq` (monotonic across days), `prev` (the previous line's
`hash`; the first line's is 64 zeros), and `hash`. The hash covers the line's
exact bytes up to `,"hash":"sha256:<hex>"}`, which replaces the record's closing
brace. A chain opens with a `genesis` record (`principal_id`). A torn final
line is closed with a newline on reopen and skipped.

Each tool call writes a `start` before it runs and an `end` after:

```jsonc
{"v":1,"kind":"start","ts":"…","call_id":"call_<uuidv7>","run_id":"…",
 "tool_call_id":"toolu_…","parent":{"kind":"task","id":"Bash:…","call_id":"call_…"},
 "principal_id":"…","principal_name":"…","agent_id":"did:…","session_id":"<uuid>",
 "acting_for":{…},"tool":"Bash","action":null,"source":"builtin",
 "params":{…},"params_digest":"sha256:…","seq":12,"prev":"sha256:…","hash":"sha256:…"}
{"v":1,"kind":"end","ts":"…","call_id":"call_…","outcome":"ok","duration_ms":1840,
 "exit_code":0,"result":{"excerpt":"…","bytes":48211,"truncated":true},"seq":13,…}
```

- `parent` (optional): `{kind:"task", id, call_id?}` for a background body,
  `{kind:"workflow", call_id}` for a workflow callback, `{kind:"approval", id,
  call_id?}` for an approved replay.
- `source`: `builtin`, `mcp:<server>`, or `unavailable` (unknown tool).
- `params`: redacted (runtime-held secrets → `[secret:<label>]`, sensitive keys
  and credential shapes → `[redacted]`); string leaves capped at 2 KiB, the whole
  at 8 KiB (`{_truncated, bytes, preview}` beyond). `params_digest` is computed
  over the unredacted params and equals the global `tool.call` digest.
- `outcome`: `ok`, `error` (also a tool-reported `"success": false`, e.g. a
  non-zero Bash exit), `cancelled`, `floor_denied`, `policy_denied`,
  `awaiting_owner`, `proposed`, `detached`. A `detached` end carries `task_id`;
  a second end with `"late": true` follows when the background body finishes.
- `result.excerpt`: redacted; process output keeps the last 2 KiB of stdout
  and of stderr (`[stderr]` separator), other results the first 4 KiB.

The global audit log gains `ledger.checkpoint` (`principal_id`, `seq`, `hash`;
hourly and at shutdown), `ledger.pruned` (`principal_id`, `seq`, `hash` of the
last pruned line, `before`), and `ledger.write_failed` (Security). Its
`tool.call` details add `call_id`, `run_id`, `tool_call_id`, `parent`, and
`outcome`.

`peko.toml` `[governance] ledger_retention_days` (positive, default 90)
sets how many days are kept. The retired `[governance] audit` level
(`all`/`commands`/`none`, never read) is ignored on load and not written back.

Retired with this ADR: per-task files under `{data_dir}/async_tasks/` (a
write-only, cross-principal record with plaintext params) and
`CompletionEvent.output_path`, which pointed at them. Existing
`async_tasks/` directories are no longer written or cleaned; delete them by hand.

---

## Static page releases (ADR-162)

All six requests carry a request ID. Only the local terminal may call
them. The engine signs Hub calls as the registered computer.

| Request | Inputs | Result inside `page_result.result` |
|---|---|---|
| `page_list` | none | `{account, domain, publishing, pages}` |
| `page_preview` | absolute `path`, optional `spa` | `{preview}` |
| `page_history` | `address` | `{versions}` with ID, activation, expiry, current flag, file and byte counts and SPA flag |
| `page_restore` | `address`, `version`, optional `confirm` | review or `{page}` |
| `page_publish` | absolute `path`, optional `spa`, one of `slug` or `replace`, optional `confirm` | review or `{page}` |
| `page_remove` | `address`, optional `confirm` | review or `{page}` |

A page carries `id`, `generation`, `url`, `state` and `bytes`. The states are
`live`, `offline`, `pending` and `hidden`. An existing address can be given
as a URL or page ID. A review is `{review, digest}` with an additional
`preview` URL for new files. Show the full review
and return its digest in `confirm` with unchanged inputs after consent.
A mismatch requires a new review. Errors use the usual IPC error packet.

For the Page tool the engine saves `_page_digest` in the approval record
of kind `page`. It is internal to the replay. The engine keeps at most eight local preview
snapshots for up to ten minutes each. No upload URL travels over IPC.

## Built-in tool names and availability

Native tools use exact PascalCase names, including Session, ModelList, and
RoleCatalog. Old spellings are not dispatch aliases; historical JSONL records
are unchanged. Persisted cron/workflow calls must use the canonical names.
Agent uses role; Session uses agent_name and title. IPC operation tags, actions,
parameter names, and Rust configuration keys retain their own spelling.
Every principal can use every registered tool; there is no tool allowlist.

Task, Plan, Cron, and Async now bundle their operations under required action
fields (for example `{tool_name:"Task", params:{action:"create", subject:"review"}}`).
Former per-action tool names are not registered and are not dispatch aliases.
Update persisted cron invocations, workflows, and exact hook selectors to the
new tool name and supply action in params. Historical JSONL records remain intact.
Session rejects fields outside the selected action. Tool audit details add an
`action` string (a declared default when omitted, or null if absent/undeclared), while parameters remain hashed.
Storage formats for todos, plans, async receipts, and cron jobs are unchanged.

Cron action create now advertises the already-supported `one_shot` boolean; it continues
to set `delete_after_run`, and at/delay schedules remain one-shot automatically.
Workflow nesting depth remains internal run-token metadata rather than a public
tool parameter. No persisted schema or snapshot format changes are required.

Agent/Session calls reject unknown, irrelevant, null, and out-of-range arguments
before resolving runtime dependencies or mutating storage. Agent still defaults
to new; compact retains its session model and refuses a supplied model field.
Session move returns its effective destination path when target is supplied,
including when combined with title or page_limit. Historical JSONL is unchanged;
no storage migration is required.

## Cron interval audit timing

Cron action trigger's returned `run_id` is the persisted `CronRun.id`. Admission writes
the open row before returning the ID or spawning work; timer/manual coalescing
reuses that row. History and audit completion keep the same ID. Storage and
wire shapes are unchanged.

A `cron.nudge` audit event (ADR-086) records a peer post bringing a principal's
attention keepalive forward: `job_id`, `channel` (`pending` when applied after
an in-flight turn), `last_turn`, and the new `next_run_at`. No schedule field
is added; `next_run` simply moves earlier.

`cron.result` details retain status, error and execution `duration_ms`, and add
RFC3339 `scheduled_at`, `finished_at`, `next_run_at`, and integer
`skipped_interval_slots` for `Every` jobs (null otherwise), and boolean
`catch_up`. The slot count is the number of grid points omitted between the
fired scheduled slot and the new `next_run`, excluding both endpoints. It
includes overdue slots from late admission or execution; it does not count
failed turns or missed world reads. Run history and schedule storage formats
are unchanged. A same-job in-flight fire does not create another history row.
After a successful run that finished on or past its next slot, `next_run` is
the latest such slot (`catch_up: true`), so the job runs once more right away;
earlier overdue slots are skipped, never replayed. Failed runs skip to the
next future slot.
For an async run still `running` after the completion wait budget, `finished_at`
is null. `wait_finished_at` marks the end of that wait; `duration_ms` is its
duration. These fields do not fabricate task completion or full task duration.

A `Cron` schedule with no occurrence left (an expression whose year has
passed) gets a `next_run` a century away after its last fire, like a one-shot
time that has passed; creating a job on such an expression, or changing one to
it, is refused. A run that crashes ends as `failed` with the reason in `error`,
as does one whose outcome could not be recorded; a job whose schedule cannot be
read is parked the same way after that failure.

## Anthropic-compatible prompt cache markers

With `ChatOptions.cache_retention` enabled, provider requests mark the system
text block, final tool definition, and final message's trailing text block.
A plain-text message tail is represented as
`[{"type":"text","text":"…","cache_control":{"type":"ephemeral"}}]`
so the breakpoint survives text-only conversion. Long retention also emits
`"ttl":"1h"`. Disabled caching retains the plain-string tail and emits no
markers. Earlier messages and tool-only tails retain their existing shapes.
These are provider request fields; session JSONL remains unchanged. A marker
requests caching but does not guarantee a hit from a compatible endpoint.

## Cron Send history after daemon restart

When a new daemon first opens a principal's cron schedule, unfinished
`running` rows whose owning job is a `Send`, or a `SpawnTool` without an
attached task id, become `interrupted`, with `finished_at` and an error stating
that the interrupted outcome may be partial. A `SpawnTool` row whose attached
task is missing from the new process's registry becomes `interrupted` the same
way (the hourly janitor still closes a task purged at any other time as
`failed`). The owning job's last status becomes `interrupted`; its failure
counter is left alone, since a restart says nothing about the job's health.
Authored enablement, next due time and run count are retained. Existing
terminal history retains its lifecycle.

A fire whose tool fails because the job's previous work is still in flight
(`has an active run in flight`, e.g. an `Agent` child that outlived its run's
timeout) is recorded as `skipped` and likewise leaves the failure counter
alone. `success` resets the counter; every other terminal status (`failed`,
`timed_out`, `cancelled`) bumps it toward `max_retries`
(`peko_cron::status_resets_failures`), where the job is disabled. A turn that
an outage, a quota or a spent budget ended is `deferred`, not `failed`, and
leaves the counter alone.

`model_unusable` is the status of a fire whose model cannot be used until
someone changes its key or the model: the provider answered 401 or 403 (a 403
about a quota is `deferred`), or does not offer the model (404), or said either
with a 400 in words known to be its own (`peko_provider_api::refusal`), there is
no key, or no model in the catalog. It is given only to message jobs and `Agent`
tool jobs. It counts too, but at `max_retries` the job stays enabled and slows
down (`CronJob::waits_for_model`, derived from `last_status` and
`consecutive_failures`; no field is added): `next_run` is the schedule's first
time at least an hour after the fire. A one-shot does so from its first refused
fire: it is not deleted, tries an hour after each fire, and goes once it runs, or
once a refused fire has sent a message with `ChannelSend`, which another try
would send again (`genesis` is deleted, and boot arms it again). A try whose
message still waits unanswered at the end of the session adds no second copy. A `quiet`, `deferred`, `interrupted`,
`skipped` or `stopped` fire after it leaves `last_status` as it is, and a run
that ended so is followed by the next hourly try, `success` ends it, and an ordinary failure starts the count again at 1. The first job of
a peko to slow down posts the `model_unusable` notice to its owner; others do
not while one is slowed, across restarts. Jobs that name a model of their own
(`Send` `model`, `Agent` `params.model`) are counted apart, by that model. The
poll brings slowed jobs forward when the model's id, catalog entry or key differs
from what the refused run used (compared in memory, so each is also brought
forward once after a restart): an interval job and a one-shot past its time fire
at once, a cron job at its next regular time. Peer posts
do not bring a slowed keepalive forward.

Up to 0.20.0 such a job was disabled instead. The boot pass turns `keepalive`,
`memory` and `round` on again, with `consecutive_failures` 0, when the job is disabled
at its limit with `last_status` `failed` and one of the runs that got it there
met a model that could not be used, or an outage. It leaves a job off whose last
`Cron` `update` of `enabled` in the tool ledger paused it, and every other job.

Recovery is once per
schedule path in that daemon, shared across principal-id/DID aliases and engine
clones; subsequent opens cannot reap a live Send turn. There are no new wire
or storage fields. This clears stale coalescing state so ordinary due polling
can continue. It does not undo, certify, or deduplicate interrupted side effects.

## Principal bootstrap completion (ADR-054)

`peko.toml` retains the existing `boot_state` values: `provisioned`,
`defined`, `genesis_pending`, and `organized`. `organized` records a finalized
successful genesis run; it does not certify the quality of self-organization.
The cron engine writes it after finalizing history and reaping the bootstrap
one-shot. The transition reads the current authored configuration under the
workspace file lock, replaces it atomically, then publishes the in-memory
boot state. A stale seeding pass cannot rewind `organized`.

The CLI waits for both successful finalized `genesis` history and the persisted
marker. One-shot deletion alone is not completion evidence: cron still reaps
`genesis` on all outcomes. At boot, unfinished principals with missing or failed
genesis jobs get a fresh one-shot. Finalized success recovers an interrupted
completion write and removes any remaining bootstrap job before handing cadence
to the principal. Organized principals' authored schedules are not re-seeded.
Before completion, an enabled, non-self-deleting recurring Send counts as a heartbeat only when
targeted at the trunk (`origin_session` absent or the trunk id); both `Every`
and `Cron` schedules count. Peer-session reminders do not count, nor does the
daily `memory` job.

**Daily memory maintenance (ADR-080).** Every principal's schedule gets one
recurring `memory` job (every 24 hours, `when: "quiet"`, trunk `Send`, runtime
stamp) the first time the boot pass sees it, whatever its boot state. The ids the runtime has
seeded live beside the schedule in `local/cron/seeded_jobs.json`
(`{"jobs": ["memory"]}`); a recorded id is never seeded again, so a principal
that deletes or replaces the job keeps it that way. A job the principal already
named `memory` is kept and only recorded. The seeded job stores a fixed marker
message, not the brief; the cron engine writes the current brief into the turn
when the job fires, so brief changes reach existing principals. A `memory` job
still carrying the full brief text an earlier build stored is read the same
way; any other message is the principal's own and is sent as written. Such a
job with no `when` is read as `quiet` (rev 3). The job's turn, the agents it
starts, and the turns that go on from them may call only a fixed list of tools
(`MEMORY_RUN_TOOLS` in `security/floor.rs`), none of which runs a command.

**Rounds.** The boot pass seeds one `round` job (every 10 minutes, `when:
"attention"`, a marker message the engine replaces with the brief) the same way,
recorded in `seeded_jobs.json`. A due fire runs a turn only when something
happened that `activity.json` has not seen, it has been calm for 10 minutes (or
30 have passed since the first of it), and the last round is 30 minutes old;
other fires are recorded as quiet ticks. It runs in its own session, id
`root:round`, `/round` in the tree, with root's role and the limits of the
`memory` job's turn.

**Welcome.** When a new principal's first turns are done (its `genesis` turn,
or the `setup` turn after it when its definition lists setup steps), the cron
engine seeds a one-shot `welcome` job (trunk `Send`, runtime stamp, deleted
after it runs) and records `welcome` in `seeded_jobs.json`, so it is never
seeded again. When it fires, the engine opens the owner's DM with the principal
if the owner hasn't written yet and runs the turn there; the reply is posted to
that DM as the principal's first message.

**Per-job model.** A `Send` action may carry `model` (a configured model id,
omitted when unset); each fire's turn runs on it instead of the principal's
pinned model. `SpawnTool` actions have no model. Older schedules read
unchanged.

**Quiet ticks (ADR-083).** A `Send` action may carry `when` (`always` |
`attention` | `quiet`, omitted when unset). A due `attention` fire with nothing waiting and
a last turn under an hour old (a day for the seeded keepalive) writes no run row: it sets the job's `next_run`
and `last_status: "quiet"` and leaves `last_run` (the last turn), `run_count`
and `consecutive_failures` alone. A `keepalive` job with the runtime's tick text
and no `when` is read as `attention`. The seeded keepalive now stores
`when: "attention"`. A due `quiet` fire (ADR-080 D9; interval or cron schedules
only) is held while the principal's last activity in `idle_activity.json` is
under 4 hours old, up to 12 hours past its due time (the schedule's next slot
after `last_run`, else after `created_at`). A held fire is recorded the same
way as a quiet tick, with `next_run` set to when it may run.

**Plan check-ins (ADR-084).** A plan node (`plans/<plan_id>.jsonl`) may carry
`checkAt`, an RFC 3339 UTC time, omitted when unset. Records without it read
unchanged. Completing a node clears it. A ready or in-progress node with a future
`checkAt` does not count as waiting for an `attention` fire; a node whose
`checkAt` passed after the job's `last_run` does, once.

**Idle schedules.** `Idle` jobs read principal activity from
`<runtime_dir>/idle_activity.json`, a map of runtime `PrincipalId` to the
RFC 3339 time someone last talked to the principal: an ingress turn starting
or ending, or a message queued for a busy session. Cron turns, completion
wakes, and other principals' posts do not count. A principal with no entry
counts as active since daemon start. An `Idle { minutes }` job is due when
the principal has been quiet that long and the job's `last_run` predates the
last activity, so it fires once per quiet stretch.

## Principal avatar (`identity.avatar`)

`peko.toml` `[identity] avatar` names one of the bundled avatar presets as
`<set>:<id>` (`"garden:aloe"`; the pictures ship with Peko Chat under
`desktop/public/avatars/garden/`, listed in its `index.json` and in
`principal::config::AVATAR_PRESETS`), or holds a legacy emoji or short
monogram (`"🦊"`, `"AB"`). Either way it is at most 32 bytes, no whitespace
or control characters, and never an image URL — clients must not fetch
remote content to draw a peko. A peko created without an avatar (from the
CLI, or a seed that has none) gets a preset picked at random by
`PrincipalManager::create`. `principal_update { avatar }` sets it (`""`
clears it; anything else is checked by `principal::config::validate_avatar`
and refused with `[bad_request]`), and `principal_list` / `principal_get`
summaries carry it as `avatar` (omitted when unset). It travels in `.peko`
snapshots with the rest of `peko.toml`. Clients draw a preset they know as
its picture, any other value as text, and a peko without one from its name.

An avatar may also name an uploaded picture as `img:<hash>` (ADR-137): the
first 16 bytes of the picture's SHA-256 in lowercase base32 without
padding, 26 characters. The picture is a 256×256 PNG, or a JPEG when the
PNG would be over 40 KB, kept as `avatar/<hash>.png` or `.jpg` in the
peko's shared folder; only the current one is kept, and it travels in
`.peko` snapshots (`avatar` is in `WORKSPACE_DIRS`). IPC:

- `principal_avatar_set { name, image }` takes base64 image bytes (PNG,
  JPEG or WebP; one packet, so at most about 56 000 characters), makes the
  picture (`principal::avatar::make`), keeps it and answers
  `principal_updated`. `principal_update { avatar: "img:…" }` is refused
  unless the peko keeps that picture; setting any other avatar deletes the
  kept picture.
- `avatar_prepare { image }` makes a picture without keeping it and
  answers `avatar_picture { hash, content_type, image }` (for the PekoHub
  account picture).
- `avatar_get { hash, name?, principal_did?, runtime_id?, hub_id?, public }`
  answers `avatar_picture` from this computer's pekos, then
  `cache/avatars/` (50 MB, least recently used out first), then the peko's
  computer (`tunnel_avatar_get` / `tunnel_avatar`), then PekoHub's copy
  when `public`. A miss is remembered for 10 minutes and answered
  `[unavailable]`. Both requests are for callers on this computer only.

`PrincipalManager::create` and a snapshot import replace an `img:` avatar
whose picture is missing with a random preset; a seed never carries one.

## Principal agent run limit (ADR-067)

`peko.toml` configures admission in the existing governance table:

```toml
[governance]
max_running_agents = 20
```

The positive integer defaults to 20 when omitted, including when the entire
`governance` table is absent. Zero is rejected. The file is read again at the
start of each turn. At the limit an `Agent` spawn fails at once
(`ConcurrentLimitExceeded`); a message arriving in a conversation waits for a
free slot and is answered when one opens. Legacy `max_delegation_depth`
is ignored on load and never written back. There is no depth restriction.
The in-memory admission pool is keyed by stable `PrincipalId` in the shared
runtime and is not persisted: live execution futures do not survive restart.
Idle session metadata and completed/cancelled registry records do not determine
capacity. Diagnostic subagent `depth` metadata remains unchanged.

Agent capacity refusals use the existing error envelope:

```json
{
  "status": "forbidden",
  "error_type": "ConcurrentLimitExceeded",
  "current_concurrent": 20,
  "max_concurrent": 20,
  "error": "Principal concurrent agent run limit reached: 20 (max: 20). Try again after an existing run finishes.",
  "note": "Principal concurrent agent run limit reached. Try again after an existing run finishes."
}
```

The tool funnel marks this structured result as a failure; no run or target
session mutation is admitted. Cron records the failure using normal history
and schedule handling. There is no automatic admission retry or queue.

## Hook manifests (ADR-143)

`<workspace>/hooks/<id>/hook.toml` binds three points: `Incoming`,
`BeforeTurn`, `AfterTurn`. A manifest runs `workflow = "<name>"`
(`workflows/<name>.py`) or `command` (with `args`, relative to the hook's
folder or on `PATH`); `env` adds variables; `tools` (the tools its run token
may call, none by default), `for` (tags, ADR-144 D8), `timeout_secs`
(defaults 30 / 30 / 120) and `on_error` (`allow` | `hold`, `Incoming` only)
may be set at the top or per bind, and `section` names the `BeforeTurn`
context section (default `before_turn`; one named `kb_scope` or
`project_scope`, the engine's own answers to which memory files and whether an
`AGENTS.md` may be shown, is ignored). Every hook gets one JSON object on
stdin (`point`, `hook`, `kind`, `channel`, `session`, `acting_for`, `trust`,
and `post` or `reason`/`error`/`iterations`/`usage`/`final_text`), the
workflow runner's minimal environment plus `PEKO_HOOK_ID`, `PEKO_HOOK_POINT`,
`PEKO_ACTING_FOR`, `PEKO_ACTING_FOR_TRUST`, and a run token minted with the
stamp it acts for. An `Incoming` hook prints nothing or one object,
`{"verdict": "allow" | "note" | "hold", "note"?, "reason"?}`. Beside the
sessions: `held.json` (held posts `{id: "held_…", at, channel, post?, author,
text, hook, reason, released}`, the newest 500), `hooks_pending.json` (`{id:
digest}`, hooks written but waiting for Confirm; a hook whose manifest and
workflow still hash to that digest is not loaded; while the file is there but
cannot be read, no hook that acts for the owner with tools loads, and the file
is left as it is) and `hook_failures.json` (`{id: {at, error, count}}`). Hooks are read at each turn's edges.

The six older points (`PreToolUse`, `PostToolUse`, `Stop`, `AfterAgent`,
`PromptSection`, `SessionContextBuild`) are retired: a manifest naming one
(or any unknown point) is refused whole and loads nothing; the write report
and the engine log say what replaces it (`AfterTurn` for `Stop` /
`AfterAgent`, `BeforeTurn` with `section` for the prompt points; tool-call
hooks have no replacement).

## Runtime contract cleanup (ADR-066 P6)

Principal configuration, summary, agent context, and import IPC no longer carry
capability grants. PrincipalConfig uses ordinary derived deserialization; unknown
fields are ignored rather than interpreted as grants. Governance has no
auto_grant_tools field and AgentConfig has no enable_model_list field.
Inbound `permissions` remain the authorization policy for peer access.

`principal_import` carries file path, optional name, force, optional expected
manifest checksum, and `rotate_keys` (default `false`). `principal_import_preview`
carries file path, optional name, force, and `rotate_keys`; without `rotate_keys`
it refuses a snapshot of an actor hosted here before showing the inventory.
`principal_import_previewed` carries snapshot metadata,
roles (`agents`), executable inventory, checksum, validation errors and warnings.
The retired `selected_capabilities`, `required_capabilities`, and `extensions`
fields are omitted from serialization; unknown legacy JSON fields are ignored.

Mid-turn `EnvironmentSnapshot` contains `runtime_environment` only. The old
`permission_policy_summary` JSON field is ignored on read; rendered snapshots
no longer advertise an empty capability allowlist. Completion and steering
payload shapes remain unchanged and are owned by `peko-session`; background
task statuses remain unchanged and are owned by `peko-tools-core`.

## 1. Conventions

### 1.1 Null vs. Absent

Fields marked **optional** may be omitted entirely from the file. A present field with a `null` value is equivalent to omitting it. Parsers must treat both the same way.

### 1.2 Unknown Fields

Parsers ignore unknown fields unless a section says otherwise (workspace MCP definitions refuse them). This allows forward-compatible additions without breaking older runtime versions.

### 1.3 Timestamps

Timestamps are RFC 3339 in UTC, with a varying number of fractional digits, except where a section says epoch milliseconds (`sessions.json`).

### 1.4 IDs

IDs the engine mints carry a prefix that says what they name:

| Format | Resource |
|--------|----------|
| `prin_` + 32 hex characters | A peko's local id |
| `evt_` + 32 hex characters | Session event (`model_…` and `compact_…` for those two) |
| `msg_` + 32 hex characters | Session message, and a post in a channel |
| `run_…` | Run |
| `cron_` + 32 hex characters | Scheduled job |
| `chan_` + 8 base36 characters | Channel (`dm_` + 64 hex characters for a pair DM, §5¾.½) |
| `plan_` + 8 base36 characters | Plan |
| `node_` + 8 base36 characters, or the caller's own 1–64 letters, digits, `-` and `_` | A step (node) in a plan, unique in it. Engines up to 0.19 read a plan file with a caller's own id as corrupt |
| `apr_` / `sec_` + 12 hex characters | Approval request, secret request |

Session ids are plain UUIDs. A tool call keeps the id the model gave it.

### 1.5 Defaults

When a field is omitted and a default is listed, the runtime behaves as if the default value was written.

### 1.6 TOML Versions

All TOML files conform to TOML v1.0. String values use double quotes. Multi-line strings use `"""`. Comments use `#`.

---

## 2. Model catalog (`models.toml`, ADR-068)

Models live in the runtime-owned `~/.peko/models.toml`. Each entry describes
one endpoint/model combination; there is no vendor registry or preset list.

```toml
version = "4.0"

[entries.my-model]
id = "my-model"
display_name = "My model"
api_format = "anthropic_messages"
base_url = "https://api.example.com/anthropic"
model_id = "remote-model-id"
requires_key = true
enabled = true
credential_id = "vault-credential-id"
```

The API formats are `openai_completions`, `openai_responses`, and
`anthropic_messages`. Credentials live in the vault; the catalog stores only
references. Optional `context_window`, `max_output_tokens`, `headers`, `spec`
(capabilities/pricing), `compat` (adapter hints), and `note` are user supplied.
`effort` (`low` | `medium` | `high` | `xhigh` | `max`; absent = send no effort)
is how hard the model thinks on every turn; `effort_levels` lists the levels
the model takes, as its endpoint listed them when it was added (empty =
unknown). A set effort must be one of `effort_levels` when those are known,
and is refused on a `spec` whose `thinking` is `disabled`. With an effort set
and `max_output_tokens` known, a turn asks for that many output tokens
instead of 8,192. IPC `ModelAddArgs` and `ModelSummary` carry both keys;
`ModelUpdateArgs` carries `effort` (`none` clears it) and `effort_levels`.
An edited entry reaches running conversations on their next turn.
`spec.pricing` holds USD per 1M tokens: `input_per_million`,
`output_per_million`, and optionally `cache_read_per_million` /
`cache_write_per_million` (unset = the input price).

Every recorded `TokenUsage` (session JSONL `usage`, quota state) counts
`input` cache-inclusive: `cache_read_input_tokens` and
`cache_creation_input_tokens` are parts of it, and `output` already includes
`reasoning_output_tokens`. Records written before 2026-11-06 by OpenAI-format
models counted their cached tokens twice in `input` and every model's
reasoning twice in `output`.
An absent `spec` means unknown capabilities and leaves the engine spec gate
inactive; an explicit `spec` enforces declared capabilities. New entries have
no `template_id`. Legacy entries retain that field and all copied settings so
removing templates does not change their endpoint, credential, or metadata.
The opt-in environment bootstrap uses `<ID>_API_KEY` (uppercased, hyphens
changed to underscores), or the legacy `template_id` spelling when present;
there is no vendor alias table. Normal operation uses the vault.

`ModelAddArgs` accepts explicit `api_format`, `base_url`, and exactly one
wire `model` id; `name` is optional and defaults to that wire id. Optional
headers, limits, spec, compat, and note match the catalog. The legacy `custom`
flag is ignored; `template` requests are rejected with migration guidance.
The legacy `ModelTemplates` IPC response is retained with an empty `presets`
list so old desktop clients can still use their custom-model form.

`ModelDiscover { args: { base_url, api_format, key? } }` answers
`models_discovered { models: [String], details: [DiscoveredModel] }`: the
chat models the endpoint lists, read with that key and in the endpoint's
order. The key is not stored; failures (a refused key, an endpoint without a
list) are `error` packets. `details` has one row per id, same order:
`{ id, display_name?, reported?, suggested? }`. `reported` is what the
endpoint's own list says; `suggested` is the models.dev entry for the model
(matched by the endpoint's host, then by the model's first-party entry),
fetched when asked and never stored unasked. Both are `ModelFacts`, every
field optional (absent = not said): `context_window`, `max_output_tokens`,
`image_input`, `audio_input`, `video_input`, `tools`, `pricing` (as
`spec.pricing`), and `thinking { supported, required?, efforts?: [String],
default_effort? }`, with efforts lowercase as the source names them. Many
lists (OpenAI API keys, GLM, MiniMax) carry ids only. `PEKO_MODEL_SUGGESTIONS`
set to `off` turns suggestions off; a URL replaces models.dev's. The
ChatGPT sign-in's `models` rows carry the same `reported` / `suggested`.

`ProviderList { search? }` answers `provider_list_result { providers:
[ProviderInfo] }` (ADR-132): the providers Peko names, from
`peko-rs/providers/resources/providers.toml`, compiled in. A `ProviderInfo`
is `{ id, name, base_url, api_format, auth: ["key" | "plan" | "none"],
key_url?, has_balance, source }`. It says where a provider is and how it is
paid for; the file refuses any field that would name a model, a limit or a
price. With `search`, bundled entries that match (name, id or address) come
first with `source: "bundled"`, then up to 30 models.dev entries that name a
base URL, `source: "models_dev"` (API format from the entry's SDK package,
`auth: ["key"]`, no `key_url`). A saved model keeps no reference to an
entry; `ModelAdd` is unchanged.

`ModelBalance { id }` answers `model_balance_result { id, balance?,
balance_error?, limits? }` (ADR-132 D4). `limits { requests_remaining?,
requests_limit?, tokens_remaining?, tokens_limit?, requests_reset_at?,
tokens_reset_at?, seen_at }` is what the model's last successful reply
reported in its `x-ratelimit-*` or `anthropic-ratelimit-*` headers, kept in
memory per endpoint and wire model id for the life of the engine
(`peko_providers::limits`). The reset times are RFC 3339: Anthropic's
`*-reset` headers are times already; OpenAI's `x-ratelimit-reset-*` are
durations (`6m0s`, `120ms`) added to when the reply arrived. A ChatGPT plan
reply reports none of these, and the plan's usage is not readable with
Peko's sign-in, so a plan model's answer is empty. `balance {
remaining, currency? }` is asked of the provider when the request arrives,
only when the model's base URL is a bundled entry with a `balance` (a GET
path under the entry's base URL and the field that holds the amount) and the
model has an ordinary key; a ChatGPT plan credential is not sent. Nothing is
stored.

A model without a `context_window` runs as if it took 300,000 tokens
(`peko_engine::agentic_loop::FALLBACK_CONTEXT_WINDOW_TOKENS`; 128,000 before
2026-11-25).

A peko names its model with `preferred_model_id` in its `peko.toml`; provider
settings and keys never go there.

---

## 3. runtime.toml — Runtime Config

The engine's own configuration. Every table is optional; a missing file means
the defaults, and unknown keys are ignored.

**Location:** `$PEKO_HOME/runtime.toml` (`~/.peko/runtime.toml` when
`PEKO_HOME` is not set). A `peko.toml` found there, the file's name before
0.1.0, is renamed to `runtime.toml` when the engine starts.

### 3.1 Full Schema

```toml
# ── HTTP door (ADR-121) ────────────────────────────────────────────────────

[network]
http       = "127.0.0.1:11436"   # Optional. Unset (default): no HTTP listener.
http_hosts = ["peko:11436"]      # Required when `http` is not a loopback
                                 # address: the Host names requests may carry.
# ── Visitor door (ADR-146) ─────────────────────────────────────────────────
visitors        = "0.0.0.0:11437"        # Optional. Unset (default): no listener.
visitor_hosts   = ["desk.example.com"]   # Required when `visitors` is not a
                                         # loopback address.
visitor_proxies = ["172.16.0.0/12"]      # Addresses or ranges whose
                                         # X-Forwarded-For is believed.
visitor_new_per_hour        = 10         # Per address, across pekos.
visitor_messages_per_minute = 40         # Per address, across pekos.
# The old `port`, `tls_*`, `cors_origins`, `request_timeout_seconds` and
# `max_body_size_mb` keys were never read and are gone; files that still
# carry them parse.

# ── Direct links (ADR-125) ─────────────────────────────────────────────────
# Same [network] table. Changed at once by IPC `network_settings_set`
# (`peko network …`, Peko Chat's Settings → Network, which rewrite only
# these keys); a hand edit takes effect at the next start.
connection       = "pekohub"      # Optional. "pekohub" (default): no listener,
                                  # no dialing, nothing told. "automatic": a
                                  # link when one is up, PekoHub otherwise.
                                  # "direct": links only (D7).
direct_with      = "mine"         # Optional. "mine" (default): computers on
                                  # the owner's device list. "people": also
                                  # every computer this one seals to.
direct_listen    = "0.0.0.0:11438" # Optional. Where links are accepted.
direct_addresses = []             # Optional. host:port to tell instead of the
                                  # interfaces' private addresses.
direct_peers     = []             # Optional. host:port to dial untold (any
                                  # address; whoever answers must be admitted).

# ── Provider credentials ───────────────────────────────────────────────────
# There is no [providers] table. Models live in the catalog
# (~/.peko/models.toml, written by `peko model add`) and API keys live in
# the encrypted vault (OS keychain), referenced by each entry's
# `credential_id`. Keys are not read from environment variables.
# Never store keys in this file. A ChatGPT plan sign-in
# (`peko credential login chatgpt`, ADR-115) is one such credential too.

# ── The owner's computer (ADR-123) ─────────────────────────────────────────

[computer]
enabled = true                   # Optional. false: no peko gets `Computer`.

# ── Retries of model calls ─────────────────────────────────────────────────
# Values shown are the defaults. Values that do not fit together
# (max_retries > max_attempts, a zero delay) are replaced by the defaults
# with a warning.

[provider.retry]
max_retries        = 5
retry_delay_ms     = 1000        # doubles per attempt
retry_max_delay_ms = 30000
retry_jitter       = 0.1         # 0.1 = ±10%
max_attempts       = 8           # across the transport and the agent loop
```

A second file, `config.toml` in the same folder, holds two tables of its own:
`[compaction]` (§5.7) and `[power]`, whose `keep_awake = true` (the default)
holds off idle sleep while a peko works. `Computer` is also off when
`config.toml` says `[computer] enabled = false`. The daemon's log level comes
from `RUST_LOG`, not from a file.

### 3.1½ The vault's write lock

`{config_dir}/vault.lock` lies beside `vault.enc`, is empty and is never
removed. Whoever writes the vault, engine or command line, holds an exclusive
operating-system lock on it while it reads `vault.enc`, applies its change and
replaces the file. A process whose key no longer opens the file (another one
ran `peko vault migrate`), or that finds it damaged, writes nothing and must
unlock the vault again.

### 3.1a ChatGPT plan credentials (ADR-115)

`peko credential login chatgpt [--name <slot>]` stores one vault credential
in namespace `llm`, slot `<slot>` (default `chatgpt`), kind `oauth_token`.
Its material is the current access token (a bearer token for
`https://api.openai.com/v1`); its metadata is:

```json
{
  "oauth": "chatgpt_plan",
  "host_id": "urn:uuid:…",          // names this computer to OpenAI; kept across sign-ins
  "account": "person@example.com",
  "session": {
    "client_id": "oaiapp_…",         // the app registration OpenAI made at first sign-in
    "refresh_token": "…",            // rotates on every renewal; shown as "(hidden)"
    "expires_at_ms": 1795000000000,
    "earliest_refresh_at_ms": null,
    "scopes": ["openid", "…", "chatgpt.tokens.use.direct"],
    "subject": "…",                  // OpenAI's account id
    "email": "person@example.com",
    "token_endpoint": "https://auth.openai.com/oauth/token",
    "revocation_endpoint": "…"
  }
}
```

The engine renews the access token a minute before `expires_at_ms` and writes
the new token and refresh token back to the same credential. Signing in again
to the same slot keeps the credential id, so models that use it keep working.

### 3.1b Peko secrets and secret requests (ADR-116)

A peko's own secrets are vault credentials in namespace
`secret:principal:<local-id>` (typed and shown as `secret:peko:<local-id>`),
kind `generic_secret`, each named by the environment variable `Bash` sets
(`GITHUB_TOKEN`: uppercase letters, digits and `_`, starting with a letter, at
most 64). A secret for an MCP server goes to that server's own slot,
`mcp:principal:<local-id>:<server>` / `<slot>`.

A request is `<local>/secret_requests/sec_<12 hex>.json`:

```json
{
  "id": "sec_3f2a9c1b7d4e",
  "target": {"kind": "peko", "name": "GITHUB_TOKEN"},   // or {"kind": "mcp", "server": "notion", "slot": "api_token"}
  "why": "to open pull requests with gh",
  "session_id": "…",                                    // told when it is answered
  "created_at": "…",
  "expires_at": "…",                                    // 24 h
  "status": "waiting"                                   // saved | declined
}
```

At most 5 wait per peko; a second request for a target already waiting
returns the first. IPC, owner only (`ManageSettings`) and local callers only
(`[permission_denied]` otherwise):

- `secret_list {name}` → `secret_list_result {name, secrets: [name],
  waiting: [{id, secret, kind: "peko"|"mcp", why, created_at, expires_at}]}`
  (waiting only, oldest first; `secret` is `GITHUB_TOKEN` or
  `notion/api_token`).
- `secret_provide {name, id, value}` → `secret_done {message}`: `id` is a
  `sec_…` id or a waiting request's `secret`, or the name of a new peko
  secret when none waits. The value is stored and in no response.
- `secret_decline {name, id}` and `secret_delete {name, secret}` →
  `secret_done {message}`.

An answer pushes a completion (`tool_name: "Secret"`, `task_id:
"secret:<id>"`, result `{secret, status, note}`) into the asking session's
inbox and wakes it.

### 3.1d The browser pekos use (ADR-119, ADR-163)

On disk:

- `<runtime>/browser-profile/` is the profile of the browser a person
  shares with their pekos (mode 0700), in no snapshot. On macOS its
  cookies are protected by a key in the Keychain when the browser is an
  installed one; the downloaded one has a fixed key
  (`--use-mock-keychain`), so any program that can read the folder can
  read its sign-ins.
- `<runtime>/browser.json` (`{kept_sites: [site], pekos: {<principal id>:
  "shared" | "own"}}`): what the person decided about it. When it cannot be
  read, every site is kept back.
- `<local>/browser/profile/` is the profile of a peko with a browser of
  its own (cookies, sign-ins). It is in no snapshot. Its cookies have the
  fixed key.
- `<runtime>/browser/helper/`: the extension the engine loads to put a
  peko's tabs in a group with its name; written at each start.
- `<local>/browser/screenshots/<id>.jpg`: the newest 20 pictures the
  `Browser` tool took for the model.
- `<runtime>/browser/current.json` (`{version, executable}`) and
  `<runtime>/browser/<version>/`: the Chrome for Testing build `peko
  browser install` downloaded, when the computer has no Chromium browser.
- `<runtime>/browser/copy-<hash>/<Name>.app` (macOS): the copy of the
  installed browser that pekos run, an APFS clone where the volume allows
  it. The hash is of the app's path and `Info.plist`, so an updated browser
  gets a new copy when a peko's browser next starts; older copies are
  removed then, if no other peko's browser is running. macOS sends a link
  or a Dock click to the running instance of an app, so running the
  owner's own Chrome hidden would take both.
- `<runtime>/browser/view/<id>.jpg`: the picture last handed to a viewer
  on this computer (mode 0600), removed when the viewer hands back or
  stops asking.

A hand-off, who holds control, and the secrets a peko typed are kept in
memory only; they end with the engine.

IPC, local callers only:

- `browser {name, verb, args}` → `browser_result {body}`. For peko `name`
  (owner only): `state` → `{running, available, tabs: [{tab, url, title,
  refuses_sign_in?}], shared, windows, signing_in, controller: {viewer,
  since, tab?}?, handoff: {why, tab, url, at}?}`, with the tabs that peko
  works in; `frame
  {tab, width, height, after, wait_ms}` → `{seq, tab, width, height, path,
  controller}`, or `{seq: null, controller}` when no picture newer than
  `after` came within `wait_ms` (at most 8000) — `path` is a JPEG file on
  this computer, since a picture does not fit in one packet; `control
  {take, tab?}` → `{held, changed}`; `input {tab, events}` → `{ok}`, only for
  the viewer holding control, with events `{t: "click"|"move"|"down"|"up",
  x, y}`, `{t: "wheel", x, y, dx, dy}`, `{t: "key", key}`, `{t: "text",
  text}`, `{t: "back"}`, `{t: "reload"}` (coordinates in the size the
  picture says, which is the one asked for unless the page is in a window
  on that computer; at most 64 events, 4000 characters a text); `open
  {url, tab?}` → `{tab}`; `stop` → `{stopped}` (in the shared browser it
  closes that peko's tabs). On this computer only (viewer `local`): `show
  {tab}`, `sign_in {tab? | url?}`, `sign_in_done`, `share {shared}`.
  With an empty `name`: `status` and `install` → `{available, source,
  path, started, install: {running, done_bytes, total_bytes, error?},
  shared}`, where `shared` is `{pekos: [{name, shared}], kept_sites,
  windows, open, signing_in}`; `show`, `sign_in {url?}`, `sign_in_done` →
  that object; `keep_site {site, keep}` → the same with `site` as it is
  kept.
- `channel_peko_browser {channel, verb, args}` → `browser_result {body}`:
  the same `state`, `frame`, `control`, `input`, `open` for your peko on
  another of your computers, in your DM `channel` with it.

A viewer is `local`, `device:<device id>` or `computer:<runtime id>`. One
holds control at a time; it lapses 90 seconds after the runtime last heard
from that viewer, except a tab `local` holds in a window, which is held
until it is closed or handed back. Taking and releasing control are audited
(`browser.owner_control`, Security: `{viewer, change}`), never what was
seen or typed. Releasing pushes a completion (`tool_name: "Browser"`,
`task_id: "browser:<id>"`, result `{status: "owner_done", tab, note}`) into
the session that asked with `handoff`, and wakes it.

Device verbs (ADR-108 D12), sealed both ways: `browsers` → `{browsers:
[{peko, address, running, controller, handoff}]}` for the person's pekos
on that computer whose browser runs or waits; `browser {peko, do, …}`
with `do` one of `state`, `frame`, `control`, `input`, `open` and the
arguments above, answering with the picture as base64 (`data`) in place
of `path`.

Tunnel, sealed (ADR-110), relayed by PekoHub only between two runtimes of
one account, and acted on only from a computer on the account's device
list (ADR-111):

- `tunnel_peko_browser_request {requestId, sourceRuntimeId,
  recipientRuntimeId, sourcePrincipalDid, principalDid, verb, args,
  signature}`: `args` is JSON text; the signature covers
  `PekoBrowserRequestPayload {v: "peko-peko-browser-request/1", request_id,
  source_runtime_id, recipient_runtime_id, source_principal_did,
  principal_did, verb, args_digest, iat, exp}`, where a digest is the
  unpadded base64url SHA-256 of the text.
- `tunnel_peko_browser {requestId, sourceRuntimeId, recipientRuntimeId,
  principalDid, ok, body, signature}`: `body` is JSON text when `ok`, else
  the reason; the signature covers `PekoBrowserPayload {v:
  "peko-peko-browser/1", …, ok, body_digest, iat, exp}`.

### 3.1e A peko using the computer (ADR-123)

`runtime.toml`:

```toml
[computer]
enabled = true   # false: no peko on this computer gets `Computer`.
                 # Read on every run; on by default.
```

On disk: `<local>/computer/screenshots/<id>.jpg`, the newest 50 pictures
`Computer` took for the model (mode 0600), in no snapshot. Frames, the hand
on the screen, a pause and the secrets a peko typed are kept in memory only;
they end with the engine.

IPC, local callers only, each answered with `computer_result {body}`
(all `internal`):

- `computer_state {}` → `{system, available, unavailable?, enabled,
  permissions: {screen_recording?, accessibility?, responsible_app?},
  using: {principal_id, peko, session_id, action, at}?, paused:
  {principal_id, peko, session_id, since}?, watching_owner_input?,
  watch_error?}`. `using` is set while a peko acted in the last 30 seconds
  (or is paused); `action` names what it did, never text it typed
  (`typing 12 characters in Peko`). Peko Chat asks about once a second
  for its indicator.
- `computer_resume {}` → the same, plus `resumed`: lifts the pause and
  pushes a completion (`tool_name: "Computer"`, `task_id: "computer:<id>"`,
  result `{status: "continue", note}`) into the paused session, waking it.
- `computer_stop {}` → the same, plus `stopped: {peko, principal_id,
  session_id, run_cancelled}?`: the run using the screen is refused from
  then on (10 minutes) and its streaming run, if any, is cancelled.
- `computer_setup {}` → the same, plus `opened` (macOS: the grants it asked
  for and the System Settings panes it opened).

The audit records the owner's hand (`computer.owner_input`, Security:
`{change: "paused" | "continued" | "continued_by_message", session_id}`) and
Stop (`computer.stop`, `{session_id}`). The ledger's `params` for
`Computer` `type` keep `"text": "[N characters]"`, never the text, and a
typed secret as `"secret_name": "NAME"`.

### 3.1f Tools lent between the owner's computers (ADR-145)

`<runtime>/lending.toml` (mode 0600), on the computer that lends; written
by `lending_set` / `lending_withdraw` (and `peko computer lend`), read on
every call, so a hand edit counts at once:

```toml
[peko."did:key:z6Mk…"]          # one of the owner's pekos, by its key
name = "ada"                    # its name when lent; display only
host = "did:key:z6Mk…"          # the runtime that hosts it
tools = ["Read", "Grep", "Bash"] # of Read, Glob, Grep, Write, Edit, Bash, Computer
roots = ["/Users/me/code"]      # absolute; required unless only Computer is lent
ask = ["Bash"]                  # optional: calls that wait for the person here
```

`<runtime>/lent/<YYYY-MM>.jsonl` (mode 0600): one line per call run here
for a peko elsewhere, `{at, call_id, host, peko, acting_for, tool, params,
outcome, ms}`; strings over 200 characters are cut and parameters named
like secrets are `[redacted]`. `outcome` is `ok`, `error`, `not_lent`,
`refused`, `denied`, `stopped` or `too_large`.

In memory only: on the host, the offers heard (per lending computer) and
each run's attachment (`Machines use`, forgotten when the run ends); on the
lending computer, calls waiting for the person (`ask`, 10 minutes) and
each call's answer, kept 10 minutes so a repeated `call_id` is answered
again without running twice.

Tunnel frames, each `{type, requestId, sourceRuntimeId,
recipientRuntimeId, statement}` sealed (ADR-110) and relayed by PekoHub
only between two runtimes of one account; `statement` is the sender's
compact JWS over the struct in `lending::wire`, believed only from a
computer on the account's device list, addressed to this one, and at
most 15 minutes old:

| Type | Direction | Statement (`v`) |
|---|---|---|
| `tunnel_tool_call` | host → lending | `peko-lent-call/1`: `call_id, peko, run, tool, params, acting_for, owner, iat` |
| `tunnel_tool_result` | lending → host | `peko-lent-result/1`: `call_id, success, text, json, refused?, iat` (at most 4 MiB) |
| `tunnel_tool_cancel` | host → lending | `peko-lent-cancel/1`: `call_id, iat` |
| `tunnel_lending_offer` | lending → host | `peko-lending-offer/1`: `name, system, pekos: [{peko, tools, roots, ask}], hosted: [{peko, name}], iat`; every 30 s while lending, and in answer to an ask; never a call's receipt |
| `tunnel_lending_ask` | any → any of the account's | `peko-lending-ask/1`: `name, hosted, iat`; at connect, and for `Machines use` of a computer not heard from |
| `tunnel_lending_withdraw` | any → lending | `peko-lending-withdraw/1`: `id, peko?, tools?, roots?, iat`; only narrows; the frame's `requestId` is `id` |
| `tunnel_lending_receipt` | lending → host or withdrawer | `peko-lending-receipt/1`: `of` (`call` / `withdraw`), `id`, `ok, message?, iat`; for a call at once (and again when it is asked again), for a withdrawal only once applied (its `requestId` is the withdrawal's) |

IPC, local callers, each answered with `lending_result {body}` (all
`internal`): `lending_list {log?}`, `lending_set {peko, on?, tools, roots,
ask}` (the person at this computer only: `caller.is_terminal()`),
`lending_withdraw {computer?, peko?, tools?, roots?}` (with `computer`,
answered only after that computer's `ok` receipt, an error otherwise),
`lending_decide {call_id, allow}` (terminal only). `body`: `{computer, id,
lent: [{peko, name, host, tools, roots, ask}], waiting: [{call_id, peko,
host, tool, params, since}], recent: [{call_id, peko, host, tool, at,
state}], lent_to_mine: [{computer, computer_id, system, online, peko,
peko_key, tools, roots, ask}], pekos: [{peko, name, host, host_name}],
file, log?}`. A recent call's `state` is `running`, `waiting`, `ok`,
`error`, `refused`, `stopped` or `withdrawn` (taken back while it waited
or ran).

### 3.1c Turn changes (ADR-117)

Per principal, beside the ledger in the local tier, `<local>/changes/`:

- `turns/<run_id>.json`: one run that changed files.

  ```json
  {
    "id": "<run id>",
    "session_id": "…",
    "channel": "chan_…",                     // the conversation, when there was one
    "actor": "user:local:local",
    "started_at": "…", "updated_at": "…",
    "files": [
      {"path": "/abs/path/kb/notes.md",
       "before": {"state": "saved", "hash": "<sha256>", "size": 3},
       "after":  {"state": "saved", "hash": "<sha256>", "size": 5}}
    ],                                          // state: absent | saved | not_saved {reason}
    "shell": true,                              // ran shell commands
    "delegated": ["<worker run id>"],           // foreground Agent calls, undone with it
    "undone": {"at": "…", "restored": ["…"], "skipped": [{"path": "…", "why": "changed since"}]}
  }
  ```

- `blobs/<sha256>`: the bytes of each version kept (files up to 5 MB).

Turns and the bytes only they use are pruned after 7 days. IPC, owner only,
local callers only: `turn_changes {name, channel?, limit?}` →
`turn_changes_result {name, turns: [{turn, session_id?, channel?, actor,
started_at, updated_at, files: [{path, change: added|modified|deleted}],
shell, undone_at?}]}` (paths relative to the workspace when inside it);
`turn_undo {name, turn}` → `turn_undone {turn, restored: [path], skipped:
[{path, why}]}`.

---

## 5. Session JSONL — Conversation History

Sessions are stored as JSONL (newline-delimited JSON) files, one event a line. New events are appended; what the model sees after a compaction is worked out when the file is read (§5.7). Only a page limit (§5.4) deletes events.

**Location:** `<data dir>/pekos/<name>/local/sessions/<session-id>.jsonl`. A session belongs to one peko and is that peko's private working memory: the conversation people see is the channel (§5¾).

### 5.1 File Conventions

- Each line is a complete, independently parseable JSON object, UTF-8, ended by `\n`.
- An event is one appended write, flushed to disk under a file lock. A last line cut short by a crash is skipped when the file is read.
- When an append would take the file past 10 MiB, the file is renamed to `<session-id>.<n>.jsonl` (`n` counts up from 1, the oldest) and appending goes on in a fresh `<session-id>.jsonl`. Every reader sees the pages and the live file as one transcript. The session keeps its id.

### 5.2 Event Envelope

Every line carries:

| Field | Type | Description |
|-------|------|-------------|
| `type` | string | Event type (see §5.3) |
| `id` | string | Unique event id (§1.4) |
| `ts` | string | When the event was written |

The fields of the event's type follow beside them.

### 5.3 Event Types

The engine writes three types: `session.created`, `message.v2` and `system`. Files may hold others from older versions (`thinking`, `spawn.request`, `spawn.result`, `a2a.sent`, `a2a.received`, `hook.trigger`, `session.ended`); they parse and are not shown to the model.

#### `session.created`

The first line of every session file.

```json
{
  "type": "session.created",
  "id": "evt_6f0d…",
  "ts": "2026-12-16T08:05:00.123Z",
  "instance_id": "0b7c5a7e-…",
  "image_digest": "",
  "parent_session_id": null,
  "trigger": "user"
}
```

`instance_id` is the session's own id and `image_digest` is empty. `trigger` says how the session started: `user`, `cron`, `branch` or `spawn` (`webhook`, `event` and `file_watch` are accepted when read).

> **Moving a session:** the `Session` tool's `move` action rewrites
> `parent_session_id` in `sessions.json`, the source of truth for parentage,
> and appends a `system` event (`event: "reparent"`, with `old_parent` and
> `new_parent` in `detail`). The `parent_session_id` of `session.created`
> keeps the parent at creation and is never read back. A move that would make
> a session its own ancestor is refused.

#### `message.v2`

One message of the conversation, tool calls and their results included.

```json
{
  "type": "message.v2",
  "id": "evt_91c2…",
  "ts": "2026-12-16T08:05:04.100Z",
  "message_id": "msg_3b7e…",
  "role": "assistant",
  "content": [ { "type": "text", "text": "Here is the summary." } ],
  "timestamp": "2026-12-16T08:05:04.100Z",
  "metadata": {},
  "usage": { "input": 1200, "output": 85, "total": 1285 },
  "role_metadata": { "Assistant": { "provider": "work-model", "model": "claude-sonnet-4-5",
                                    "usage": { "input": 1200, "output": 85, "total": 1285 } } }
}
```

| Field | Description |
|-------|-------------|
| `message_id` | The message's own id |
| `role` | `user`, `assistant`, `system` or `tool` |
| `content` | Content blocks (`peko_message::ContentBlock`): text, thinking, media, tool calls and tool results |
| `timestamp`, `metadata` | The message's time and free-form extras |
| `tool_call_id` | On a `tool` message, the call it answers |
| `usage` | Tokens the provider reported, when it did (§2) |
| `role_metadata` | `{"User": {"source"}}`, `{"Assistant": {"provider", "model", "usage"}}`, `"System"`, or `{"Tool": {"tool_call_id"}}` |

A user message's `source` is `user`, `hook`, `a2a`, `spawn_parent`, `cron` or `agent`. The tool ledger (ADR-079) is the durable record of every tool call.

A reply cut off by the output limit is kept as it is, and the turn goes on from
a user message with source `hook` tagged `<output-limit-recovery attempt="N/2">`,
at most two in a run. A reply that ends in a tool call whose arguments are not
valid JSON is continued the same way with
`<tool-call-recovery attempt="N/2">`, at most two in a row. Assistant messages
that hold only usage stay in the file and are left out of what the model is
sent.

#### `system`

Something the engine records that is not part of the conversation.

```json
{
  "type": "system",
  "id": "model_7a10…",
  "ts": "2026-12-16T11:00:00.000Z",
  "event": "model_change",
  "detail": { "provider": "work-model", "model_id": "claude-sonnet-4-5" }
}
```

| `event` | Meaning | `detail` fields |
|---------|---------|-----------------|
| `compaction` | Earlier messages were summarized (ADR-022) | `summary`, `messages_compacted`, `tokens_before`, `tokens_after`, `compaction_number`, optional `details` |
| `model_change` | The session went on with another model | `provider`, `model_id` |
| `cwd` | The working directory the session started in | `path` |
| `reparent` | The session was moved | `old_parent`, `new_parent` |

The `details` of a `compaction`:

```json
{
  "read_files": ["src/main.rs"],
  "modified_files": [],
  "image_token_count": 0,
  "phase": "pre_turn",
  "user_messages": [
    "Summarise the Q4 earnings report.",
    "Keep the summary under 200 words"
  ]
}
```

`phase` is `pre_turn`, `mid_turn` or `standalone_turn`. `user_messages` holds the user messages of the summarized part word for word (oldest first, each at most 2,000 characters, chosen newest first within 20,000 tokens or `keep_recent_tokens`, whichever is less), so what was asked survives the summary; the runtime's `<runtime-context>` blocks are not among them, and one stored there by 0.20.0 or earlier is not shown; §5.7.5 shows how it is given back to the model. `summarized_through` is the `id` of the last event the summary covers (empty when it covers none); the messages after it are loaded beside the summary (§5.7.2). It is absent in files written before it existed.

---

### 5.4 Session Index Files

Two files beside the transcripts describe the sessions of the peko.

`sessions.json` maps each session id to its entry:

```json
{
  "0b7c5a7e-…": {
    "session_id": "0b7c5a7e-…",
    "agent_name": "root",
    "created_at": 1766649900000,
    "updated_at": 1766653500000,
    "message_count": 13,
    "turn_count": 6,
    "last_total_tokens": 9840,
    "total_input_tokens": 41200,
    "total_output_tokens": 3100,
    "transcript_file": "0b7c5a7e-….jsonl",
    "title": "Q4 earnings analysis",
    "parent_session_id": "5d1f…",
    "trigger": "spawn",
    "peer_type": null,
    "peer_id": null,
    "slug": "q4-earnings",
    "pruned_pages": 0,
    "compaction_count": 0,
    "consecutive_useless_compactions": 0,
    "consecutive_compaction_failures": 0,
    "compartment": { "kind": "internal" }
  }
}
```

| Field | Description |
|-------|-------------|
| `created_at`, `updated_at`, `last_compaction_at` | Epoch milliseconds |
| `last_total_tokens` | Tokens of the latest assistant message (`context_window` in older files) |
| `model_context_limit` | The model's context window, when known |
| `parent_session_id` | The parent in the session tree; `null` for the trunk (§5.9) |
| `channel_id` | The conversation the session belongs to, when it is one (§5.10) |
| `community` | A hosted community's channel instead (ADR-159) |
| `peer_type`, `peer_id` | An older form of the same binding; cleared once `channel_id` is set |
| `slug` | The session's path segment, unique under its parent (§5.8) |
| `page_limit`, `pruned_pages` | How many closed compaction pages to keep (absent = all), and how many have been deleted; page numbers do not shift |
| `compaction_count` | Compactions so far; the source of `compaction_number` |
| `last_compaction_at`, `consecutive_compaction_failures` | The cooldown and back-off between compactions, kept across runs |
| `consecutive_useless_compactions` | Compactions in a row that did not help: the conversation was still over its limit or less than a tenth smaller, or the summary came too late (§5.7.1) |
| `compartment` | `{"kind": "internal"}` or `{"kind": "conversation", "channel"}` (ADR-078), set at creation and kept when the session moves |

Optional fields are left out when unset. `archived`, `standing`, `privileged` and `consecutive_auto_compactions` in older files are ignored.

The `title` field is the session's readable name beside its slug. A session an agent creates takes the `title` its creator gave (`Agent` `title`, one line of at most 80 characters), else the first line of its task (at most 60 characters); channel sessions and the seeded `tmp` / `trash` nodes get fixed titles. `Session move` changes it, and `Session find` matches it.

`peers.json` lists the sessions of each peer:

```json
{ "peers": { "<peer key>": { "active_session_id": "0b7c5a7e-…", "session_ids": ["0b7c5a7e-…"] } } }
```

Deleting a session takes its id out of `session_ids` and clears `active_session_id` when it pointed there; the peer's entry goes with its last session.

---

### 5.5 Context Cache (`<session-id>.context.cache`)

Older versions kept a copy of the message list here. Nothing reads or writes it now and it is safe to delete; the engine removes it when the session starts a new page, is pruned or is deleted.

---

### 5.6 Planning Todo Sidecar

Planning todos created with the `Task` tool (`create` / `get` / `list` / `update`) are persisted in a per-session JSONL sidecar alongside the main conversation JSONL.

**Location:** `<session-id>.todos.jsonl`

**Format:** Each line is an independently parseable JSON object representing the current state of a single todo. Lines are separated by `\n` and the file is rewritten atomically on every mutation (a temporary file, then `rename()`).

```json
{
  "taskId": "todo:5f0c…",
  "subject": "Write tests",
  "description": "Add unit tests for the parser",
  "activeForm": "Writing tests",
  "status": "in_progress",
  "owner": "claude",
  "created_at": "2026-06-25T10:00:00.000Z",
  "updated_at": "2026-06-25T10:05:00.000Z"
}
```

| Field | Type | Description |
|-------|------|-------------|
| `taskId` | string | `todo:` + 32 hex characters |
| `subject` | string | Short imperative title |
| `description` | string? | Longer details |
| `activeForm` | string? | Kept as given; nothing shows it |
| `status` | string | `pending`, `in_progress`, or `completed` |
| `owner` | string? | Owner/agent name |
| `checkAt` | string? | When the conversation gets a turn to come back to it (RFC 3339); removed once that turn ran or the todo is completed |
| `created_at` | string | ISO 8601 creation timestamp |
| `updated_at` | string | ISO 8601 last-mutation timestamp |

**Properties:**

- **Session-scoped**: Todos are tied to the session key; different sessions have independent sidecars.
- **Atomic**: Every create/update rewrites the entire sidecar through a temporary file and a rename, so a crash cannot produce a partially updated file.
- **Optional**: Sessions that never use planning tools have no `.todos.jsonl` file.

---
### 5.7 Compaction

Compaction is the process of summarizing old conversation history to stay within the LLM's context window. It starts by itself when token usage crosses a configurable threshold, or when a peko asks for it with the `Agent` tool's `compact` action.

#### 5.7.1 Trigger Conditions

Compaction triggers when **either** condition is met:

1. **Ratio threshold**: `estimated_tokens >= (context_window * auto_threshold_percent / 100)`
2. **Reserved headroom**: `estimated_tokens >= (context_window - reserve_tokens)`, where the reserve counts as at most half the window

Settings, with their defaults, in the `[compaction]` table of `config.toml` in the config folder (`~/.peko/config.toml`):

```toml
[compaction]
enabled = true
auto_threshold_percent = 85
reserve_tokens = 16384
keep_recent_tokens = 20000
cooldown_seconds = 60
```

There is no limit on how many times a conversation is compacted. After 5 compactions in a row that each leave it still over its limit or less than a tenth smaller, it is left alone until a day after the last try; then one more is made, and one that helps clears the count. `Agent` `compact` is not held back by this. A `max_compactions_per_session` in an older `config.toml` is ignored.

`keep_recent_tokens` counts as at most a third of what the prompt and the tools leave of that limit, so that a conversation on a model with a small window is under it once it is summarized. When they leave less than 4,000 tokens of it, or a tenth of the window if that is less, no summary is made; a request the model then refuses as too long is sent again without its oldest messages. The system prompt and an earlier summary stay.

The summary is made beside the reply. When the reply is ready first, the turn waits for the summary, at most 30 seconds, and records it for the next turn. A turn that fails or is stopped does not wait. A summary that takes longer is dropped. It counts as a failed attempt for the back-off and as one of the 5 that did not help.

#### 5.7.2 Context Building with Compaction

When building the LLM context from a session that contains compaction events:

1. Find the **latest** `system` event with `event: "compaction"`.
2. Emit the compaction's `summary` as a system message (with `<read-files>` / `<modified-files>` and, when `details.user_messages` is present, the `<user-messages>` block — see §5.7.5).
3. Emit the messages the compactor kept as they were: those after the event named by `details.summarized_through`, up to the compaction event. If that event is no longer in the file it was pruned with the page it was in, and everything left comes after it. Without the field nothing before the compaction event is emitted.
4. Emit the messages after the compaction event.
5. Messages the summary covers are preserved in `.jsonl` for audit but excluded from the LLM context.

So every message is in the summary, or emitted, or both. `usage` on the kept replies is left out: it measured the conversation before the summary. A page limit (§5.4) deletes a page only once the latest summary covers all of it. A branch copies the same messages, behind the compaction event and without `summarized_through`. `Session` `history` shows the summary and what follows the compaction event, not the kept messages.

If multiple compaction events exist, only the latest one is applied. Earlier compactions are superseded.

#### 5.7.3 Turn Boundaries

Compaction respects conversation turn boundaries:

- **Valid cut points**: user messages, assistant messages, system prompts
- **Never cut at**: tool results (they must stay paired with their tool call)

If the token-based cut would land on a tool result, it is moved backward to the nearest valid cut point.

The recent part that is kept is measured by what the model is sent, tool results included. The last two messages are always kept, whatever their size. When everything fits in the recent part there is nothing to summarize: no model is called and no compaction is recorded, and the attempt counts as a failed one for the back-off.

#### 5.7.4 Split-Turn Handling

When a single turn exceeds `keep_recent_tokens`, the cut may land mid-turn. In this case:

1. A **history summary** is generated from complete turns before the cut.
2. A **turn-prefix summary** is generated from the early part of the split turn.
3. The two summaries are merged with a `**Turn Context (split turn):**` separator.

#### 5.7.5 Structured Summary Format

The built-in compactor produces summaries in this structured format:

```markdown
## Goal
[What the user is trying to accomplish]

## Constraints & Preferences
- [Requirements mentioned by user]

## Progress
### Done
- [x] [Completed tasks]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues, if any]

## Key Decisions
- **[Decision]**: [Rationale]

## Next Steps
1. [What should happen next]

## Critical Context
- [Data needed to continue]

<read-files>
path/to/file1.rs
path/to/file2.rs
</read-files>

<modified-files>
path/to/changed.rs
</modified-files>

<user-messages>
The user sent the following messages verbatim (oldest first):

<message>
Summarise the Q4 earnings report.
</message>

<message>
Keep the summary under 200 words
</message>
</user-messages>
```

File operations are tracked across compactions by scanning tool calls in the messages being summarized.

The `<user-messages>` block preserves the compacted-away
region's verbatim user messages so exact user intent survives
summarization loss. The compactor collects them newest-first under a
fixed 20,000-token budget (chars/4 estimate), caps each message at
2,000 characters, truncates the oldest overflowing message to fit, and
skips empty messages and previous summary messages. The block is
appended only when at least one user message was preserved; both the
live compaction path and the resume path render it from
`details.user_messages`, so the reconstructed summary message is
identical after a restart.

The `<archived-pages>` footer (ADR-051) is appended after
the `<user-messages>` block whenever the session has at least one
compaction-archived page. It lists one line per page — page number,
compaction number, chars/4 token estimate, first-user-message title
excerpt — plus a pointer to the `Session` tool's `read_page` /
`search_pages` actions. The footer is **derived, never stored**: it is
not part of the boundary event's `detail`; both the live path (the
compaction driver appends it to the installed summary message after the
boundary is recorded) and the resume path (`compaction_summary_message`)
regenerate it by scanning the stored events
(`peko_session::pages::render_page_catalog`), so the two sites produce
identical text and the catalog is always current.

---
### 5.8 The session tree and its paths

A peko's sessions form a tree through `parent_session_id`. The tree is
organization, not privilege: what a run may reach follows whom it acts for
(ADR-078). An owner run reaches every session of the peko; any other run only
those of its own compartment, and everything else reads as missing.

A session may carry a `slug`, a path segment unique under its parent (1 to 64
characters, no `/`, no `:`, no space at either end). Tools name a session by
its path from the root of the caller's tree, `sess:/a/b`; a bare `/a/b` is
read the same way. `sess:/` is the trunk. A step that names no child is
refused with the slugs that exist there. Tools never take a raw session id.
In listings, ancestors without a slug are skipped and a session without one
shows its id as the last segment, which cannot be used as an address.

- `Agent` `new` creates a session at `path`, or continues the one that is
  there. `branch` copies a session's live context to `path`; the copy is a
  session of its own.
- `Session` `copy` and `move` take a `target` path. A slug that a sibling
  already has is refused, naming the other session.
- A run cannot move or delete the session it runs in or one above it, nor the
  trunk, nor a session with a run going on.
- Deleting a session removes its transcript and every page.

`Session` `find` matches titles and slugs first, then the text of user and
assistant messages (upper and lower case alike), and answers with a short
excerpt around each match.

Every new peko gets two ordinary sessions, `/tmp` for work to be thrown away
and `/trash` for sessions about to be deleted. They are made once: a peko that
removes one keeps it removed, and nothing empties `/trash` by itself.

### 5.9 The trunk session

The trunk is the session without a parent, the root of the tree: the peko's
own ongoing work, with no one on the other side. There is one per peko and it
always has the same id. The engine manages it, so tools cannot move or delete
it. On disk it is an ordinary session.

Trunk turns act only for the owner. They come from the keepalive and other
scheduled jobs: a `Cron` job with a `message` runs its turn there, and its
answer stays there unless the turn posts it with `ChannelSend`. The job's
`target` is absent or `"trunk"`, which mean the same; anything else is refused
when the file loads and when the job is added. A job that fires on an interval
needs one of at least 60 seconds. A job that runs a tool with
`wake_on_completion` puts a note in the trunk when the tool ends.

### 5.10 Conversation sessions

Each conversation has a session of its own, a child of the trunk, made the
first time it is needed and found again by its `channel_id`. The peko's
answers there are worked out in that session and posted to the channel.

| Conversation with | Slug |
|------|------|
| The person at this computer | `local-user` |
| Another person | `user-<id>`: lowercase letters and digits kept, everything else `-` |
| A visitor | `visitor-<id>`, the same way |
| A peko | `principal-` + the first 16 hex digits of the SHA-256 of its signing DID |
| A group | `group-<channel>`, the same way |

A slug another session already has gets `-2`, `-3` and so on. The session is
created with `trigger: "spawn"` and the conversation's compartment.

The role its turns run (ADR-087) is the first that resolves of: the channel
binding's `role`; `routing.peer_agent` in `peko.toml`; in a group, the seeded
`group` role; the seeded `conversation` role; `root`. A role is
`roles/<name>.md` or `roles/<name>/ROLE.md` in the peko's workspace. A name
that does not resolve logs a warning and the next is tried.

```toml
[routing]
peer_agent = "channel-comm"   # Optional
```

`<data dir>/pekos/<name>/local/memory_index.json` keeps one entry per
conversation session (`sessions`, newest first), for finding a peer's latest
session. It is derived and not part of a snapshot.

---

## 5¾. Channel Store — Multi-Principal Chat Event Log

`peko-channel` (`peko-rs/channel/`) storage. Distinct from the
session JSONL (§5, the principal's private working memory): a
channel's log is an append-only event log shared by its members.
It is also the conversation people see: `peko log` and Peko Chat read
it.

### 5¾.1 On-Disk Layout

```text
<runtime_dir>/channels/<channel_id>/
  meta.json       # channel metadata (schema below)
  members.json    # { members: [String], remote_members: [RemoteMember] }
                  # members rows are canonical addresses (`principal:local:prin_x`,
                  # `user:hub:<id>`); rows from before ADR-081 (bare principal IDs,
                  # `kind:<id>`) still read as the same member.
  events.jsonl    # current page: one EventLine per line, append-only (see below)
  events.<n>.jsonl # rotated pages, 1 = oldest (present only after rotation)
  cursors.json    # per-member "last observed line" map (HashMap<PrincipalId, TaskId>)
  read_marks.json # per-session digest read positions (HashMap<session-id, TaskId>)
  attention.json  # per-session waiting lists (HashMap<session-id, [AttentionItem]>)
  board_check_ins.json # per-principal fired board check-ins (HashMap<principal-id, ["<item>@<check_at>"]>, ADR-101 D6)
  annotations.json # notes on messages for the owner ({rev, annotations: [Annotation]}, ADR-155 D1); never sent anywhere
  sit_in.json     # the peko sitting in ({principal, on, brief, session?, cursor, since}, ADR-155 D4); never sent anywhere
  post_counts.json # groups: this computer's count of its own posts ({"<device>": n}, ADR-150 D4)
  roster.json     # groups with a roster chain: {"links": [RosterLink]} (ADR-150 D2)
```

**Event-line provenance envelope (ADR-058 D7).** New `events.jsonl`
lines are a storage-layer envelope, not a bare `ChannelEvent`:

```json
{"origin": "local" | "verified-remote", "event": { ...ChannelEvent... }}
```

`local` covers every local append (`create`, `post`, `invite`,
`leave`, synthetic `Created`); `verified-remote` is written only by
`append_remote_event`, the mirror path the inbound dispatcher feeds
after the D2 envelope signatures verify. Legacy lines (bare
`ChannelEvent` JSON, everything written pre-D7) are read as
`{"origin": "local"}` — the two formats are distinguished by the
presence of a recognized `origin` field, which no `ChannelEvent`
variant carries. The `peko_protocol::channel::ChannelEvent` wire type
is unchanged; the envelope exists only on disk.

The current page rotates aside to `events.<n>.jsonl` when an append
would push it past 8 MiB (`DEFAULT_ROTATE_BYTES`), mirroring
`peko-session`'s `<id>.<n>.jsonl` paging; rotated pages are immutable.
`TaskId`s are **global line numbers across the stitched log** and
never reset on rotation, so cursors, reply `parent` references, and
`peko log` pagination survive page rolls. Pre-paging channels (a lone
`events.jsonl`) are simply a one-page log — no migration needed.

`read_marks.json` is a **sibling of `cursors.json`, not a reuse**: the
subscriber cursor is per-principal and advances on every event the
subscription loop observes (delivery-oriented), so it can never
represent "what has this *session* actually been shown". Read marks
are keyed by session id and advance only when the session's
`{{session_context}}` digest renders (or filters) activity up to a
line, or when its `ChannelRead` returns that line — they are what the
unread summary means by "since you last read". A session's first look
at a channel adopts the newest line as its mark, unless the channel was
opened after the session was created: then it is unread from its first
post. Both files
share the atomic tmp+fsync+rename save convention. Each member's
subscriber writes only its own `cursors.json` entry, merged into the
file under its lock (`ChannelCursors::save_member`), and never moves a
numeric cursor backwards; temp file names carry the pid and a random
suffix. The shape is unchanged.

`attention.json` (ADR-072 D4a) holds, per session, the posts by other
principals the digest has shown but the session has not answered — each an
`AttentionItem {id, author, at, preview}` (line id, author wire form,
RFC 3339 time, truncated body), oldest first, at most 50 per session.
An item leaves when the session's `ChannelRead` returns that line, a post
by the principal lands after it, or a keepalive turn run for it in that
session finishes (ADR-096 D3). Only a channel's own conversation session
keeps a list for it: owner runs elsewhere (the trunk, the owner's DM) are only
told that posts came and where they are answered, and keep none (ADR-096 D2).
`read_marks.json`, `attention.json`, and `board_check_ins.json` are
written under a `FileLock` (`<file>.lock`) held across load → save. A lock
file is `{pid, created_at, token}`: `token` names the one acquisition that may
remove it (older versions write none), and another process may take it
over once `pid` is gone or it is 30 seconds old.
`board_check_ins.json` keeps, per principal, the check-ins that already
brought one of its board items back (a check-in fires once); the writer
prunes it to items whose check-in is still due.

`annotations.json` (ADR-155 D1) holds the notes kept on the conversation's
messages for the owner:

```json
{ "rev": 3,
  "annotations": [
    { "id": "ann_<32 hex>", "on": "msg_<id>", "label": "English", "text": "Hello",
      "by": "principal:local:prin_x", "by_name": "Ada", "at": "2026-12-16T10:00:00+00:00" } ] }
```

An annotation is written by one of the owner's pekos (`Annotate`) or by the
owner (IPC `channel_annotate`); `by` is the author's address on this computer
(`user:local:local` for the owner), `label` is omitted when empty. One author
has one annotation per label on a message (a rewrite replaces it and keeps its
`id`) and at most 8 on one message; text is at most 2,000 characters, a label
24. `rev` goes up by one with every write, replacement or removal. The file is
written under a `FileLock` like the read marks. It is **not part of the log**:
an annotation is not a post, is not signed, mirrored or served as history, and
no tunnel frame carries it; it stays on the computer it was written on (ADR-155
§4 leaves carrying it to the owner's other computers open).

`sit_in.json` (ADR-155 D4) exists while one of the owner's pekos sits in on
the conversation without being a member of it:

```json
{ "principal": "prin_x", "on": "others", "brief": "Translate what Jun writes.",
  "session": "<session id>", "cursor": 42, "since": "2026-12-16T10:00:00Z" }
```

`on` is `others` (every message but the owner's starts a turn) or `all`;
`brief` is the owner's words for those turns (at most 4,000 characters);
`session` is the peko's session in this conversation's compartment, recorded at
its first turn; `cursor` counts the log lines turns have been started for (set
to the log's length when sitting in starts, so history starts nothing). Removing
the file ends it. Like `annotations.json` it is this computer's own: it is not
part of the roster, the roster chain, `members.json` or `meta.json`, and no
tunnel frame carries it.

Shared-tier channels (PR-3d `pin_to_shared`) use the same layout
under `<shared_dir>/channels/<channel_id>/`.

### 5¾.½ ChannelId Typed Prefixes

A `ChannelId` (`peko-rs/protocol/src/channel.rs`) is a `String` newtype
whose wire form selects the dispatch branch of `ChannelSend`:

| Wire form             | Kind       | Dispatch                                   |
|-----------------------|------------|--------------------------------------------|
| `chan_<8 base36>` / `dm_<64 hex>` | `Bare` | Conversation post |
| `principal:<ref>`     | `Principal`| Resolve the actor (ADR-073 `principal:local:<id>` / `principal:hub:<UUID>`), provision the pair DM, post, and return (ADR-072 D3: never waits for an answer) |
| `user:<id>` / `visitor:<id>` | `User` | Note to a known human peer (originating-user gate) |
| `group:<slug>`        | `Group`    | Plain fire-and-forget post                 |

`ChannelId::parse` accepts any of the four forms; `ChannelId::kind()`
returns the dispatch kind. `principal:` and `user:` forms are addresses to
send to; the conversation itself is stored under its pair id, `dm_<64 hex>`.

**On-disk path normalization**: typed-prefix ids contain colons
(invalid in directory names on Windows / classic Unix filesystems).
The wire form is human-readable; the storage path uses `.3A.` in
place of every `:` (`peko-rs/channel/src/fs.rs::channel_dir_name`).
Bare `chan_*` ids are unchanged (no colons). `channel_dir_name` and
`channel_dir_name_inverse` are inverses on every valid wire form.

### 5¾.2 `meta.json` Schema

```json
{
  "creator": "prin_alice",
  "name": "design-sync",
  "created_at": "2026-08-05T12:00:00Z",
  "tier": "Runtime",
  "kind": "group",
  "bindings": {
    "prin_alice": { "session": "0b7c…", "wake": "mention", "role": "support" }
  }
}
```

| Field | Type | Required | Notes |
|---|---|---|---|
| `creator` | string | yes | Creator principal id (a mirror keeps the source's creator, display only). |
| `name` | string | yes | Free-form display name. |
| `created_at` | RFC3339 | yes | Snapshot at create time. |
| `tier` | `"Runtime"` \| `"Shared"` | yes | Storage locality (NOT the DM/group split). |
| `kind` | `"dm"` \| `"group"` | yes | ADR-082 D1; immutable. A `dm` has a pair id (`dm_<sha256>`) and exactly its two members for life: invite and leave are refused. |
| `bindings` | object | no | ADR-082 D2: local principal id → `{ session, wake, role? }`. Runtime-local, never on the wire. Omitted when empty. |
| `participants` | string[] | no | A DM's fixed pair (canonical addresses); groups use current membership. |

A binding names the principal's conversation session for the channel
(a session id, or the bare `/slug` path of a DM's peer child) and its
wake policy: `human` (every human root post starts a turn — a DM's fixed
policy), `mention` (a group's default), or `off`. In a group a post wakes
the peko when it addresses it, whoever wrote it: a mention, a reply to its
post, an answer to its card or a board item for it (ADR-128). In a DM another
peko's post starts no turn. Only the runtime writes a binding, when
it creates that session inside the channel's compartment: a DM's on
first ingress or first `ChannelSend`, a group's on first wake or on
`Channel create` / `wake`. The session side (`SessionEntry.channel_id`)
is authoritative; a stale binding is rewritten when the runtime next
ensures the session. Leaving a group deletes the binding and keeps the
session as history.

`role` (ADR-087 D4, optional, omitted when unset) names the role
(`roles/<id>.md` or `roles/<id>/ROLE.md`) the principal's turns run in
that conversation, on either kind. Unset, a turn runs `routing.peer_agent`
if set, else in a group the seeded `group` role, else the seeded
`conversation` role, else `root`; a role that does
not resolve falls to the next. Rebinding (a DM's re-ensure, a group's
`bind`) keeps it. Only the principal sets it (`Channel role`); IPC does
not expose it.

Files written before ADR-082 carry no `kind`: a `passive_binding`
marked a DM, and bindings were bare session strings. They are read in
the new shape (`passive_binding` present → `dm`; string bindings get the
kind's default wake) and written that way on the next save.

Cross-runtime mirrors (`ChannelStore::join_remote`) take `kind` from the
signed invite (`peko-channel-invite/3`, which carries `kind` instead of
the creator's session path) and bind the receiver's own peer child for a
DM. An invite whose kind disagrees with an existing mirror, or a `dm`
invite without a pair id, is refused.

IPC exposes the wake policy, never the session: `channel_info { channel }`
(members only, like `channel_peek`) answers `channel_info_result`, and
`channel_set_wake { channel, principal_name, wake }` (operator callers,
the principal's owner, groups only, the principal a member) answers
`channel_wake_set`:

```json
{"type": "channel_info_result", "request_id": 1, "channel": "chan_01qwjy2l",
 "kind": "group", "name": "team",
 "members": [{"kind": "principal", "id": "prin_alice"}, {"kind": "user", "id": "local"}],
 "pekos": [{"name": "alice", "local_id": "prin_alice", "wake": "mention"}],
 "people": [{"address": "principal:local:prin_alice", "aliases": ["prin_alice"], "kind": "principal",
             "name": "alice", "you": false, "here": true},
            {"address": "user:local:local", "aliases": ["user:hub:<account>", "user:local"], "kind": "user",
             "name": "Frank", "you": true, "here": true},
            {"address": "principal:hub:<UUID>", "aliases": ["did:key:z6Mk…"], "kind": "principal",
             "name": "ada", "you": false, "here": false}],
 "created_at": "2026-11-06T14:36:56.811782+00:00"}

{"type": "channel_wake_set", "request_id": 1, "channel": "chan_01qwjy2l",
 "principal_name": "alice", "wake": "off"}
```

**Visitors' messages (ADR-130).** Each peko keeps one small tally in its own
state, `<principal>/local/visitors.json`: messages posted in its direct
conversations by anyone but the peko and its owner, counted in the UTC day and
ISO week of each post's own time. A count from an earlier day or week reads as
zero. Reactions and group posts are not counted.

```json
{"day": "2026-11-27", "daily": 4, "week": "2026-W48", "weekly": 19}
```

The instance heartbeat carries it as an optional field, which runtimes before
ADR-130 leave out:

```json
{"type": "instance_heartbeat",
 "payload": {"id": "inst-1", "status": "online", "timestamp": "2026-11-27T12:00:00Z",
             "visitors": {"day": "2026-11-27", "daily": 4, "week": "2026-W48", "weekly": 19}}}
```

**The owner's names (ADR-124).** Each peko keeps the name it last saw its
owner go by, and the ones before it (three at most, newest first), in
`<principal>/local/owner_name.json`. A run acting for the owner themself, or
the runtime on their behalf, notes the current name as it renders; for 30
days after a change its `<acting-for>` block says what the owner was called
until that day. The local user's placeholder name `local` is never noted.

```json
{"name": "Maya", "former": [{"name": "Alex", "until": "2026-12-02"}]}
```

The local user's actor record (`actors.json`) carries their person's name
(their PekoHub name, else the one they chose here, else their login name),
signed in or not; before this it said `local` until the runtime signed in.

**Stops (ADR-133).** Whom a peko stopped is one file in its own state,
`<principal>/local/blocks.json`, keyed by each actor's immutable key (ADR-081),
written only by the runtime that hosts the peko and never sent anywhere:

```json
{"stops": [
  {"key": "visitor:local:mallory", "actor": "visitor:local:mallory", "name": "Mallory",
   "reason": "kept asking for the owner's notes after being told no",
   "by": {"kind": "peko", "call_id": "call_01…"}, "conversation": "dm_7e03…",
   "at": "2026-11-29T12:00:00Z", "until": "2026-11-29T14:00:00Z",
   "reviewed": false, "noticeSent": true, "held": 3, "liftTold": false}
]}
```

`until` is absent for a block (until the owner lifts it); a timeout lasts at
most 7 days. `by` is `{"kind": "owner"}` for a stop the owner made, which needs
no review. `reviewed` is set when the owner answers the stop's
`visitor_block` request (id `stop_<16 hex>`, derived from `key` and `at`);
in `approval_list` a stop made in a group carries `group` (its channel id),
where the owner may also take them out (`channel_remove`, ADR-133 D11).
`held` counts the posts they made while stopped, and `noticeSent` whether they
got the one notice. An ended stop gets `ended` (`expired` or `lifted`) and
`endedAt` and stays as history (the most recent 200); `liftTold` is set once
the peko has been told that its owner lifted it.

`visitor_block_set { principal_name, actor, for?, reason?, lift? }` and
`visitor_block_list { principal_name, all? }` (the peko's owner only) answer
`visitor_blocks_result { principal_name, stops }`: each stop as above, with its
request `id` and whether it `holds`. `principal_send` from a stopped visitor
(`send_as`) answers `Done { success: false, error: "[blocked] <notice>" }`
(one-shot: `principal_sent` with the notice).

**What a peko's saved searches found (ADR-157).** PekoHub sends this computer a
`saved_search_matches` frame itself, unsealed:
`{ type, matches: [{ id, savedSearchId, name, query: { q }, peko, found: { group, key, title,
score, band, state? }, foundAt }] }`, where `peko` is the local id of the peko that saved the
search. The computer answers `saved_search_matches_ack { ids }` with the ids it has; PekoHub
sends a match again on each connect until then, for a week. Each peko keeps
`<principal>/local/hub_matches.json`, written only by the runtime that hosts it:

```json
{
  "saved": ["4a0e7c1e-…"],
  "held": [{ "id": "6f1d…", "savedSearchId": "4a0e7c1e-…", "name": "Plumbers", "q": "plumber in Osaka",
             "group": "service", "key": "@kansaihome/mizu", "title": "Mizu", "score": 0.91,
             "band": "strong", "foundAt": "2026-12-17T09:00:00.000Z" }],
  "seen": ["6f1d…"],
  "dropped": 0,
  "handed_at": "2026-12-17T09:02:00Z"
}
```

`saved` is the saved searches this peko made with `Hub` (learned from PekoHub's `201`, dropped
on a `DELETE`): a match for any other is not kept. `held` waits for the peko's next keepalive
trunk turn, which takes all of it (50 at most; older ones give way and are counted in
`dropped`). `seen` is the last 500 match ids, so a match sent twice is kept once. `handed_at`
is when a turn last took matches; for two days after it the trunk counts as having read other
people's words (ADR-134's context mark).

**Wakes by other pekos (ADR-128).** Each (peko, group) pair that another peko
has addressed has a file in the peko's own state,
`<principal>/local/group_wakes/<channel dir name>.json`, written only by the
runtime that hosts the peko and never sent anywhere:

```json
{"channel": "group:team",
 "per_hour": 60, "per_day": "none",
 "spent": ["2026-11-26T10:02:11Z"],
 "held": [{"event_id": "41", "line": "principal:local:prin_bob (id msg_…): @alice ping",
           "at": "2026-11-26T10:03:00Z"}],
 "dropped": 0, "holds": ["2026-11-26T10:03:00Z"],
 "held_since": "2026-11-26T10:03:00Z", "dismissed": false}
```

`per_hour` / `per_day` are a number or `"none"`; absent means the defaults (60
and 300). `spent` holds when other pekos' posts woke or steered the peko in the
last 24 hours. `held` holds the posts to it that a limit held, as a turn reads
them (at most 200; older ones are counted in `dropped` and stay in the group's
log). `holds` keeps when a limit held a post in the last 24 hours, one entry per
post, also after the posts were delivered (omitted when empty): it tells afterwards
whether an exchange between pekos was cut by the limit. `dismissed` is set when the owner answered the request for these held posts
with "not now".

`channel_wakes { channel, principal_name, per_hour?, per_day?, reset? }`
(operator callers, the peko's owner, groups only, the peko a member) sets the
limits when given (`"12"` or `"none"`), forgets what was spent when `reset`, and
answers `channel_wakes_result`:

```json
{"type": "channel_wakes_result", "request_id": 1, "channel": "group:team",
 "principal_name": "alice", "per_hour": "60", "per_day": "none",
 "spent_hour": 60, "spent_day": 112, "held": 3,
 "free_at": "2026-11-26T11:02:11+00:00"}
```

While posts are held and the limit has no room, the peko's owner has a request of
kind `wake_limit` in `approval_list` (id `wakes-<channel dir name>`): approving
forgets what was spent, *always* also sets both limits to `none`, and denying
leaves the posts waiting for the limit. It travels like any other approval
(`approval_decide`, another computer through ADR-099, a paired phone).

`people` (omitted when empty) lists everyone in the channel once: its
members here, those reached through other runtimes, and its creator, with
the name this runtime knows (a peko's name, a person's PekoHub display
name; the runtime's own person is `you`). `aliases` are the other forms the
member appears as in rosters and as post authors. `created_at` is when the
channel began: on a copy from another runtime, the time the source signed
into its invite (ADR-092 D1), not when the copy was made.

`pekos` lists the member principals hosted on this runtime. A DM's is
always `human`; a group member without a binding yet reads as `mention`.
Setting a wake writes the binding first if the principal has none, the
same as the `Channel` tool's `wake` action.


**Group owner (ADR-159 D1a).** The `owner` in `meta.json` comes from the
signed roster when present. Otherwise the creator is the default owner.
Everyone else is a member. There is no separate administrator list.

A `home` (`{ "runtime", "owner"? }`) an older runtime wrote still loads:
its `owner` is the owner when `owner` is absent, and the object is kept as
it was, read only by the start-up choice of which computer gives an old
group its chain (ADR-150 §4.4). Nothing writes it anew.

**A group a person owns (ADR-150 D1).** A group this computer's person made
has `"creator": "user:local:local"`, `"owner": "user:local:local"`, the
person as its first row in `members.json`, no `bindings` until a peko
joins, and no `account` (that key marks a copy joined from another
computer). The address is the local user's; the actor registry maps it to
`user:hub:<account>` while the computer is signed in, which is how the
owner is named to other computers, so nothing is rewritten when the person
signs in or out. A copy on another computer has `"creator":
"user:hub:<account>"` and takes the rest from the chain.

Every member reads the whole group (ADR-101 D8). A `history` key written
before then (`"shared"` / `"joined"`) is ignored on load and dropped on the
next save.

`hub` (ADR-092 D5), once the group is registered on PekoHub:

```json
"hub": { "id": "1203948571029384756", "page": "https://pekohub.ai/g/1203948571029384756",
         "visibility": "invite_only",
         "links": [{ "nonce": "…", "exp": 1794237865, "revoked": false }] }
```

`links` are the invite links made on this computer (`peko-group-invite/2`,
below), kept so they can be revoked.

**Removing a member (ADR-133 D11, ADR-150 D2).** The owner
removes a member with a `remove` link, signed on any computer of theirs
(`Channel remove`, IPC `channel_remove`); a member leaves with a `leave`
link. Every copy, the removed member's computers included, is handed the
chain; a copy that takes it drops every row of the member (matched by
immutable key: member row, routes, a local peko's binding)
and appends a `member_left` line; the removed member's copy keeps what it
had and takes nothing new. In a group that never left its computer (no
chain) the removal is made there. No `MemberLeft` crosses computers for a
group (ADR-150 §4.4). IPC `channel_remove` acts as the group's owning peko
when the caller owns it, else as the person; `channel_member_left`'s
`asked_home` is never set.

### 5¾.2½ `posted` event `via` attribution (2026-09-12)

`posted` lines in `events.jsonl` may carry an optional `via` field:
the session slug path (e.g. `/user-a/reminder`) of the posting agent
within the author's principal. It is written verbatim and is
**attribution/audit metadata only** — it never feeds membership
checks, the channel responders' trigger rules, or reply matching, and
it is NOT an authority claim (`author` remains the only authorship
signal). The unread summary uses it to skip a session's own posts.

`via` is absent (not `null`) on lines written before this change, on
posts without an agent context (CLI `peko channel post`, peer-authored
inbound projections, messenger notes),
and whenever the posting side could not resolve the calling session's
path — attribution is best-effort and never fails a send. Serde
`default` + `skip_serializing_if` keeps old logs and mixed-version
cross-runtime peers byte-compatible. Producers: the `ChannelSend`
tool (the calling session's path), the group channel responder
(the bound session's path), and `peer_dm::post_peer_dm_reply` (the
bound peer child's path).

### 5¾.2¾ `posted` event `msg_id` / `reply_to` (2026-10-12)

`posted` lines carry two more optional fields:

- `msg_id` — a stable message id (`msg_<uuid>`), minted by the store
  that writes the post (or supplied by the poster, so one message can
  be written to two channels under one id: a same-runtime
  `ChannelSend`'s record and delivery copies). It is
  carried verbatim to every runtime's mirror; line numbers are not.
- `reply_to` — the `msg_id` of the post this one replies to, derived by
  the writing store from `parent`'s line. It is the cross-runtime form
  of `parent`.

Neither field changes who is woken: only humans and cron start runs
(ADR-072). Both fields are absent on lines written before this change; serde
`default` + `skip_serializing_if` keeps old logs readable. Both ride
inside the signed event bytes of cross-runtime envelopes.

### 5¾.2⅞⁻ `posted` event `attachments` (2026-10-30, ADR-088)

An inbound DM post may carry the files its author attached:

```json
"attachments": [
  { "name": "photo.png", "path": "attachments/2026-10-30/ab12cd34-photo.png",
    "mime": "image/png", "size": 1258291 }
]
```

- `name` — the original file name, for display.
- `path` — the copy in the principal's workspace, relative to it:
  `attachments/<YYYY-MM-DD>/<8 hex>-<safe name>`. The copy is the
  record; the original may be gone. Files a visitor sends (ADR-113) are
  copied into their conversation's own folder instead,
  `contacts/<conversation>/attachments/<YYYY-MM-DD>/<8 hex>-<safe name>`
  (the `own` folder `ACCESS.toml` gives them), which their run reads and
  no other conversation does.
- `mime` — sniffed from the leading bytes for PNG / JPEG / GIF / WebP,
  WAV / FLAC / OGG / MP3 (ID3) / AVI, else from the extension
  (`application/octet-stream` when unknown).
- `size` — bytes copied.

Absent when empty (serde `default` + `skip_serializing_if`), so older
logs and older readers are unaffected. Only `principal_send` /
`principal_send_stream` from the local operator write it today; the
`principal_log` / `principal_log_watch` / `principal_sent_watch` rows (`PrincipalLogMessage`)
carry the same objects with `path` made absolute.

**Files that cross runtimes (2026-11-04, ADR-094).** An attachment may
also carry `sha256` (lowercase hex, omitted when absent): the file is in
the channel's file store, `<channel dir>/files/<sha256>/<safe name>` (the
name keeps its extension, so clients preview, play, and open it). `channel_post`
(local user, new `attachments: [absolute path]`) records files there with
an empty `path`; `Attach` in a conversation with anyone remote keeps its
workspace `path` and adds the digest. On the wire (`tunnel_channel_event`,
history pages) `path` is always empty. A receiving runtime pulls the bytes
(`tunnel_attachment_request` / `tunnel_attachment_chunk`, ≤ 256 KiB a
chunk), checks the digest, and stores them under it; until then `path`
stays empty in every read. `channel_peek` / `channel_events_watch` /
`channel_history_older` and `principal_log` rows fill an empty `path` with
the stored copy's absolute path once it is there. Files still wanted are
listed in `<runtime dir>/channel_delivery/wanted_files.json`
(`[{channel, sha256, name, size, from, since}]`, dropped after 30 days). Limits
in such a conversation: 8 files, 10 MB each, 25 MB a message.

### 5¾.2⅞⁻⁻ `posted` event `options` (2026-11-04, ADR-093)

A post may offer suggested replies:

```json
"options": ["Ship it", "Hold off"]
```

2–4 distinct strings, each one line of 1–60 characters (trimmed). The
writing store refuses a local post with broken options and drops broken
options from a peer runtime's post (keeping its text). They are text only:
a client shows them while the post is the conversation's latest, and a tap
posts the option's text as an ordinary message from whoever taps.

Absent when empty (serde `default` + `skip_serializing_if`); older lines and
older readers are unaffected. The field rides the signed event bytes of
cross-runtime envelopes and served DM history. `PrincipalLogMessage` rows
and the `principal_sent_done` stream packet carry the same list.

Suggested replies for a conversation's reply are staged in memory by the
`Suggest` tool (per channel and principal, never persisted) and consumed by
the reply post.

### 5¾.2⅞⁻⁻ `posted` event `ask` and `answers` (2026-11-21, ADR-114)

A peko's post may ask questions, and a person's post may answer them:

```json
"ask": {
  "for": "user:hub:<uuid>",
  "questions": [
    { "text": "Which rooms?", "options": ["A", "B", "C"], "multi": true },
    { "text": "Anything else?" }
  ]
}
"answers": {
  "to": "msg_…",
  "picks": [ { "chosen": ["A", "C"] }, { "other": "bring snacks" } ]
}
```

`ask` holds 1–4 questions of 1–300 characters, each with no `options` or
2–4 checked like suggested replies; `multi` (omitted when false) needs
options. `for` (optional) is a person on the roster, in canonical form.
Only a principal's post carries `ask`, and a post with `ask` carries no
`options`.

`answers.to` is the `msg_id` of a post in the same channel that carries
`ask`; `picks` has one entry per question, in order. `chosen` holds that
question's options (at most one unless `multi`), `other` the person's own
words (at most 2,000 characters), and every pick has one or the other. Only
a person's (`user:` or `visitor:`) root post carries `answers`, and its
`text` reads the same answers (`question → answer` per line; the store
writes it when a post brings answers and no text).

The writing store refuses a local post that breaks these rules and drops
the field from a peer runtime's post (keeping its text). Both fields are
absent when empty; older lines and readers are unaffected. They ride the
signed event bytes of cross-runtime envelopes, served DM history, and
snapshots. `PrincipalLogMessage` rows carry `msg_id`, `ask`, and `answers`;
`principal_sent_done` carries `ask`.

Questions for a conversation's reply are staged in memory by the `Ask` tool
beside suggested replies; a delegated run's questions are staged per session
and returned with its result (`needs_input`, `questions`). Neither is
persisted.

IPC: `principal_send` / `principal_send_stream` and `channel_post` gain
optional `answers` (the message text must not be empty; `channel_post`
refuses it with `parent`). The phone `post` device verb takes the same
`answers` argument (ADR-108 verb table unchanged).

### 5¾.2⅞⁻⁻⁻⁻ `posted` event `react`, and replies people make (2026-11-25, ADR-126)

A post may carry an emoji reaction on another post of the same conversation,
DM or group:

```json
{"kind":"posted","author":"user:hub:6f1c…","parent":"41","text":"maya reacted 👍 to rex: “the tests pass now”","msg_id":"msg_9b2e…","react":{"to":"msg_3f9a…","emoji":"👍"}}
{"kind":"posted", "…": "…", "react":{"to":"msg_3f9a…","emoji":"👍","remove":true}}
```

`emoji` is one Unicode emoji (one grapheme, at most 64 bytes); `remove` is
omitted when false. Who reacted is the post's author. The reactions on a
message are the fold of these ops (`peko_channel::reactions`): per (actor
key, emoji, message) the latest op by `at`, ties by `msg_id`, wins; at most
20 different emoji stand on one message; an op naming a reaction post is
ignored; one naming a post the copy lacks applies when it arrives. The writing
store checks the emoji and its target, refuses a reaction to a reaction and a
reply to a reaction, writes `text` (no `@`), and threads the post onto its
target's line in `parent` while leaving `reply_to` empty. So a runtime that
predates this reads it as a reply that starts nothing (it wakes no group, and
DM ingress there takes root posts only). History pages and snapshots keep
`react` (`portable_post`).

A reaction post is not a message (`ChannelEvent::is_message`): it is never
unread nor a conversation's newest message, starts no turn, nudges no
keepalive, spends no wake, is left out of the channel digest, of
`ChannelRead` events, of `principal_log` rows and of a phone's `read` events,
and is never pushed.

Replies: a person's reply now starts a DM turn on every path, and in a group is
weighed like their root post, a reply to a peko's post counting as mentioning
it (ADR-126 D7). The turn reads it as `{author} (replying to {name}: “up to 280
characters”): {text}` in a group and `(replying to …) {text}` in a DM, quoted
from the reader's own log ("a message that isn't loaded" when it lacks it).

IPC: `principal_send` / `principal_send_stream` gain optional `reply_to` (a
DM post's `msg_id`); `channel_post` gains optional `reply_to` (in place of the
line-number `parent`) and `react` (`{to, emoji, remove?}`; `text` is then
ignored); `PrincipalLogMessage` gains `reply_to` and `reactions`
(`[{emoji, by: [address]}]`, omitted when empty); `channel_peek_result` gains
`reactions` (a map from `msg_id` to the same list, for the page's posts;
reaction posts stay in `events`). Device verbs (ADR-108): `react { channel, to,
emoji, remove? }` answers `{ channel, to, reactions }`; `read` leaves reaction
posts out and gives each post its `reactions`; a watching phone gets
`{kind: "reactions", channel, to, reactions}` instead of a reaction's event.
Per session, the reactions prompt section keeps a read mark
`reactions:<session key>` in the channel's `read_marks.json`.

### 5¾.2⅞⁻⁻⁻⁻⁻ `posted` event `about` (2026-12-16, ADR-155 D3, §2b)

A post may carry what it is about:

```json
{ "kind": "posted", "channel": "dm_…", "author": "user:local:local", "text": "what does this say?",
  "at": "…", "msg_id": "msg_…",
  "about": { "channel_id": "dm_…", "msg_id": "msg_…" } }
```

`about` is `{ channel_id, msg_id? }` (`peko_protocol::channel::About`): a
conversation of the author's, and optionally one message in it; without
`msg_id` the message is about the conversation as a whole. It is optional and
omitted when absent, so every other line is byte-identical to before and a
reader that predates it ignores it. It names ids only and gives no access.

The engine writes it in three places, all in the owner's direct message with
one of their pekos: on the owner's post, when the send carried `about`
(`principal_send`, `principal_send_stream`: the same shape); on the peko's
reply post; and on what the peko posts there with `ChannelSend` and no `to`
while it answers. For the peko's posts it is what the newest message there
that the peko did not write was about (`peer_dm::reply_about`), so a reply to
a later message about nothing carries none.

It is a field of the post like `reply_to`: it crosses to the owner's other
computers with the event, history pages and snapshots keep it
(`portable_post`), `channel_peek_result.events[]`, `channel_history_page.events[]`
and `channel_event_received.event` show it on the event, and `principal_log`
rows (`PrincipalLogMessage`, also `principal_log_appended.message`) carry the
same object as `about`. A group post's author proof (ADR-150 D3) signs it only
when present (a `1` byte and its JSON after `notice`), so posts without it
sign the bytes they always did.

### 5¾.2⅞⁻⁻⁻ `posted` event `board` (2026-11-09, ADR-101)

A post in a group may carry one change to the group's board:

```json
"board": {"op": "add", "title": "run the tests", "for": "principal:hub:6f1c…"}
"board": {"op": "claim", "item": "msg_3f9a…", "check_at": "2026-11-10T13:00:00+00:00"}
"board": {"op": "update", "item": "msg_3f9a…", "state": "blocked", "note": "waiting on review", "check_at": "…"}
"board": {"op": "release", "item": "msg_3f9a…"}
"board": {"op": "drop", "item": "msg_3f9a…"}
```

`state` is `doing`, `blocked`, or `done`. An item's id is the `msg_id` of the
post that added it. Titles are one line of at most 120 characters, notes at
most 500. The board is the fold of these ops in log order (`peko_channel::board`):
authority comes from the post's author by actor key (claim for oneself;
update by the claimant, the adder, or the group's owner; release
by the claimant or an owner; drop by the adder or an owner),
and an op that breaks it is ignored. Two crossing claims resolve to the
earlier `at`, ties by `msg_id`. The writing store checks a local op against
its board (and refuses one in a DM), resolves a short item reference to the
full id, sets a 24-hour check-in on a `blocked` update without one, and writes
the post's `text` from the op (`board: kit took “run the tests”`). A peer's
op of a broken shape is dropped, keeping the text.

Absent on other posts; older readers ignore it and show the text. IPC
`channel_board { channel, sender_name?, op? }` changes the board when `op` is
given and answers `channel_board_result { channel, items }` (items not done,
and those done in the last day, each with its full `id`, its `short` reference,
and `claimant_name` / `for_name` when the roster names them). `for` may name a
member by address or display name; the store records the address.

### 5¾.2⅞⁻ `posted` event `model` and a peko's models from its host (2026-11-06, ADR-097)

A post may ask the receiving peko to answer it with one of its host's
configured models:

```json
"model": "work-model"
```

A configured model id of the host's catalog. IPC `channel_post` carries it as
`model` (local callers only). The peko's host applies it to the one turn the
post starts only when that turn acts for the peko's owner and the model is
enabled there; otherwise, and for a post that steers a running turn, the peko
answers with its own model. Absent when unset (serde `default` +
`skip_serializing_if`); it rides the signed event bytes and stays in the
record. Nothing else reads it.

The owner's other computer reads the host's models through PekoHub:

```json
{"type":"tunnel_peko_models_request","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<account>","principalDid":"did:key:<peko>","signature":"<JWS>"}
{"type":"tunnel_peko_models","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","principalDid":"did:key:<peko>","models":[{"id":"work-model","displayName":"Work model"}],"signature":"<JWS>"}
```

Signed payloads: `peko-peko-models-request/1` (every request field but the
signature) and `peko-peko-models/1` (… with `models_b64u`, the serialized
list). `models` is the host's enabled catalog entries, id and display name
only, when `sourcePrincipalDid` owns the peko; empty otherwise. PekoHub relays
both only between two runtimes of the same account. IPC:
`channel_peko_models { channel }` → `channel_peko_models_result { models }`
(local callers; `channel` is the account's DM with a peko on another runtime;
an unanswered request fails after 15 s).

### 5¾.2⅞⁼ A peko's usage from its owner's other computer (2026-12-15, ADR-154)

The owner's other computer reads what a peko has used this cycle from its
host, through PekoHub. Read only: nothing here changes a limit.

```json
{"type":"tunnel_peko_usage_request","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<account>","principalDid":"did:key:<peko>","signature":"<JWS>"}
{"type":"tunnel_peko_usage","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","principalDid":"did:key:<peko>","usage":{"state":{…},"config":{…}},"signature":"<JWS>"}
```

Signed payloads: `peko-peko-usage-request/1` (every request field but the
signature) and `peko-peko-usage/1` (… with `usage_b64u`, the serialized
usage). `usage` is the peko's `QuotaState` and `QuotaConfig` as `quota_get`
reports them on the host, when `sourcePrincipalDid` owns the peko; absent
otherwise. The asker reads the usage from the signed copy. Both messages are
sealed, and PekoHub relays them only between two runtimes of the same
account. IPC: `channel_peko_usage { channel }` → `quota_status { state,
config }` (local callers; `channel` is the account's DM with a peko on
another runtime; an unanswered request fails after 15 s).

### 5¾.2⅞⁻ A peko's approval requests from its owner's other computer (2026-11-07, ADR-099)

The owner's other computer lists and decides the peko's pending requests
(`<peko local>/approvals/`) on its host, through PekoHub:

```json
{"type":"tunnel_peko_approvals_request","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<account>","principalDid":"did:key:<peko>","signature":"<JWS>"}
{"type":"tunnel_peko_approvals","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","principalDid":"did:key:<peko>","approvals":[{"id":"apr_…","actor":"user:hub:…","actorName":"Noah","trust":"untrusted","summary":"`Read` (file_path=…)","reason":"…","createdAt":"<RFC 3339>","expiresAt":"<RFC 3339>"}],"signature":"<JWS>"}
{"type":"tunnel_peko_approval_decide","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<account>","principalDid":"did:key:<peko>","approvalId":"apr_…","approve":true,"always":false,"signature":"<JWS>"}
{"type":"tunnel_peko_approval_decided","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","principalDid":"did:key:<peko>","approvalId":"apr_…","decided":true,"message":"Approved apr_… Running it …","signature":"<JWS>"}
```

Signed payloads: `peko-peko-approvals-request/1`, `peko-peko-approvals/1`
(… with `approvals_b64u`, the serialized list), `peko-peko-approval-decide/1`
and `peko-peko-approval-decided/1` — every field but the signature, plus
`iat`/`exp` (five minutes). The host lists, and applies a decision, only
when `sourcePrincipalDid` owns the peko (an empty list, or `decided: false`
with the reason, otherwise). PekoHub relays all four only between two
runtimes of the same account. IPC: `channel_peko_approvals { channel }` →
`channel_peko_approvals_result { approvals }` (`approval_list`'s shape) and
`channel_peko_approval_decide { channel, id, approve, always }` →
`approval_decided { id, approved, message }` (local callers; an unanswered
request fails after 15 s).

### 5¾.2¾ A conversation's last failed run (2026-10-31, ADR-089 D5)

A failed run writes nothing into the DM channel (the retired
`⚠ Run failed: …` posts) and nothing into the session. A `principal_log`
page instead carries `run_failure: { at, kind, message }` beside its
messages: `at` RFC 3339, `kind` one of `peko_limit`, `provider_quota`,
`provider_unreachable` (ADR-089 D1) or `failed`, `message` the error.
It is kept in memory per conversation (keyed by DM channel) until the
conversation's next run succeeds, so it is absent after a restart, and
from older daemons (serde `default` + `skip_serializing_if`). `peko log`
prints it as a status line under the conversation.

While the conversation's run is parked (ADR-089 D2), `run_failure` also
carries `next_attempt_at` (RFC 3339) — when it continues on its own — and
`peko log` reads "waiting since …, next try …".

### 5¾.2⅞a Parked runs — `<local>/parked.json` (2026-10-31, ADR-089 D2–D4)

A JSON array, one entry per parked session: `{ session_id, conversation?,
lane, kind, since, attempts, next_attempt_at, brought_forward_at?, message,
resets_at?, memory_run? }`. `memory_run: true` marks a turn of the nightly
memory pass, which goes on with that pass's limits. `resets_at` (RFC 3339, `provider_quota` only, 2026-12-02) is
when the provider's error said its quota comes back; the run waits until then
plus 30 s, and a message does not bring it forward.
`conversation` is the DM or group channel id the continuation's reply is
posted to; `lane` the model the run uses; `kind` `peko_limit`,
`provider_quota`, or `provider_unreachable`. Written atomically on every
change (temp file + rename); one that does not parse is set aside and
reads as nothing parked.
Sessions on one lane share `attempts` and `next_attempt_at`; a `peko_limit`
entry holds every lane until the meter resets.

### 5¾.2⅞a½ What root has looked at — `<local>/activity.json`, `<local>/last_runs/` (2026-12-25)

`last_runs/<session_id>.json` is how a session's last run stands: `{ run_id,
state: running|finished|failed|stopped, started_at, ended_at?, boot }`. `boot`
names the engine process, so a run still `running` under another one reads as
stopped partway. Written when a run starts and when it ends; removed with its
session.

`activity.json` is up to where root has looked: `{ looked_at,
lines: { <channel id>: <line id> }, running?: [<run id>], edited?: [<path>] }`.
A round is handed what changed after it in an `<activity>` section (at most
4 KiB: names, counts and times, no message text); the keepalive's trunk turn is
where the `round` job is off. The file moves only when that turn went through.
`edited` is the workspace files listed as changed outside any turn: one that
changes again starts no further round. Without the file the last 24 hours are listed. Either
file missing or unreadable reads as nothing known.

### 5¾.2⅞ Cross-runtime delivery files (2026-10-12, ADR-072)

Under the channel runtime dir, `channel_delivery/`:

- `outbox/<seq>-<request_id>.json` — one file per outbound envelope not
  yet confirmed by its recipient runtime: `{seq, request_id,
  recipient_runtime_id, item, created_at, attempts, last_attempt}`,
  where `item` is `{"kind":"event", channel, event, source}` or
  `{"kind":"invite", channel, inviter, creator_did, invitee}` or
  `{"kind":"user_invite", channel, invitee}` (ADR-090),
  `{"kind":"roster", channel}` (ADR-150),
  `{"kind":"group_invitation", channel, account}` or
  `{"kind":"group_join", channel, accept}` (ADR-092) — the
  unsigned parts, re-signed on every attempt. The zero-padded `seq`
  keeps send order. Deleted on receipt; dropped after 30 days.
- `received.jsonl` — `{request_id, at}` per inbound envelope applied,
  so a resend is confirmed again but not applied twice; rows older than
  30 days are pruned on load (temp file + rename).

Receipts travel as `{"kind":"received", channel, request_ids, at}`
channel events inside `TunnelChannelEvent` envelopes and are never
written to a channel log.

### 5¾.2⅞b The local user's DM with a remote peko (2026-11-01, ADR-090)

A `dm` channel between the runtime's local user and a principal hosted on
another runtime. Its id is `dm_channel_id(<principal actor key>,
"user:hub:<account>")`, where `<account>` is the Hub account the user's
runtime is registered under; both runtimes compute it from the invite.

On the user's runtime, `meta.json` has `kind: "dm"`, `creator:
"user:local:local"`, `participants` = the two addresses, `account` = the
Hub account it was opened under (ADR-091 D5: deleted when the runtime's
account changes, refused to any other account), and no `bindings`; `members.json` lists `user:local:local` and
`principal:hub:<UUID>` as members and the peko's signing DID under its
runtime in `remote_members`. On the peko's runtime the mirror has the peko
as its only local member with a binding to a new session (compartment
`conversation`), and `user:hub:<account>` under the user's runtime in
`remote_members`; an existing conversation with that pair id (the Hub
proxy's) is reused.

Groups (ADR-092 D2): the owner's computer invites a person by account, and each of
their runtimes keeps the invitation in `<runtime>/group_invitations/<channel>.json`
until they answer; a joined group's `meta.json` carries `account`. An
entry with `"requested": true` is the person's own request to join by link
(ADR-150 D6): it is not listed as an invitation and takes the
admitting computer's invitation, with the chain, as the answer.

The signed payloads of `tunnel_group_join` and `group_join_ask` may carry
`name`, the person's PekoHub display name (omitted when unknown), which the
admitting computer records so the group names them. The signed payload of `tunnel_channel_invite` may carry `created_at`
(RFC3339), when the channel began at its source; a copy takes it when
earlier than its own `meta.json` `created_at`.

```json
{"type":"tunnel_group_invitation","requestId":"…","sourceRuntimeId":"did:key:…","recipientAccount":"user:hub:<account>","channelId":"chan_…","name":"book club","inviter":"principal:hub:<UUID>","initialMembers":[…],"signature":"<JWS>"}
{"type":"tunnel_group_join","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:<inviter>","sourcePrincipalDid":"user:hub:<account>","channelId":"chan_…","accept":true,"signature":"<JWS>"}
```

A request to join is `group_join_ask` (above, under "A registered group
has no home").

Between a runtime and PekoHub (ADR-092 D4–D6), unsigned:

```json
{"type":"group_register","requestId":"…","channelId":"chan_…","name":"book club","ownerAddress":"principal:hub:<UUID>","visibility":"invite_only"}
{"type":"group_registered","requestId":"…","groupId":"1203948571029384756","pageUrl":"https://pekohub.ai/g/1203948571029384756"}
{"type":"group_register_rejected","requestId":"…","message":"…"}
{"type":"account_groups_request","requestId":"…"}
{"type":"account_groups","requestId":"…","groups":[{"groupId":"…","name":"book club","channelId":"chan_…","chain":true,"pageUrl":"https://pekohub.ai/g/…"}]}
{"type":"group_lookup_request","requestId":"…","groupId":"…","invite":"<token>"}
{"type":"group_lookup","requestId":"…","group":{"groupId":"…","name":"book club","channelId":"chan_…","chain":true,"pageUrl":"https://pekohub.ai/g/…"}}
```

History (ADR-091): the peko's runtime holds the record; the user's copy
merges posts from it by `msg_id`. Tunnel, runtime-signed, relayed by the
Hub:

```json
{"type":"tunnel_channel_history_request","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<account>","channelId":"dm_…","before":"<msg_id>","after":"<msg_id>","limit":100,"signature":"<JWS>"}
{"type":"tunnel_channel_history","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","channelId":"dm_…","events":[{"kind":"posted",…}],"hasMore":true,"signature":"<JWS>"}
```

The host answers only the person whose pair DM it is (an empty page
otherwise), with `via`, `parent`, and attachment `path` removed.

ADR-095: every runtime in a DM keeps a full copy and answers the DM's
other member, and the same member from another of its routes:

- A peko asks by its signing DID (`sourcePrincipalDid: "did:key:…"`) from the
  runtime recorded as its route.
- Pages and catch-up cursors follow `at`, not line order.
- A person's copy fills back to the first post and stores it; a peko's copy
  catches up forward only. Once the host answers that it has nothing older,
  the copy's `meta.json` records `"history_complete": true` and backfill
  stops; `channel_peek_result` then says `"older_elsewhere": false` (true
  while a person's copy of a DM with a remote peko may still lack older
  posts, false for every other channel), so an app stops offering to load
  earlier messages from the peko's copy.
- While a runtime is registered, its person's DMs are keyed by
  `user:hub:<account>` (`ActorInfo::dm_key`); registering moves existing
  DMs to that id, and unregistering moves them back. Each move records
  `old id → new id` in `<runtime>/channel_forwards.json`; a moved-back DM
  replaces the reverse entry. The channel tools resolve an id through it when
  the id itself no longer exists.

A new runtime of an account learns the person's DMs from the account's other
runtimes (ADR-095 D5). PekoHub delivers the request to every runtime of
`recipientAccount`, only from one of them, and relays the answer only between
two runtimes of the same account:

```json
{"type":"tunnel_account_dms_request","requestId":"…","sourceRuntimeId":"did:key:…","recipientAccount":"user:hub:<account>","signature":"<JWS>"}
{"type":"tunnel_account_dms","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","dms":[{"channelId":"dm_…","peerHubId":"<UUID>","peerSigningDid":"did:key:…","peerIdentityKey":"…","peerName":"peko","peerRuntimeId":"did:key:…","peerExposure":"private"}],"signature":"<JWS>"}
```

The app lists the person's DMs with pekos on other runtimes (opened here or
learned this way) with IPC `channel_peko_dms` (local callers only) →
`channel_peko_dms_result {dms: [{channel, peer: "principal:hub:<UUID>", hub_id,
name?, runtime}]}`.

Signed payloads: `peko-account-dms-request/1` (`request_id`,
`source_runtime_id`, `recipient_account`) and `peko-account-dms/1` (…
`recipient_runtime_id`, `dms_b64u`, `people_b64u`, `blocks_b64u`). The list also carries the person's DMs
with people and whom they blocked (ADR-095 D6):
`"people":[{"channelId":"dm_…","peer":"user:hub:<id>","peerName":"bob","routes":[{"runtimeId":"did:key:…","person":"user:hub:<id>"}]}],"blocks":[{"person":"user:hub:<id>","blocked":true,"at":"<RFC 3339>"}]`
(every block and unblock with its time; the receiver keeps the latest per person).

People DM people (ADR-095 D6). A DM between two people is a `dm` at
`dm_channel_id("user:hub:<a>", "user:hub:<b>")`, kept under each side's account
(`meta.account`), with no binding. PekoHub delivers an invite to every runtime of
the asked account, and only from one of the asker's. A route announcement goes
runtime to runtime, only from a runtime of the person it names:

```json
{"type":"tunnel_person_dm_invite","requestId":"…","sourceRuntimeId":"did:key:…","recipientAccount":"user:hub:<b>","sourcePrincipalDid":"user:hub:<a>","channelId":"dm_…","name":"alice","signature":"<JWS>"}
{"type":"tunnel_dm_route","requestId":"…","sourceRuntimeId":"did:key:…","recipientRuntimeId":"did:key:…","sourcePrincipalDid":"user:hub:<b>","channelId":"dm_…","routes":[{"runtimeId":"did:key:…","person":"user:hub:<a>"}],"signature":"<JWS>"}
```

Signed payloads: `peko-person-dm-invite/1` and `peko-dm-route/1` (`routes_b64u`).
The invite's `name` is the asker's PekoHub display name (else namespace),
read at registration into `<runtime>/person_display_name` and removed on
unregister.

ADR-124: three one-line files under `<runtime>/` name this computer's person.
`person_display_name` is their PekoHub display name while signed in (else their
handle); it is the only one that crosses PekoHub. `person_chosen_name` is the
name they chose here, kept when they sign out (signing in or a refresh writes the
PekoHub name into it). `person_handle` is their PekoHub handle while signed in.
What they are called on this computer is the first of `person_display_name`,
`person_chosen_name` and their login name. Signing in sends `person_chosen_name`
to PekoHub when the account's name is still the sign-in provider's
(`/v1/auth/me` `displayNameChosen: false`). At boot and hourly a signed-in runtime
asks PekoHub (`POST /v1/people/names`, a `PekoRuntime` proof) for the current
name and handle of every `user:hub:<id>` in `actors.json` and its own account, and
updates their records (`refresh_people`). IPC `person_name_set {name}` (local
callers; `Done`) sets the name, through PekoHub (`PUT /v1/people/me/name`) when
signed in; `tunnel_status` reports `person_name` and `person_handle`, and a
channel's `people` rows carry `handle`. A request waits in `<runtime>/dm_requests/<pair id>.json`
(`{channel, from, name?, source_runtime, account, received_at}`) until answered;
block decisions are kept in `<runtime>/blocked_people.json`
(`{<account>: {"user:hub:<id>": {"blocked": bool, "at": "<RFC 3339>"}}}`; the first
shape, `{<account>: ["user:hub:<id>", …]}`, still reads, dated the epoch).
Neither, nor a person DM's folder, is reachable by any run's file tools.

IPC (local callers only): `channel_open_person_dm {account, name?}` and an
accepted `channel_dm_request_answer {channel, answer: accept|decline|block}` →
`channel_person_dm_opened {channel, peer, created}`; `channel_person_dms` →
`channel_person_dms_result {dms: [{channel, peer, name?, waiting}]}` (`waiting`: no
runtime of theirs is known yet, so they have not accepted); `channel_dm_requests` →
`channel_dm_requests_result {requests}`; `channel_block_person {account, blocked}`
and `channel_blocked` → `channel_blocked_people {people, names?}` (`names`: what each
is called here, from the request they were blocked from). The asker opens each DM it lacks whose id is the person's pair with
that peko, then catches it up from the peko's host.

IPC (local callers only):

```json
{"type": "channel_open_remote_dm", "request_id": 1,
 "hub_id": "6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01", "token": "<PekoHub access token>"}

{"type": "channel_remote_dm_opened", "request_id": 1, "channel": "dm_9c1e…",
 "peer": "principal:hub:6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01",
 "hub_id": "6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01", "name": "peko", "created": true}
```

`token` is optional (a public peko resolves without it) and is never
stored. Posts and reads use `channel_post` / `channel_peek` /
`channel_events_watch` on `channel`.

The user's `tunnel_channel_invite`: `creator`, `creator_did`, and
`source_principal_did` are all `user:hub:<account>`; `kind` is `dm`;
`initial_members` is exactly `[{principal_did: "user:hub:<account>",
runtime_id: <user's runtime>, hub_id: <account>, identity_key:
"user:hub:<account>"}, {principal_did: <peko signing DID>, runtime_id:
null, hub_id, identity_key, name}]`; `author_signature` is empty (the
runtime signature covers it). Any other unsigned invite is refused.

### 5¾.3 Mirror `members.json` partition (Phase 12a)

`join_remote` re-partitions the invite's source-keyed membership
snapshot to the receiver's view:

- `members` (local) is exactly the receiver's own principal id —
  resolved by the host bootstrap (`AppState::dm_channel_mirror_bootstrap`)
  from the invitee row (the snapshot row with `runtime_id: None`,
  which carries the invited principal's DID). This is what makes the
  mirror visible to `list_for_principal` (the boot sweep) and lets
  the receiver's own `post` pass the membership check — source-side
  id forms never match the receiver's local `prin_<uuid>`.
- `remote_members` is the creator (filed under the envelope's
  `source_runtime_id`) plus every snapshot row carrying a
  `runtime_id`, deduped on the `(runtime_id, principal_id)` pair —
  so the receiver's own posts fan back out to the source runtime.
- Invitee rows (`runtime_id: None`) are dropped once the receiver's
  local principal is resolved; they carry no receiver-local meaning.

The source side, symmetrically, records the invitee as a
`RemoteMember` when the invite fans out
(`TunnelChannelPort::fanout_dm_invite` calls `add_remote_member`
before sending), with `principal_id` = the invitee's bare id/DID
(its `@<runtime>` routing suffix stripped).

### 5¾.3½ Cross-runtime envelope signatures v2 (ADR-058, 2026-09-16)

`TunnelChannelEvent` / `TunnelChannelInvite` envelopes on the tunnel
wire carry TWO signatures, both **compact JWS** (EdDSA / RFC 7515,
embedded payload, header `{"alg":"EdDSA","typ":"JWS"}`,
base64url-no-pad; signing input `b64u(header) || "." ||
b64u(payload)` — canonical by construction, so the hub's
`JSON.parse`→`stringify` relay round-trip cannot break them):

- `signature` — the source **runtime** counter-signature, verified
  against the key derived from `sourceRuntimeId` (`did:key`).
- `authorSignature` — the **author principal**'s signature over the
  SAME payload segment (byte-identical binding), verified against the
  key embedded in a `did:key` `sourcePrincipalDid`. Empty when the
  author has no vault-backed key (legacy runtime-vouched path).

Both JWS embed one JSON payload, versioned `peko-channel-event/2` /
`peko-channel-invite/3`, with snake_case fields: every envelope field
(`request_id`, `source_runtime_id`, `recipient_runtime_id`,
`source_principal_did`, `channel_id`, plus `creator`, `creator_did`,
`name`, `kind` (`dm` / `group`, ADR-082) for invites), the inner payload as
`event_b64u` / `initial_members_b64u` (base64url-no-pad of the
serialized `ChannelEvent` / `InitialMember[]` bytes), and `iat`/`exp`
(Unix seconds; sender mints `exp = iat + 300`). Receivers reject
payloads with `now > exp + 30s` or `iat > now + 60s`, any
envelope↔payload field mismatch, and — for `did:key` authors — a
missing/invalid author signature or (events) a non-member author /
(invites) `creator_did != source_principal_did`. The v1 bespoke
length-prefixed pre-image is deleted (no compat shim, pre-launch).

Principal DIDs of new principals are `did:key` of the principal's own
ed25519 key (D1); the seed lives in the vault under the
`principal-identity` namespace as `{did}#keys-1` (base64-STANDARD
32-byte seed, `ed25519-raw-base64`, `system_owned`).

### 5¾.3¾ Conversation requests over IPC

About a conversation the caller is a member of; annotations and sitting in are
for local callers only:

- `channel_annotations { channel_id }` → `channel_annotations_result { channel,
  rev, annotations }`, and `channel_annotate { channel_id, on?, label?, text?,
  remove?, id? }` → `channel_annotated { channel, rev, annotation?, removed? }`
  (ADR-155 D1).
- `channel_sit_in { channel_id }` and `channel_sit_in_set { channel_id,
  principal?, on: others|all|off, brief? }` → `channel_sit_in_result { channel,
  peko?: {local_id, name}, on, brief }` (ADR-155 D4).
- `channel_undelivered { channel }` → `channel_undelivered_result { channel,
  msg_ids }`: posts still in the outbox (§5¾.2⅞) for a member on another
  computer, oldest first.

Rows of `channel_read_state_result` carry `annotations_rev` and `sit_in: {peko,
on}` for these.

### 5¾.4 Read/write performance notes (2026-09-03)

The append path is O(1) in the common case: `ChannelStore` keeps a
per-page `(line_count, byte_len)` cache (in-memory only) and trusts a
page's entry only when the file's current byte length matches —
rotated pages are immutable so their entries never go stale, and an
external append to the current page changes its length and forces a
recount. `members.json` read-modify-write cycles
(`invite` / `leave` / `add_remote_member`) hold a `FileLock` on the
members file (distinct from the `events.jsonl` append lock).

Reads come in three shapes on `ChannelPort`:

- `peek` / `peek_with_ids(since)` — forward walk from a line-number
  cursor; pages entirely behind the cursor are skipped via their
  cached line counts without being opened.
- `peek_tail(limit, before)` — the canonical "newest N messages" chat
  read. Only the pages intersecting the returned range are read and
  only the returned `limit` lines are JSON-parsed. Returns
  `TailPage { events, has_more }`; page backward by feeding the
  page's oldest line id back as `before`. `has_more` tracks the raw
  log, so a terminal page can be empty when only
  `Created`/`MemberJoined` lines remain.
- `search(ChannelQuery)` — bounded backward filtered scan over
  `Posted` events (`text` case-insensitive substring, `author` exact,
  `before` anchor, `limit` cap). Walks pages newest→oldest and stops
  at `limit` matches or `SEARCH_MAX_SCAN_LINES` (100k) examined
  lines; `SearchPage.resume_before` + `has_more` continue the scan
  into older history. There is no index by design — the scan is the
  bounded minimum.

The `ChannelPeek` IPC carries `tail`/`before`/`query`/`author` on the
request and `event_ids` (line ids parallel to `events`) + `has_more` +
`resume_before` on the result — all `#[serde(default)]`, so older
peers ignore them. `PrincipalLog` carries the same `query`/`author`
filters for principal threads. The
`ChannelRead` tool returns `{channel, events, has_more, next_cursor}`
with a per-event `id` field, tail-anchored by default, `since` for
forward catch-up, `before` for backward paging, and `query`/`author`
for search.

---

## 6. Principal Snapshot Format (.peko)

A `.peko` file is a runtime-local tar.gz snapshot, inspectable with
`tar -tf snapshot.peko` and `tar -xOf snapshot.peko manifest.toml`.

```text
manifest.toml
config/peko.toml
identity/did.json
identity/keys.enc              # plaintext KeyPairExport JSON
roles/                         # role prompts
sessions/                      # JSONL pages + routing/ownership indexes
cron/                          # authored schedule and run history
plans/                         # plan DAGs
tools/ skills/ mcp/ hooks/ kb/ workflows/ plugins/ avatar/  # workspace files
workspace/                     # the rest of the workspace
```

`workspace/` holds every other top-level file and folder of the peko's
workspace: `public/`, each conversation's own folder and notes
(`contacts/<conversation>/`), received files, `seed/`, and anything the owner
added. An import restores `workspace/<path>` to `<path>` under the workspace
root, and refuses a path whose first part is a name a snapshot carries another
way (the folders above, `roles`, `peko.toml`, `POLICY.md`, `ACCESS.toml`) or
starts with a dot. Dot-files at the top of a workspace are not packed. A
runtime older than this folder ignores it.

The flat TOML manifest is packaging metadata, never behavior configuration:

```toml
format = "peko-snapshot-v1"
name = "researcher"
did = "did:peko:local:researcher:0123456789abcdef"
created_at = "2026-10-02T08:00:00Z"
peko_version = "0.1.0"
description = "Optional description"
# Optional; omitted when empty in older and current snapshots.
executable_files = ["skills/check/scripts/check.sh"]

[files]
"config/peko.toml" = "sha256:<64 lowercase hex digits>"
"identity/did.json" = "sha256:<64 lowercase hex digits>"
"identity/keys.enc" = "sha256:<64 lowercase hex digits>"
```

Every payload file must appear exactly once in `files`; `manifest.toml` itself is
excluded. Missing files, checksum mismatches, undeclared payload files, unsafe
paths, duplicate archive entries, and non-file entries fail before restore.
Directories in a tar are skipped. `--force` permits overwrites, never corruption.
The optional `executable_files` list contains only declared files under
`tools/`, `skills/`, `mcp/`, `hooks/`, `kb/`, or `workspace/`. It is bound by the preview’s
manifest checksum and included in the executable inventory. On Unix these
files restore as `0755`; other workspace files restore as `0644`. Original
ownership and special mode bits are discarded. Missing metadata means no
executable files. Collection rejects links and special files; linked workspace
restore destinations are rejected before writes.
`PrincipalManifest::from_toml` rejects old `[principal]`/`[layers]` manifests with
“re-export from the source runtime” guidance.

Snapshot collection excludes `cache/`, `locks/`, and `memory_index.json`. Import
preserves DID and verbatim boot state when the package carries Local state;
cron jobs are rebound to the imported principal's effective id. A package with
no Local state resets boot inference; a keyless package directs the operator to
`peko create <name> -s <seed.toml>`. Seeds remain plain TOML, grounded with a new DID.

Before local CLI import, the preview prints DID, payload file count, every hook
id and complete `hook.toml` (binds, command, args), every MCP id and complete
server manifest (commands/args included), and skill ids. The optional request
`expected_manifest_checksum` matches the preview's `manifest_checksum` to prevent
changing the displayed manifest before import. Checksums then bind payload bytes.
`principal.snapshot_import` records the same `ExecutableInventory` as a Security
event with caller attribution, before writes. Definitions are retained verbatim,
including malformed ones; preview does not execute them. There is no approval UI.

---

## 12. Workspace MCP server definitions

**Location:** `<principal-workspace>/mcp/<server-id>/server.json` (ADR-075).
The directory ID is canonical. Registered methods use `mcp__<server>__<method>`;
unsafe, long or ambiguous names receive a stable digest suffix to fit model API
character/64-byte limits. Remote method names remain exact and are bound directly.
Native definitions use `schema_version: 1`;
unknown fields and invalid transport combinations fail explicitly.

```json
{
  "schema_version": 1,
  "transport": { "type": "stdio", "command": "python3", "args": ["server.py"] },
  "cwd": ".",
  "env": { "SERVICE_TOKEN": { "credential": "api_token" } },
  "startup": "auto",
  "startup_timeout_ms": 30000,
  "tool_timeout_ms": null,
  "health_check_interval_secs": 30,
  "max_restarts": 0,
  "reserved_parameters": {
    "principal_id": { "source": "runtime", "field": "principal_id" },
    "session_id": { "source": "runtime", "field": "session_id" }
  }
}
```

| Field | Contract/default |
|---|---|
| `transport` | `stdio` with `command`/`args`; `streamable_http` with `url`; compatibility `sse` with `endpoint` |
| `cwd` | Stdio working directory; relative to the manifest directory; defaults there |
| `env`, `headers` | String values bound as `{ "value": "literal" }` or `{ "credential": "local_slot" }`; env is stdio-only, headers HTTP-only |
| `auth` | Default `{ "type": "none" }`; HTTP bearer `{ "type": "bearer", "credential": "slot" }`; OAuth `{ "type": "oauth" }` with optional client_id/authorization_endpoint/token_endpoint/scopes/resource |
| `startup` | `auto` (default), `eager`, `lazy`; cold catalogs always discover; valid cached auto/lazy catalogs defer connection |
| `startup_timeout_ms` | 30000; discovery also has a bounded aggregate deadline |
| `tool_timeout_ms` | Optional; absent/null means no additional MCP method deadline |
| `health_check_interval_secs` | 30; zero disables periodic health checks |
| `max_restarts` | Zero has no attempt cap; positive values cap automatic retries after the initial attempt; reconnect resets it; failures back off 2–64 seconds |
| `reserved_parameters` | Runtime identity/context, static JSON values, or local credential slots; removed from model schemas and injected at execution |
| `sampling` | Opt-in `{ "model": "optional-model-id", "max_output_tokens": 4096 }`; otherwise uses current principal model and actual owner quota; legacy SSE sampling is unsupported |

Runtime fields are principal_id/principal_name/session_id/agent_id/workspace/run_id/tool_call_id.
Missing runtime values and caller overrides fail. Child processes receive the minimal
runtime process environment plus declared values, with no `${ENV}` substitution.

Credential slots expand only to `mcp:principal:<local-principal-id>:<server-id>`.
OAuth uses slot `oauth_token`, material access token and metadata refresh_token,
expires_at, client_id and endpoint/auth binding. Secrets remain in the encrypted
vault. Workspace snapshots contain definitions/slot names, never these vault entries.

Local metadata cache: `<principal-local-root>/mcp_cache/<server-id>.json`, version 1,
owner, configuration/credential revision digest and inventory (tools/resources/prompts,
server instructions, fetched_at). Reuse expires after 30 minutes and rejects a changed
owner or identity; files are bounded to 8 MiB. Cache is excluded from workspace snapshots.

Legacy unversioned JSON and single-entry `manifest.yaml` with `mcp_servers` normalize
to the same typed definition. Flat JSON/YAML files use their stem as ID. Duplicate
files/IDs, mismatched legacy names, multiple YAML servers, unknown fields, binary
bundles and unscoped raw-secret references require explicit migration. Daemon-global
MCP configuration and reload IPC no longer install servers; move definitions and
credential slots into the selected principal explicitly.

---

## 13½. IPC — `ExecuteTool` Packet (ADR-061 phase 1)

The daemon's IPC protocol is one JSON datagram per message over a unix socket
(`$PEKO_HOME/run/daemon.sock` or `~/.peko/run/daemon.sock`, override
`PEKO_DAEMON_SOCK`) or a Windows named pipe; packets there are
capped at `MAX_PACKET_SIZE = 60 000` bytes (the HTTP door of ADR-121 carries
the same packets up to 16 MiB, so an answer clipped for the socket arrives
whole there). `ExecuteTool` is the synchronous
tool-execution variant — the callback surface for agent-authored workflow
processes (`sdks/python/peko_workflow`), with server-side attribution
(the command line never executes tools, ADR-021).

**Request** (`RequestPacket::ExecuteTool`):

```json
{
  "type":        "execute_tool",
  "request_id":  1,
  "tool_name":   "Glob",
  "params":      { "pattern": "*.py" },
  "session_key": "agent:researcher:cli:default",
  "workspace":   "/path/to/workspace",
  "run_token":   "optional — ADR-061 phase 2b"
}
```

The wire carries *where the call lands* (`session_key`), never *who the caller
claims to be* (ADR-057): the daemon parses the key and resolves the owning
principal server-side; an unknown key simply yields an unattributed call.

**`run_token`** (phase 2b, ADR-061 D6): when present, the token must validate
against the daemon's in-memory `RunTokenRegistry` (unknown or expired fails
closed) AND its recorded `session_key` / `principal_name` must match the
packet's `session_key` — a mismatch fails closed. Validation failure answers
with a transport-level `{"type": "error", ...}` (not a `success: false`
result). The token only *authenticates*: identity still derives from the
session key, never from the token. Tokens are minted by the `Workflow` tool
at spawn (32 random bytes, base64url; it lives as long as the run, at most the
run's timeout plus 60 s when it has one) and injected
into the workflow process as `PEKO_RUN_TOKEN`; the registry is in-memory and
dies with the daemon. Without a `run_token` the call is trusted as any local
request is.

**Caller-awareness** (in-memory record, *not* a wire change): each registry
entry also carries `caller_session_id` — the canonical session UUID of the
tree node the `Workflow` tool was invoked from (`None` for no-context
spawns). On a validated call the handler threads it into
`ToolContext.session_id` in place of the session-key string, so
tree-relative tools (`Agent`, the session layer's ownership guards) classify
the workflow caller as that node — spawns parent under it, ownership guards
see its ancestors. Tokens without a node (and tokenless calls) keep
threading the session-key string — the dangling, fail-closed behavior. A
node id whose session has since been deleted degrades to dangling at the
session layer, which owns that decision. The `Session` builtin itself is
caller-aware on this path (`CallerAwareSessionTool`, registered system-scope
at daemon start): it builds the per-call `SessionManagerRuntime` from the
threaded ctx — `status`/`history`/`list` and the ownership guards see the
calling node; tokenless or no-node calls degrade to dangling exactly as a
session with missing metadata does on the agent path.

**Response** (`ResponsePacket::ToolExecuted`) — the F37 funnel's
`tool_result_from_hook` triplet:

```json
{
  "type":       "tool_executed",
  "request_id": 1,
  "content":    "matches: [\"a.py\"]",
  "result":     { "matches": ["a.py"] },
  "success":    true,
  "truncated":  false
}
```

- `content` — the display string the agentic loop would feed the model.
- `result` — the structured value (`null` when truncated).
- `success` — `false` for tool errors and dispatcher validation failures
  (a refusal is data, not a transport error; `content` says why).
- `truncated` — when the serialized payload would exceed the datagram budget,
  `result` is dropped to `null` and `content` is clipped until the packet
  fits, suffixed with `[truncated by peko: result exceeded the IPC packet
  budget]`.

A funnel-internal failure instead answers `{"type": "error", "request_id": N,
"message": "…"}`.

---

## 13⅝. IPC — `principal_send_stream` packets

A streaming send answers a sequence of packets, all carrying the request's
`request_id`, with `heartbeat` packets every two seconds in between:

| Packet | Fields | When |
|---|---|---|
| `principal_sent_iteration` | `iteration` (from 1) | Each agentic iteration starts. |
| `principal_sent_thinking` | `delta` | Reasoning text. **Owner only.** Deltas; a final full-text event is not repeated after them. |
| `principal_sent_tool_start` | `tool_id`, `name`, `input`? | A tool call starts. |
| `principal_sent_tool_end` | `tool_id`, `name`, `success`, `duration_ms`, `output`? | A tool call finishes. |
| `principal_sent_chunk` | `delta` | Assistant text. |
| `principal_sent_done` | `content` | The final answer (success only). |
| `run_summary` | `iterations`, `usage`, `tool_errors` | Once per run. |
| `error` | `message` | The run failed (`stopped by user` after `principal_stop`). |
| `done` | `success`, `error` | Last. `success: false` with `error: "[queued] …"` means the thread was busy and the message was queued; its reply is posted to the DM channel. |

`input` and `output` are present only when the caller is the peko's owner:
a short summary of the call's arguments and an excerpt of its result, both
redacted by the tool ledger's redactor (ADR-079 D3: known runtime secrets,
sensitive keys, credential shapes) and capped at 1 KiB. Any other caller
sees tool names and status only, and no thinking — a peko's results and
reasoning can quote its owner's private context. `tool_errors` messages are
redacted the same way.

```json
{"type": "principal_sent_tool_start", "request_id": 7, "tool_id": "call_1", "name": "Bash", "input": "{\"command\":\"date\"}"}
{"type": "principal_sent_tool_end", "request_id": 7, "tool_id": "call_1", "name": "Bash", "success": true, "duration_ms": 12, "output": "Tue Oct 27"}
```

peko-desktop parses these packets; their exact shapes are pinned by
`peko-rs/core/src/ipc/fixtures/desktop_stream_responses.json`.

---

## 13⅞. The HTTP door (ADR-121)

Off unless `runtime.toml` sets `[network] http`. Needs
`enable_api_key = true` in `{config_dir}/runtime/auth_config.toml` (every
field there has a default) and a key in `{config_dir}/runtime/api_keys.toml`:

```toml
version = "1"

[[key]]
id = "pkr_AbCdEfGh"              # pkr_ + the key's first 8 characters
hash = "$argon2id$v=19$m=19456,t=2,p=1$…"
name = "helpdesk"
created_at = "2026-11-24T10:00:00Z"
scopes = ["Owner"]               # Read | Write | Admin | Owner | Relay
enabled = true                   # false once revoked
```

The engine re-reads the file when it changes. While it does not parse, the
keys already loaded go on working (none, if the engine started with it), and
making, revoking or deleting a key is refused and leaves the file as it is.
`Owner` makes the caller
count as the local owner, except for `auth_api_key_*`, which only the
socket answers. A `principal_send` or `principal_send_stream` with no
`send_as` speaks as the owner, so only an `Owner` or `Admin` key may send
one; any other key names the visitor. `Relay` (without `Owner` or `Admin`)
may make only `principal_send` and `principal_send_stream` with `send_as`
(a `visitor:<id>`, not a website door's `web.…` visitor), and
`principal_sent_watch`, which then follows only conversations with
`visitor:local:<id>` visitors other than `web.…` ones; the door refuses
anything else with 403. It may also `POST /v1/files` and attach only
`upload:` files. An `Owner` key cannot send as a `web.…` visitor either:
those belong to the visitor door.

| Route | Request | Answer |
|---|---|---|
| `POST /v1/call` | `application/json`: one `RequestPacket`, `request_id` optional, at most 60 000 bytes | `application/json`: the one packet; or `text/event-stream`, one `data: <packet>` event per packet, when the request writes more than one or the client sends `Accept: text/event-stream`. Heartbeats are dropped from a JSON answer |
| `POST /v1/files?name=<file name>` | `application/octet-stream`, at most 20 MB; `owner` or `relay` key | `{"file": "upload:<32 hex>", "name": "<safe name>", "size": <bytes>}` |
| `GET /v1/files?path=<absolute path>` | `owner` key; the path, links followed, inside a peko's `attachments/` or `contacts/<conversation>/attachments/` | The bytes, with `Content-Type`, `Content-Length`, `Content-Disposition: attachment` |
| `GET /v1/files?channel=<id>&sha256=<digest>` | `owner` key | The bytes of the channel's stored copy (ADR-094) |
| `GET /v1/schema` | any valid key | `docs/reference/ipc-schema.json`: the JSON Schema (draft 2020-12) of `RequestPacket`, `ResponsePacket` and `AuthenticatedRequest`, each variant marked `x-stability` |

Every request carries `Authorization: Bearer <key>`. Refused before any
handler runs: a `Host` that is not the bound address (or
`localhost:<port>` on loopback) or one of `http_hosts` (403), an `Origin`
header (403), `OPTIONS` (405), a wrong content type (415), a missing or
unknown key (401), a key past its rate limit (429), too large (413),
uploads waiting past 256 MB together (507). A refusal is
`{"error": "<reason>"}`; the engine's own errors are `error` packets with
status 200. No CORS header is sent.

**The visitor door (ADR-146)** is a second listener (`[network] visitors`),
for pages of the websites a peko lists in `[visitors] origins`. It takes
no key and has none of the routes above.

| Route | Request | Answer |
|---|---|---|
| `POST /v1/visitor/session` | `application/json` `{"peko": "<handle>", "name"?: "<text>", "identity"?: "<identity token>"}`; optionally `Authorization: Bearer <token>` of an earlier session | `{"token", "visitor": "web.<id>" or "<sub>", "identified": <bool>, "peko": {"name"}, "greeting"}`; `401` for an identity token that does not verify. A new anonymous visitor is counted against `new_visitors` and the door's per-address rate; a returning one is not, nor is a named one. A named visitor's door token carries the identity's `exp` (`"x"`) and is not renewed without a fresh identity token; it stops working when `identity_key` is removed |
| `POST /v1/visitor/messages` | `application/json` `{"text", "reply_to"?, "answers"?}`, at most 4,000 characters; bearer token | `202 {"accepted": true}` once the post is in the conversation; `409` when the engine refused it |
| `GET /v1/visitor/events?after=<message id>` | bearer token | `text/event-stream`: `event: failed` (`{"retrying": <bool>}`: the last turn failed and nothing was posted), `event: post` (a message, see below), `event: activity` (`{"phase": "thinking" \| "working" \| "writing" \| null}`), comment lines to keep it open. Posts after `after` first, then live |
| `GET /v1/visitor/history?limit=<1–100>&before=<cursor>` | bearer token | `{"messages": [...], "before": <cursor or null>, "more": <bool>}`, oldest first |
| `GET /v1/widget.js` | none | The chat widget |

A message as a page gets it: `{"id", "from": "you" | "peko", "name"?,
"text", "at", "options"?, "ask"?, "answers"?, "reply_to"?, "files"?:
[{"name", "size"}]}`. It carries no actor address and no path.

Every `/v1/visitor/*` request must carry an `Origin` the peko lists;
answers carry `Access-Control-Allow-Origin` for that origin only, and a
preflight (`OPTIONS`) is answered for an origin some peko lists. A peko
that does not exist, one with no `origins`, and one that does not list
the origin answer `404 {"error": "not found"}` alike. A `Host` that is
not the bound address or one of `visitor_hosts` is refused (403). A token
is `<base64url payload>.<base64url HMAC-SHA256>` under
`{config_dir}/runtime/visitor_token.key` (32 random bytes, made on first
use, mode 0600); it names the peko by local id and the visitor, and is
good for 90 days. A reached limit is `429` with `"limit"`: `budget`,
`new_visitors`, `rate`, or `streams` (a visitor may hold six event streams
open at once).

Behind the routes the door sends the engine's own requests as the local
owner would for a visitor: `principal_send_stream` with `send_as`,
`principal_log` and `principal_log_watch` with `peer`.

Uploads wait in `{config_dir}/run/uploads/<id>/<name>` (mode 0700): a
send naming `upload:<id>` in `attachments` copies the file into the
peko's workspace and removes it; others are deleted after an hour and when
the engine starts. Each call, upload and download is an audit event
(`http.call`, `http.upload`, `http.download`) with the key's id.

Every request and response type is marked `stable` or `internal` in
`peko-rs/core/src/ipc/stability.rs` (ADR-121 D6), and its schema is in
`docs/reference/ipc-schema.json` (generated; `request_id` is required there
because the socket requires it, while the HTTP door fills one in).

---

## 13¾. `ModelCall` — one-shot inference + the judgment wire (ADR-061 phase 2a)

`ModelCall` is a built-in tool providing **one-shot inference: no session persistence, no
tool-calling loop, no streaming**. Every call is attributed server-side to the
calling principal (from `ToolContext.principal_name`, never from the params),
refuses to run without one, and charges that principal's quota meter from
provider-reported usage after the call.

**Mode selection** — exactly one per call:

- **Completion** — `prompt` present. One non-streaming chat completion with
  `tools: None`.
- **Judgment** — `state` + `questions` present. POSTs to the resolved entry's
  decision API (below). `system` / `max_tokens` are rejected in this mode.

No sampling settings (`temperature`, `top_p`, `top_k`) reach any model: the
runtime sends none, in either mode or in any other call.

```json
{
  "model":       "string? (catalog id; defaults to the principal's preferred_model_id)",
  "prompt":      "string?  (completion mode)",
  "system":      "string?  (completion mode)",
  "max_tokens":  "integer? (completion mode)",
  "state":       "string | object?  (judgment mode)",
  "questions":   "object?  (judgment mode — map of question key → spec)"
}
```

Completion result:

```json
{ "mode": "completion", "text": "…", "model": "<catalog id>",
  "usage": { "input": 12, "output": 40, "total": 52 } }
```

### `ModelSpec.decisions` (models.toml)

Judgment mode is gated on a catalog opt-in flag so an ordinary chat entry can
never be mistaken for a decision API:

```toml
# ~/.peko/models.toml
[entries.jev]
display_name = "Jev"
api_format   = "openai_completions"      # inert for judgment mode
base_url     = "https://api.example.com" # POSTs go to {base_url}/v1/evaluate
model_id     = "jev-1"
requires_key = true
credential_id = "jev"                    # vault credential, as for chat models
enabled      = true

[entries.jev.spec]
decisions = true                         # ← the flag; serde-default false
pricing = { input_per_million = 0.042 }  # judgment APIs bill input only
```

Like the other `ModelSpec` fields, `decisions` is **hand-edit-only** — no
`peko model add` / `peko model edit` flag sets it (`edit` covers `--note`
only). It surfaces read-only via `peko model show` (`spec.decisions`),
`--json`, and the `ModelList` tool. Old `models.toml` files load unchanged
(`#[serde(default)]` ⇒ `false`).

### Judgment wire shape

Request — `POST {base_url}/v1/evaluate` with `Authorization: Bearer <credential>`
(the vault credential resolved through the same chain as chat providers; the
header is omitted when the entry has `requires_key = false`). `questions` is
passed through verbatim:

```json
{
  "model": "jev-1",
  "state": "deploy failed twice",
  "questions": {
    "continueWorking": { "type": "boolean", "instructions": "Is there pending work?" },
    "priority":        { "type": "choice", "options": ["high", "low"], "instructions": "…" },
    "severity":        { "type": "score", "min": 1, "max": 5, "instructions": "…" }
  }
}
```

Response — the runtime requires a top-level `answers` object and passes each
per-question answer through **verbatim** (`probability` rides along when
present); the choice/score response fields are intentionally not pinned.
An optional `usage` block (`input_tokens` / `prompt_tokens` / `input`,
`output_tokens` / `completion_tokens` / `output`) is metered when present:

```json
{
  "answers": {
    "continueWorking": { "answer": true,  "probability": 0.92 },
    "priority":        { "answer": "high", "probability": 0.70 },
    "severity":        { "answer": 4,      "probability": 0.61 }
  },
  "usage": { "input_tokens": 1200 }
}
```

Judgment result returned to the caller:

```json
{ "mode": "judgment", "model": "jev",
  "answers": { "continueWorking": { "answer": true, "probability": 0.92 } },
  "usage": { "input": 1200, "output": 0, "total": 1200 } }
```

(`usage` is omitted from the result when the response carried none; in that
case only the meter's request counter advances — token counts are never
synthesized from request params.)

---

## 13⅞. `Workflow` runner + the `workflows/` directory (ADR-061 phase 2b)

Workflows are **agent-authored Python files at `<workspace>/workflows/*.py`**
(D1) — procedural memory following ADR-050's presence-equals-visibility rule:
a dropped file appears in the per-turn `workflows` prompt catalog (the tail
`<runtime-context>` message) on the next iteration — one
`- {name}: {first docstring line} (workflows/{name}.py)` line per file,
sorted, mtime-keyed cache, 8 KB cap with a list-the-directory pointer on
overflow. No CLI tree, no restart.

The `Workflow` built-in runs one as a subprocess:

```json
{ "path": "triage.py", "args": ["--fast"], "timeout_ms": 300000 }
```

- `path` is relative to `<workspace>/workflows/`; it is canonicalized and
  anything escaping that directory (absolute paths, `..`, symlink escapes)
  is refused, as are non-`.py` targets and missing files.
- `timeout_ms` is optional; without it (or with 0) a run has no time limit. On
  timeout or abort the script and every process it started are killed.
- `input` is optional and is written to the script's stdin: an object as JSON,
  a string as it is (ADR-143).
- stdout/stderr are captured as bounded TAILs (16 KiB each); a truncated
  stream is prepended with `[… truncated by peko: showing the last 16 KiB …]`
  and carries `stdout_truncated` / `stderr_truncated: true`.

Result:

```json
{ "workflow": "triage.py", "success": true, "timed_out": false,
  "exit_code": 0, "duration_ms": 812,
  "stdout": "…", "stderr": "",
  "stdout_truncated": false, "stderr_truncated": false }
```

(`exit_code` is `null` when the process was killed by signal/timeout;
`timed_out: true` marks the timeout path, which returns partial output as
data rather than an error.)

**Spawn-time environment** (D6): the child gets a *minimal* env — never the
daemon's (secrets must not leak). Only `PATH` / `HOME` / locale / temp-dir /
Windows platform vars pass through, plus the identity set:

| Variable | Value |
|---|---|
| `PEKO_DAEMON_SOCK` | the daemon's unix socket (`$PEKO_HOME/run/daemon.sock`) |
| `PEKO_WORKSPACE` | the calling principal's workspace path |
| `PEKO_PRINCIPAL_ID` | the calling principal's stable id |
| `PEKO_SESSION_KEY` | the calling session's attribution key (below) |
| `PEKO_RUN_TOKEN` | freshly minted run token (see §13½ `run_token`) |
| `PEKO_WORKFLOW_DEPTH` | nesting depth of the spawned process (agent-spawned = 1) |
| `PEKO_ACTING_FOR` | the actor the run acts for (ADR-078) |
| `PEKO_ACTING_FOR_TRUST` | that actor's trust |

`PEKO_SESSION_KEY` is constructed server-side so that
`parse_session_key(key).agent` is the calling principal's name — the segment
`ExecuteTool` attribution resolves from. The agent-loop path (where the tool
sees the session UUID) yields `agent:{principal}:workflow:{session_uuid}`;
a nested workflow→`ExecuteTool` path reuses the parent's key verbatim.

**Recursion guard** (D8): a call at `PEKO_WORKFLOW_DEPTH >= 2` is refused
("a workflow may not spawn itself"). On the `ExecuteTool` path the depth is
server-derived — the handler strips any client-supplied `_workflow_depth`
param and stamps the validated run token's recorded depth instead — so the
guard cannot be spoofed from the wire.

---

## 15. Type Reference

| Type | Format | Example |
|-----------|--------|---------|
| `SessionId` | UUID | `0b7c5a7e-4a0e-4b0e-9a51-6d2c8e1f0a37` |
| `PrincipalId` | `prin_` + 32 hex characters | `prin_5f0c…` |
| `ChannelId` | `chan_…`, `dm_…`, `group:…`, `principal:…`, `user:…`, `visitor:…` (§5¾.½) | `chan_01qwjy2l` |
| `ActorRef` | `<kind>:local:<id>` or `<kind>:hub:<UUID>` (ADR-073) | `user:local:local` |
| `SessionTrigger` | Enum | `user \| cron \| webhook \| event \| file_watch \| branch \| spawn` |
| `WakePolicy` | Enum | `human \| mention \| off` |

---

## Retired formats

Formats of earlier versions. Nothing reads them now unless the table says so.

| Format | Replaced by | Decision |
|---|---|---|
| `config.toml` of an agent image (`[agent]`, `[base]`, `[[hooks]]`) | A peko's `peko.toml` and the plain files of its workspace | ADR-041, ADR-066 |
| Prompt files of an agent image (`BOOTSTRAP.md`, `IDENTITY.md`, `SOUL.md`, …) | `peko.toml` `[identity]` / `[intent]`, `roles/` and `kb/` | ADR-064 |
| `team.toml` and `.team` packages | Pekos and groups | ADR-039, ADR-041 |
| `.agent` packages, OCI manifests and layers | The flat `.peko` snapshot (§6). An old snapshot is refused with a request to export it again on the computer it came from | ADR-066 |
| `.ext` packages and extension manifests | Plain files under `skills/`, `mcp/` and `hooks/` | ADR-066 |
| Local registry store, push and pull | Snapshots are files; PekoHub distributes seeds | ADR-066 |
| `run/state.db` (instances, sessions, teams) | `sessions.json` and `peers.json` (§5.4) | |
| Executables under `tools/`, called over stdin and stdout | MCP servers (§12) and workflows (§13⅞) | ADR-062 |
| `chat_logs/` | The channel of the conversation (§5¾). Old files stay on disk, unread | ADR-048 |
| `<session-id>.context.cache` | Nothing; see §5.5 | |

---

## Tool binding lifetimes (ADR-069)

Tool catalogs are in-memory maps keyed by `(tool_name, PrincipalId)`. The daemon
catalog stores runtime defaults and principal services. A run's private overlay
stores its Agent/Session executor adapters and inherits live parent registrations.
ModelList is a principal service shared by every run. Lookup searches principal
entries across the
layers before system defaults. Wire definitions are sorted and deduplicated;
tool names are exact.

Workflow/IPC callbacks select live run bindings using server-attributed
`(PrincipalId, caller_session_id)` keys and weak runtime references. Expired
bindings fall back to daemon caller-aware adapters. Principal async executors
retain their task registries across turns; each task still records its caller
session for completion routing. These are runtime lifetime changes, with no new
persisted session, task, cron, or workflow fields.

## ADR-073 dual identities and conversations

`runtime/actors.json` contains actor records with `info` (`address`, `local_id`,
`hub_id`, `kind`, `registration`, `name`, `mention`, and for people `handle`,
their PekoHub handle under ADR-124), an immutable `identity_key`,
and optional private `signing_did`. Private `historical_aliases` preserve address
resolution for past authors and memberships after promotion/unlinking; they are
not accepted by public `resolve_actor` routing. The registry is a routing index:
which principals learned which contacts lives in each principal's contact book
(below), not here. The identity key and signing DID are omitted
from tool profiles. Under ADR-077, `local_id` and `hub_id` are optional, with at
least one present. Local-only actors have a local ID, registered local principals
have both, and remote pekos/accounts/visitors have only a Hub ID (`local_id:
null`). Canonical addresses prefer `kind:local:<id>` when a local ID exists,
otherwise `kind:hub:<UUID>`. Remote actors acquire no local proxy alias.
Registry writes use a file lock and atomic replacement. Aliases and immutable
keys cannot belong to distinct actors. Startup reconciles legacy proxies against
the complete hosted-principal inventory, preserving real hosted IDs and recording
retired proxy aliases privately. Failed principal loads skip reconciliation. Local
and Hub scopes remain distinct in authorization checks; every check compares the
registry's immutable keys (ADR-081 D1).

`peko.toml` stores `id`, `actor_key`, signing `did`, `owner`, and `exposure`
(`local_only`, `private`, `public`). It holds no Hub ID: the registry is the only
source of a principal's Hub link, written only by its registration receipt. New
principals are local-only until an explicit registration receipt. Signing keys
are vault-backed.

`runtime/pekohub.toml` stores only the Hub tunnel `url` and optional `tls`; the
runtime is known to Hub by its identity DID (`runtime/identity.toml`). There is no
terminal login file: the terminal is the local user, whose registry record carries
the fixed key `local@<runtime DID>` and, once the runtime is registered, the account
as its Hub alias.

`runtime/typing.json` (ADR-161 D3) keeps *Show when I'm typing* for the
folder's person on this computer: `{"enabled": false}` while it is off; a
missing file reads as on. Off, the engine takes no typing starts from Peko
Chat or the phones paired here and tells no one; seeing others type does
not depend on it.

`runtime/signed_out.json` (ADR-151 D7) marks a folder whose person signed out:
`{"account": "user:hub:<id>", "at": "<RFC 3339>"}`. The folder stays theirs and
the computer stays on their device list; while the file is there the engine boots
with its pekos paused (no turn, schedule, tunnel or door) and `tunnel_status`
reports `signed_out`. Signing in again removes it. The PekoHub sign-in itself
(`provider:pekohub/default` in the vault) is written by the engine only once a
sign-in ends on the account's device list (`account_sign_in`).

A device list may carry the account's recovery key (ADR-151 D3): an `add` of
`{"kind": "recovery", "name": "Recovery key", ...}` whose `id` is the did:key of
an ed25519 key shown to the person once (52 Crockford characters in groups of
four) and kept nowhere. It is never the first link, at most one is on a list,
and a link it signs may only add a `computer` or `phone`. `device_lists.json`
keeps `recovery_seen`: the devices a recovery key added that the owner kept or
removed.

Conversation `SessionEntry.channel_id` is the sole binding. Binding clears
`peer_type`/`peer_id`, and index backfill does not restore actor stamps onto a
channel-bound entry. Per-principal session paths live in channel `meta.json.bindings`;
DM `participants` identify its fixed pair, while group rosters use current membership.
DM IDs hash `peko-dm-v1\0` plus sorted immutable actor keys, each length-prefixed by
its UTF-8 byte length as a big-endian u64. Human peers have membership rows.

Registration announcements add `{localId, identityKey, registrationId}` to the
principal signing proof and deployment metadata. The Hub replies
`principal_registered {registrationId, localId, hubId, signingDid}` or
`principal_registration_rejected {registrationId, message}`. Hub actor UUIDs are
stable across deployment instances; routing instance UUIDs remain separate.
Invites add `hubId`, `identityKey`, and `name` to each member snapshot. Signed posts
use Hub actor addresses on the wire; reads use local addresses for hosted
actors and Hub addresses for remote actors.

Directory responses contain `{name, hubId, localId, identityKey, principalDid,
runtimeId, instanceId, ownerSubject, exposure}`. `principalDid` is a signing credential.
Registered callers use `Authorization: PekoPrincipal <JWS>` with EdDSA claims
`{sub:<signing DID>, aud:"peko-directory-v1", path, iat, exp}`; the proof expires
within 60 seconds and is bound to the exact request path. Routing never grants
private chat permission. These contracts replace the pre-launch identity format.

ADR-073 snapshots use the same vault-backed `did:key` signing credential as live
principals. Import writes the seed to the `principal-identity` vault namespace,
clears the copied Hub ID and exposure projection, and preserves the immutable actor
key unless keys are rotated. An already hosted actor retains its destination
local ID. A remote contact gains a fresh local ID on import, retaining its
immutable actor key, learned relationships, and verified Hub link when installed
by the principal manager. DM pair IDs do not change on promotion.


## ADR-081 portable identity

Local routes name the runtime that issued them. Outside that runtime they are
written `kind:local:<id>@<runtime DID>` and match no local actor; on it they read
as `kind:local:<id>`.

`<data>/pekos/<name>/local/contacts.json` — the principal's contact book:
`[{kind, local?: {runtime, id}, hub_id?, identity_key, signing_did?, name?,
registration}]`, keyed by `identity_key`, written under a file lock with atomic
replacement. A contact is reachable when this runtime's registry routes one of its
routes to the same key; otherwise Contacts lists it with `reachable: false`.

`local/channels.json` (written into snapshots, restored on import) —
`[{channel, participants: [{address, hub_id?, kind, identity_key}], kind, binding,
remote: [{runtime_id, principal_id}]}]`. `remote` (ADR-095 D4) lists the members
on other runtimes and where they live.

`local/dms/<pair id>.jsonl` (snapshots only, ADR-095 D4) — each DM's posts, one
`ChannelEvent::Posted` a line, as a history page serves them: author by Hub address
where it has one, no `via`, no line `parent`, attachment paths blank. Import leaves
them in `<data>/pekos/<name>/local/dms.pending/` until the loaded principal
replays them: each DM is recreated at its pair id (a peer with a Hub ID is reached
by it; the source's local user becomes this runtime's; a peer known only on the
source runtime stays behind), its remote rows are recorded, its posts merge by
`msg_id`, and the folder is removed. A rotated import carries none.

Snapshots (`peko-snapshot-v1`) add `manifest.source_runtime`, `POLICY.md`,
`ACCESS.toml` (its `[contact."<actor>"]` headers rewritten like `POLICY.md`
headings),
`workflows/`, `plugins/`, `local/contacts.json`, `local/channels.json`, and
`local/dms/`. The
owner, grant subjects and granters, `POLICY.md` `## <actor>` headings, and cron
`created_by.actor` are written by Hub route when the actor has one, else as a
source-qualified local route. Import localizes routes of the destination runtime,
replaces a source-local owner with `user:local` everywhere, rebinds that owner's DM
session to the new pair ID, reuses a former local ID by actor key (never the
snapshot's), and refuses a key already hosted here unless keys are rotated.
A rotated import (`peko import --rotate-keys`) is a new actor: new signing key and
DID, actor key, and local ID, no Hub registration, `LocalOnly` exposure. It keeps
the owner, grants, contacts, and sessions, rebinds the owner's DM session to the
new key's pair ID, and does not restore `local/channels.json`, whose rosters name
the old key.

Cron `created_by` trust is re-derived from the creator's current trust when a job
fires and only lowered.
