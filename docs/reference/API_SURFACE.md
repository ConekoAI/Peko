# Public API surface

What the other parts of Peko and its clients call: the public Rust items of
the crates, and the IPC requests and tunnel frames that go with them. The
fields on disk and on the wire are in [Data model](DATA_MODEL.md), the
parameters of the built-in tools in [Built-in tools](BUILTIN_TOOLS.md), and
the IPC schema in [ipc-schema.json](ipc-schema.json). The ADRs are in the
private `pekohub` repository.

## Contents

- [Public static pages (ADR-162)](#public-static-pages-adr-162)
- [Hosted community sessions (ADR-159)](#hosted-community-sessions-adr-159)
- [The HTTP door (ADR-121)](#the-http-door-adr-121)
- [Turn changes and undo (ADR-117)](#turn-changes-and-undo-adr-117)
- [The shared browser (ADR-119, ADR-163)](#the-shared-browser-adr-119-adr-163)
- [Secret requests (ADR-116)](#secret-requests-adr-116)
- [Renewing credentials and ChatGPT plans (ADR-115)](#renewing-credentials-and-chatgpt-plans-adr-115)
- [Direct links (ADR-125)](#direct-links-adr-125)
- [Sealed envelopes (ADR-110)](#sealed-envelopes-adr-110)
- [The account's devices (ADR-111)](#the-accounts-devices-adr-111)
- [Identity codes (ADR-112)](#identity-codes-adr-112)
- [The local user's DM with a peko on another runtime (ADR-090)](#the-local-users-dm-with-a-peko-on-another-runtime-adr-090)
- [A group a person owns (ADR-150 D1)](#a-group-a-person-owns-adr-150-d1)
- [Channel kind, bindings, and group management (ADR-082)](#channel-kind-bindings-and-group-management-adr-082)
- [Channel waiting lists (ADR-072 D4a)](#channel-waiting-lists-adr-072-d4a)
- [Hot kb budget (ADR-055 rev 3)](#hot-kb-budget-adr-055-rev-3)
- [Open plans section](#open-plans-section)
- [Idle schedules](#idle-schedules)
- [Tool ledger (ADR-079)](#tool-ledger-adr-079)
- [Acting-for stamps and the trust floor (ADR-078)](#acting-for-stamps-and-the-trust-floor-adr-078)
- [Built-in tool wire contracts](#built-in-tool-wire-contracts)
- [Cron interval completion policy](#cron-interval-completion-policy)
- [Cron scheduler restart recovery](#cron-scheduler-restart-recovery)
- [Provider stream parser lifetimes](#provider-stream-parser-lifetimes)
- [Quota accounting](#quota-accounting)
- [Module: `registry::packaging` — ADR-066 P5](#module-registrypackaging--adr-066-p5)
- [Module: `tools` — ADR-066 P3–P6](#module-tools--adr-066-p3p6)
- [Compaction application result](#compaction-application-result)
- [Module: `extensions`](#module-extensions)
- [Hooks (ADR-143)](#hooks-adr-143)
- [Contract ownership](#contract-ownership)
- [Module: `principal` / `subject`](#module-principal--subject)
- [Conversation log over IPC](#conversation-log-over-ipc)
- [Module: `agents`](#module-agents)
- [Module: `providers`](#module-providers)
- [Module: `tools::installation`](#module-toolsinstallation)
- [Compaction pages as an archive (ADR-051)](#compaction-pages-as-an-archive-adr-051)
- [The tiered system prompt (ADR-052)](#the-tiered-system-prompt-adr-052)
- [A channel wake while a run is active](#a-channel-wake-while-a-run-is-active)
- [`via` on posts](#via-on-posts)
- [The channel-activity digest](#the-channel-activity-digest)
- [Origin-signed channel messages (ADR-058)](#origin-signed-channel-messages-adr-058)
- [`ExecuteTool` over IPC (ADR-061 phase 1)](#executetool-over-ipc-adr-061-phase-1)
- [`ModelCall` and `ModelSpec.decisions` (ADR-061 phase 2a)](#modelcall-and-modelspecdecisions-adr-061-phase-2a)
- [`Workflow` and run tokens (ADR-061 phase 2b)](#workflow-and-run-tokens-adr-061-phase-2b)
- [Async task delivery (ADR-063)](#async-task-delivery-adr-063)
- [Scheduled messages](#scheduled-messages)
- [Actor identity (ADR-073, ADR-081)](#actor-identity-adr-073-adr-081)

## Public static pages (ADR-162)

The local CLI and Peko Chat use the stable `PageList`, `PagePreview`,
`PagePublish`, `PageHistory`, `PageRestore` and
`PageRemove` IPC variants. A successful call returns `PageResult`.
[Wire fields and review](DATA_MODEL.md#static-page-releases-adr-162).
An HTTP key cannot use these terminal requests.

```sh
peko page list
peko page preview ./game.zip --spa
peko page publish ./demo.html --slug cover-lab
peko page publish ./dist --replace https://cover-lab-k7m4p2x9.peko.page/
peko page history https://cover-lab-k7m4p2x9.peko.page/
peko page restore https://cover-lab-k7m4p2x9.peko.page/ "$VERSION"
peko page remove https://cover-lab-k7m4p2x9.peko.page/
```

Use the actual URL and a version ID from history. Pass `--spa` to preview or
publish to open index.html for unmatched extensionless navigations. Changes require
an interactive terminal. In Peko Chat, **Put online** beside an HTML or
ZIP attachment selects just that project. **Hub → My pages** lists addresses and
supports copying, history, restore and withdrawal. A public link is separate from a Hub
post or a Chat message.

## Hosted community sessions (ADR-159)

`peko_session::manager::CommunityBinding` identifies a hosted peko in a
community and optionally a channel. Hold the principal’s session manager
write lock when calling `SessionManager::ensure_community_session`. Call it first
with no channel to get the maintenance parent, then with the channel ID
when delivering the first addressed post. Both calls return a stable
`SessionId`. `CommunityBinding::compartment()` gives the parent internal
standing and scopes each child to its Hub, peko, community and channel.

The daemon polls the registered Hub with a signed runtime proof for each
[local opt-in](DATA_MODEL.md#community-participation-adr-159). Under
`/v1/communities/{communityId}/pekos/{pekoId}`, POST `next` accepts an
invitation or claims one message. POST `{messageId}/check` verifies that
claim. POST `{messageId}/reply` supplies only `text`. The Hub chooses the
channel from the claim.

Peko Chat sends internal IPC `community_hosting` with the configured Hub
API origin in `hub` and a `community_id`. Omit `change` to read invitations.
Supply `change` with a `peko_id` and boolean `enabled` to edit one permission.
Only terminal callers can do either. The daemon signs a GET to
`/v1/communities/{communityId}/hosting` on the registered origin for reads
and enables. A disable uses local data alone.

The `community_hosting_result` includes `reachable` and `pekos`. Each row
has `name`, `peko_id`, `invited` and `enabled`. Only treat `invited` as
current when `reachable` is true. After a disable, refresh to rediscover
the outstanding invitations. The model has no enrollment tool.

## The HTTP door (ADR-121)

- `peko_core::ipc::http`: `DoorConfig::from_config` (the startup
  refusals of D4) and the listener behind `[network] http`; `HttpSink`, a
  `ResponseSink` that writes to the HTTP answer. Routes and wire shapes:
  [Data model](DATA_MODEL.md#13-the-http-door-adr-121) §13⅞.
- `peko_core::ipc::uploads`: `Uploads` (`accept`, `sweep`), `resolve`,
  `remove`, `clear`, `in_attachments`; `upload:<id>` in
  `RequestPacket::{PrincipalSend, PrincipalSendStream}::attachments`.
- `peko_core::ipc::stability`: `Stability`, `REQUESTS`, `RESPONSES`,
  `of_request`, `of_response`.
- `peko_core::ipc::schema`: `SCHEMA_JSON` (the checked-in
  `docs/reference/ipc-schema.json`, built in; served at `GET /v1/schema`);
  with `--features schema`, `generate` / `generate_text`. The `schema`
  feature of `peko` (and of `peko-auth`, `peko-channel`,
  `peko-observability`, `peko-protocol`, `peko-provider-api`, `peko-quota`,
  `peko-subject`) derives `schemars::JsonSchema` for the wire types; off by
  default. `peko_subject::Route`'s schema is hand-written (a string).
  Regenerate with `PEKO_WRITE_IPC_SCHEMA=1 cargo test -p peko --lib
  --features schema ipc::schema`; without the variable that test fails on a
  stale file (CI runs it in `unit-linux`).
- `peko_core::common::types::config::NetworkConfig`: `http` and `http_hosts`;
  `visitors`, `visitor_hosts`, `visitor_proxies`, `visitor_new_per_hour` and
  `visitor_messages_per_minute` (ADR-146); `connection`, `direct_with`,
  `direct_listen`, `direct_addresses` and `direct_peers` (ADR-125).
- The visitor door (ADR-146): `security::matrix::Column` has `origins`, `greeting`, `budget_all`,
  `new_visitors` (with `check_origin`, `WEB_SETTINGS`, `DEFAULT_BUDGET_ALL`,
  `DEFAULT_WEB_VISITOR_BUDGET`, `DEFAULT_NEW_VISITORS`);
  `principal::web_visitors` (`Site`, `Limit`, `is_web_visitor`,
  `website_view`); `usage::budget::ALL_VISITORS`;
  `tunnel::client::DEGRADED_RETRY`.
- `peko_auth::types::ApiKeyScope::Owner`;
  `CallerContext::{is_terminal, is_owner_key, api_key_id}`.
  `CallerContext::is_local` is true for an `owner` key too; key
  management checks `is_terminal`. `AuthConfigFile` and
  `RateLimitConfigFile` fields default. `ApiKeyStore` re-reads
  `api_keys.toml` when it changes.

## Turn changes and undo (ADR-117)

- `peko_tools_core::FileChangeSink` (`before`, `after`) and
  `ToolContext::{file_changes, file_before, file_after}`: `Write` and
  `Edit` name the file they write.
- `peko_core::tools::changes`: `ChangeLog` (`open`, `scan`, `record_scan`,
  `link`, `turn`, `turns`, `all_files`, `undo`, `prune`, `summary`,
  `shown_path`), `CallRecorder`, `Turn`, `TurnKey`, `FileState`,
  `FileChange`, `Undone`, `Skipped`, `TurnSummary`, `ChangedFile`,
  `dir_for_sessions`. `ToolDispatcher::{bind_changes, changes}`;
  `PrincipalBindings::workspace`.
- Built-in `Changes` (`tools::builtin::ChangesTool`), owner-only.
- IPC `RequestPacket::{TurnChanges, TurnUndo}` →
  `ResponsePacket::{TurnChanges, TurnUndone}` with `UndoSkipped`;
  `DaemonClient::{turn_changes, turn_undo}`. CLI `peko undo`.

## The shared browser (ADR-119, ADR-163)

- `peko_core::browser`: `BrowserDesk` (`found`, `start_install`,
  `install_state`, `peko`, `work`, `start`, `stop`, `share`, `keep_site`,
  `ask_owner`, `view`, `overview`, `show_tab`, `control`, `frame`, `input`,
  `navigate`, `tidy`), `PekoBrowser` (`seat`, `tabs`, `remember_typed`,
  `scrub`, `handoff`, `controller`), `Handoff`, `ControlChange`,
  `InstallState`, `install_browser_desk`, `browser_desk`, `write_frame_file`;
  constants `BROWSER_TOOL_NAME`, `IDLE_STOP`, `VIEWER_GONE`,
  `HANDOFF_TTL_HOURS`.
- `browser::work::Work` (`BrowserDesk::work`): a peko's checked actions
  (`open`, `read`, `click`, `type_text`, `press`, `screenshot`, `tabs`,
  `close`). `browser::seat::Seat`: which browser a peko uses, `show`,
  `sign_in`, `sign_in_done`. `browser::settings::{Settings, Uses, site_of}`:
  the sites kept back, and who shares the browser. `browser::turns`: whose turn
  it is.
- `browser::engine`: `Browser` (`launch`, `tabs`, `open`, `read`, `click`,
  `type_text`, `press`, `screenshot`, `after`, `input`, `frame`,
  `end_watch`), `TabInfo`, `Snapshot`, `Frame`, `MAX_FRAME_BASE64`,
  `MAX_TABS`. `browser::launch`: `Launch`, `Transport` (`Pipe` / `Port`).
- `browser::cdp`: `Cdp` (`call`, `subscribe`), `over_pipe`,
  `over_websocket`. `browser::install`: `find`, `installed`, `downloaded`,
  `download`, `BROWSER_PATH_ENV`.
- `browser::verbs::handle(desk, principal, viewer, verb, args)`: the one
  table of what a viewer asks (`state`, `frame`, `control`, `input`,
  `open`, `stop`), behind IPC, device verbs and the tunnel; `show`,
  `sign_in`, `sign_in_done` and `share` only at this computer.
  `verbs::handle_shared` answers those without a peko, and `keep_site`.
- Built-in `Browser` (`tools::builtin::BrowserTool`), owner-only.
- IPC `RequestPacket::{Browser, ChannelPekoBrowser}` →
  `ResponsePacket::BrowserResult`; `DaemonClient::browser`. CLI `peko browser
  status|install|stop|show|sign-in|keep|allow|share`.
- Tunnel `TunnelMessage::{TunnelPekoBrowserRequest, TunnelPekoBrowser}`
  with `PekoBrowserRequestPayload` / `PekoBrowserPayload`
  (`browser_text_digest`, `verify_peko_browser_request`,
  `verify_peko_browser`); `TunnelChannelPort::peko_browser`;
  `TunnelHost::peko_browser_for_owner`.

## Secret requests (ADR-116)

- `peko_core::principal::secret_requests`: `Target` (`Peko {name}` /
  `Mcp {server, slot}`, `parse`, `label`), `SecretRequest`, `Status`,
  `request`, `waiting`, `provide`, `decline`, `redact`,
  `validate_env_name`, `peko_namespace`, `mcp_namespace`. `SecretDesk`
  (`new`, `principal`, `secret_names`, `peko_secret`, `delete`) holds the
  vault and inboxes; the daemon installs it with `install_secret_desk`,
  read with `secret_desk()`.
- Built-in `Secret` (`tools::builtin::SecretTool`), owner-only in
  `security::floor::OWNER_ONLY_TOOLS`. `BashArgs::secrets` and
  `BashTool::with_secret_desk`.
- IPC `RequestPacket::{SecretList, SecretProvide, SecretDecline,
  SecretDelete}` → `ResponsePacket::{SecretList, SecretDone}` with
  `SecretRequestInfo`; `SecretText` carries the value and never shows it in
  `Debug`. `DaemonClient::{secret_list, secret_provide, secret_decline,
  secret_delete}`.
- CLI `peko secret list|set|decline|delete`.

## Renewing credentials and ChatGPT plans (ADR-115)

- `peko_provider_api::TokenSource` (`fn token(&self) -> TokenFuture<'_>`)
  hands out a bearer token valid for at least a minute.
  `CredentialProvider::token_source(id)` (default `None`) returns one for a
  credential that renews itself.
- `peko_providers::transport::AuthConfig::Source(Arc<dyn TokenSource>)`:
  the transport asks it before every attempt, retries included.
  `HttpClient::with_auth`, `Provider::with_token_source`,
  `factory::create_provider_with_token_source`, and
  `LlmResolver::token_source(&ModelConfig)`; `LlmResolver::build_provider`
  uses the token source whenever the model's credential has one.
- `peko_providers::chatgpt`: the plan-sharing OAuth protocol —
  `discover`, `SignIn` (`new`, `state`, `callback`), `exchange`, `renewal`
  / `Renewal`, `renew` / `RenewError`, `revoke`, `list_models`,
  `PlanSession`, `PlanTokens`.
- `peko_core::common::chatgpt_plan`: `PlanTokenSource` (vault-backed,
  renewals serialized per credential in-process, vault re-read before
  renewing), `PendingSignIn` (`start`, `url`, `finish`), `store_plan`,
  `find_plan_credential`, `previous_sign_in`, `plan_session`,
  `is_plan_credential`, `shown_metadata`, `revoke`.
  `VaultCredentialProvider::token_source` returns a `PlanTokenSource` for
  plan credentials. `SignInFlows` (`sign_in_flows()`: `start`, `status`,
  `cancel`; `FlowState`, `SignedIn`) runs sign-ins for IPC clients, one
  waiting at a time, results kept 40 minutes.
- IPC (`ipc::handlers::plan_sign_in`, port `PlanSignInHost`):
  `RequestPacket::{ChatgptSignInStart, ChatgptSignInStatus,
  ChatgptSignInCancel}` → `ResponsePacket::{ChatgptSignInStarted,
  ChatgptSignInState}` with `PlanSignInState` / `PlanModelWire`. The engine
  listens on its own loopback port, so the browser must run on the engine's
  computer or the client hands over `pasted_url`.

## Direct links (ADR-125)

`tunnel::link`: `Router` (`Router::new(RouterConfig) -> (Router,
hub_rx)`, `handle`, `set_handler`, `start`, `stop`, `receive_from_hub`,
`hub_state`, `path_to`, `status`, `apply`, `retry`, `network_changed`,
`admitted`), which owns the queue every `TunnelHandle` sends into, seals
with the `Sealer` and sends each frame on a link or through PekoHub;
`TunnelClient::with_router(router, hub_rx, sealer)` gives the PekoHub
connection's write loop the router's PekoHub queue. `Path`,
`NetworkStatus`, `NetworkPeer`, `NetworkListening` (wire types of
`network_status_result`). `link::hello` (`sign_hello`, `verify_hello` →
`HelloRefusal`), `link::addresses` (`sign_addresses`, `verify_addresses`,
`is_private`, `own_addresses`, `dialable`, `MAX_TOLD`), `link::order`
(`Seq`, `Sequencer`, `Reorder`, `HOLD_FOR`), `link::tls` (`LinkIdentity`,
`client_config`, `export_binding`), `link::audit` (`link.up` /
`link.down` / `link.refused`, `tunnel_channel.routed`, the path a frame
was received by). `Sealer::outbound_routed` → `Outgoing { bytes, ty, to,
sealed }`, `Sealer::inbound_meta` → `(Inbound, InboundMeta { ty, source,
seq })`, `Sealer::known_runtimes`. `common::types::config::{Connection,
DirectWith, DEFAULT_DIRECT_LISTEN}`;
`DeviceLists::find_computer`; `TunnelChannelPort::peko_hosted_elsewhere`;
`AppState::{link_router, current_network_config, runtime_config_file}`.

## Sealed envelopes (ADR-110)

`tunnel::seal` holds the sealing: `AgreementKey::derive(&SigningKey)`,
`seal_to` / `AgreementKey::open` (HPKE), `seal_frame` / `open_frame`,
`header_aad`, `SEALED_TYPES` / `HEADER_FIELDS`, key statements
(`sign_key_statement`, `verify_key_statement`). `Sealer::new(runtime_id,
signing, policy, device_lists, path)` (`outbound`, `inbound` → `Inbound`,
with `Inbound::MessageAnd` when a sender's device-list head is ahead of the
one held) sits in `TunnelClient`'s write and read loops
(`TunnelClient::with_router`); a `SealPolicy` tells it the local account
and phones' keys (`daemon::state::DaemonSealPolicy`), and copies to an
account go to that account's listed computers (ADR-111 D5).

`security::peko_keys::PekoKeys` (one per `PrincipalManager`,
`peko_keys()`) pins each peko's signing key and holds key changes;
`HubAgentDirectoryClient::with_peko_keys` checks every directory answer
(`AgentResolution::host_statement`), refusing with
`DirectoryError::Untrusted`. Key changes are account security requests of
kind `key_change` beside `owner_change` and `devices_reset`.

## The account's devices (ADR-111)

`security::device_list`: `DeviceList` (`verify`, `extended`, `head`,
`device_of`, `members`, `computers`, `phone`, `next_payload`), `Link`,
`LinkPayload`, `Change`, `Device`, `DeviceKind`, `sign_payload`, and
`DeviceLists` (one per `PrincipalManager`, `device_lists()`, at
`runtime/device_lists.json`): `accept` (a contact's list, pinned by its
genesis), `accept_own` (pinned only when this computer is on it and the
owner's decision shows), `device_of`, `pending_resets`, `decide_reset`.
`security::join`: `JoinCode` (`generate`, `parse`, `display`, `qr_text`),
`Cpace` (`start`, `finish` → `JoinKey`), `JoinStep`.
`tunnel::device_sync::DeviceSync` (`AppState::device_sync()`,
`TunnelHost::device_sync`) keeps the own list with PekoHub and runs joins:
`on_ready`, `admits` (whether a computer may speak as this account),
`on_list`, `on_appended`, `show_code`, `join`, `remove`, `on_join`,
`status`. `TunnelChannelPort::{routes_allowed, person_route_allowed}` gate
a person's routes on their list.

Tunnel: `device_list_request { requestId?, account, from? }` →
`device_list { requestId?, account, from, links }`; `device_list_append
{ requestId, account, link }` → `device_list_appended { requestId, ok,
seq?, error? }`; `device_join { account, nameplate, from?, to?, body }`
(`body` a `JoinStep`: `hello`, `device`, `payload`, `signed`, `done`,
`failed`; ADR-153 `ask { share, name, kind }` and `closed`, sent to the
whole account under a four-character nameplate, which PekoHub keeps ten
minutes for devices that connect later).

IPC, local callers only: `device_add` → `device_code_shown { code, qr,
expires_at }`; `device_join { code }` → `done` (once this computer is on the list);
ADR-153: `device_join_requests` → `device_join_requests_result { requests:
[{ request, name, kind, asked_at }], paused_secs? }`; `device_join_answer
{ request, number? }` → `device_join_answered { joined? }` (no number: *Not
me*; a number that doesn't match is an `error` starting `[mismatch]`);
`account_sign_in` may answer `needs_approval { number, devices }`, and
`account_sign_in_wait { again? }` answers within about twenty seconds with
`signed_in`, or `needs_approval` again (with `ended` once the ask is over);
`device_list` → `device_list_result { account?, runtime, on_list,
devices: [{ id, kind, name, hub_device_id?, added_at, added_by, this,
last_seen? }], security: [{ id, kind, summary, reason, created_at }] }`;
`device_remove { device_id }` → `done`; `security_decide
{ id, approve }` → `approval_decided` (owner changes, key changes, device
resets; `principal::policy_gate::decide_account_claim`). `channel_mark_read { channel, msg_id |
at }` → `channel_read_marked { channel, moved }`; `channel_read_state` →
`channel_read_state_result { channels: [{ channel, kind, peer?, unread,
read? }] }`.

**Who is answering (ADR-140).** `channel_activity` →
`channel_activity_result { channels: [{ channel, actor, phase, since }] }`:
each peko answering in a conversation the person is in, on this computer
or heard from the computer that hosts it; `phase` is `thinking`,
`working` or `writing`. Local callers only; answered from memory.
`peko_channel::{Answering, AnsweringTurn, AnsweringEntry, AnsweringPhase}`
hold the entries (`ChannelPort::answering`); `PeerChildTurns::drive_turn`
makes one per conversation turn; `tunnel::tunnel_channel_port::activity`
signs, sends and checks the `tunnel_channel_activity` frame.

**Annotations, a message pointed at, and sitting in (ADR-155).**
`peko_channel::{Annotation, AnnotationWrite, AnnotationRef, ChannelAnnotations}`
(`annotations.json` beside a channel's log) and `peko_channel::{SitIn, SitInOn}`
(`sit_in.json`), with `ChannelPort::{annotations, annotate, remove_annotation,
sit_in, set_sit_in, advance_sit_in, sit_ins, person_channels, log_len}`
(defaults keep nothing; `ChannelStore` implements them; `TunnelChannelPort`
passes them to the local store with no fan-out). Built-in `Annotate`
(`tools::builtin::AnnotateTool`); `ChannelRead` gives owner runs and sit-in
turns each post's `annotations`; `Channel` has `sit` and `conversations`.
IPC, local callers only and only for a conversation the person is a member
of: `channel_annotations { channel_id }` →
`channel_annotations_result { channel, rev, annotations }`;
`channel_annotate { channel_id, on?, label?, text?, remove?, id? }` →
`channel_annotated { channel, rev, annotation?, removed? }`;
`channel_sit_in { channel_id }` and
`channel_sit_in_set { channel_id, principal?, on, brief? }` →
`channel_sit_in_result { channel, peko?: { local_id, name }, on, brief }`.
`channel_read_state_result` rows have `annotations_rev` (omitted at 0) and
`sit_in: { peko: { local_id, name }, on }` (omitted when none), which is how
a client that already polls read state learns either changed.
`principal_send` and `principal_send_stream` have
`about: { channel_id, msg_id? }` (`peko_protocol::channel::About`,
re-exported as `ipc::packet::About`): only the owner's own message, a
conversation the owner is in and, with `msg_id`, a message this computer
holds; without `msg_id` it is about the conversation as a whole (§2b). The
turn reads it as an `<about>` block
(`principal::owner_conversations::about_note`). The post records it:
`ChannelEvent::Posted` has optional `about` (`PostMsg::with_about`,
`ChannelEvent::about`), carried by `portable_post` and signed by a group
post's proof only when present; `PrincipalLogMessage` has `about`. The
peko's reply to such a message, and what it posts in that direct message
while it answers, carry the same `about`
(`principal::peer_dm::reply_about`).
`principal::sit_in` holds who may set sitting in, the stamp and the three
things a sit-in turn gets; `daemon::sit_in::SitInSupervisor` runs one
watcher per conversation, started through
`PrincipalManager::{set_sit_in_hook, sit_in_changed}`.

**A call to PekoHub as the owner (ADR-156).** Built-in `Hub`
(`tools::builtin::HubTool`, owner runs only) over
`tunnel::hub_call::{HubCaller, Method, HubAnswer, install, caller}`: one
request to the PekoHub this computer is signed in to, with a `PekoRuntime`
proof for the path as sent. The daemon installs the caller at start. Under
`/v1/seeds` the one write it reaches is `POST /v1/seeds/<owner>/<name>/deals`
(Hub ADR-016 D5).

**Group posts that prove their author (ADR-150 D3–D5).**
`peko_protocol::channel::{PostFrom, canonical_post_bytes, post_body_bytes,
GROUP_POST_DOMAIN}`: a post's `from { device, n }`, and the bytes its
`proof` signs. `peko_channel::PostProver` (the store calls it for each new
group post; `ChannelStore::set_post_prover`), `ChannelStore::{group_heads,
proven_counts, proven_posts_beyond, post_from_device, groups,
signing_did_of}`, `peko_channel::{DeviceHead, post_order,
portable_proven_post}`. `tunnel::tunnel_channel_port::group_sync`:
`sign_post_proof` / `verify_post_proof`, `RuntimePostProver`,
`GroupHeadsStatement` / `GroupPostsStatement`, and on `TunnelChannelPort`
`accept_forwarded_post` (the one function that admits a post from a
computer that did not write it), `group_catch_up`, `on_group_heads`,
`on_group_posts`, `is_member_computer`, `person_device_strict`,
`set_observability`. Tunnel frames `tunnel_group_heads` and
`tunnel_group_posts` (sealed; `docs/reference/DATA_MODEL.md`). No IPC
request is added: `channel_peek` and `channel_events_watch` carry the two
new fields on `posted` events (`docs/reference/ipc-schema.json`).
**A group's roster chain (ADR-150 D2, D6, D10).**
`peko_protocol::channel::{RosterLink, RosterHead}`. `tunnel::roster_chain`
(pure): `Roster` (a verified chain and its fold: `owner`,
`members`, `rank`, `may`, `successor`, `head`, `next_payload`, `replay`),
`RosterOp`, `RosterPayload`, `RosterMember`, `Rank`, `SignerDevice`,
`Held`, `ChainVerdict`, `create_payload`, `sign_link`, `link_hash`, and
`accept_roster_links` (the one function that takes a chain).
`tunnel::tunnel_channel_port::group_roster`: `GroupRosterStatement`, and
on `TunnelChannelPort` `roster`, `take_roster`, `roster_append`,
`push_roster`, `on_group_roster`, `mint_rosters`, `signer_device`.
`peko_channel`: `ChannelStore::{roster_links, write_roster_links,
apply_group_roster}`, `GroupRosterView`, `GroupInvitation.roster`,
`ChannelPort::transfer_group`.
`security::device_list::{ComputerStanding, DeviceList::computer_standing}`.
`GroupHeadsStatement.roster`. Tunnel frame `tunnel_group_roster` (sealed)
and `roster` on `tunnel_group_invitation`. IPC `channel_transfer { channel, to }`
(`stable`, answered with `Done`). CLI `peko channel transfer <channel> <who>`.

**A registered group has no home (ADR-150 D6, D7, D9).**
`tunnel::roster_chain`: `InviteLinkToken`, `INVITE_LINK_VERSION`,
`sign_invite_link`, `peek_invite_link`, `link_admits`, `join_admission`
(the admission check), `Roster::used_links`.
`tunnel::tunnel_channel_port::group_chain_hub`: `PEKOHUB`, and on
`TunnelChannelPort` `publish_chain`, `publish_chains`, `take_hub_chain`
(the one way a link PekoHub serves is taken), `on_chain_head`,
`join_from_hub_chain`, `ask_group_join`, `on_group_join_ask`,
`admit_by_chain`, `invite_link_by_chain`, `revoke_links_by_chain`,
`managed_here`, `note_hub_group`.
`tunnel::{GroupJoinAskPayload, verify_group_join_ask,
GROUP_JOIN_ASK_VERSION, GROUP_JOIN_ASK_SECS}`. Tunnel messages to and from
PekoHub, unsealed: `group_chain_publish`, `group_chain_published`,
`group_chain_rejected`, `group_chain_request`, `group_chain`,
`group_chain_head`, `group_join_ask`, `group_join_asked`; `AccountGroup`
has `chain` and `page_url`. `peko_channel::ChannelPort::rename_group`. IPC
`channel_rename { channel, name }` (`stable`, answered with `Done`);
`ChannelGroupSummary.home_here` is, for a group with a chain, whether its
owner is on this computer. The optional `signed` flag indicates a roster
chain. Only the owner can rename, transfer or issue invitation links.
`channel_group_register` supports invite-only groups. CLI
`peko channel rename <channel> <name>`. `PekoJoinRequest` carries `link_by`
and `link_nonce`; `ChannelStore::take_peko_join_request` takes a predicate
(the runtime's is `TunnelChannelPort::chain_answers_join_request`), and
`peko_join_requests_for` lists a channel's.

**Every shared group on its chain (ADR-150 §4.4).**
`tunnel::roster_chain`: `Held::Unchained { owner, owner_key }` and
`upgrade_chain_allowed` (rule 3 of `accept_roster_links`, the upgrade
rule).
`tunnel::tunnel_channel_port::group_roster`: `GroupChainCopy`,
`RosterArrival`, `NOT_SHAREABLE`, and on `TunnelChannelPort`
`share_chain`, `mint_chain`, `queue_peko_copies`, `decline_from_chain`,
`roster_envelope`; `on_group_roster` takes the frame's `request_id` and
returns what came of it; `chain_answers_join_request(roster, request,
peko)` is an associated function on the chain itself.
`TunnelHost::group_copy_from_chain` (a peko's copy of a group, made from
its chain). Outbox kind `roster` (`OutboxItem::Roster { channel }`).
`peko_channel`: `ChannelStore::{legacy_group_home, set_group_owner}`,
`MetaJson.owner` (`legacy_home` keeps an older `home` as read);
`person_groups` returns `(channel, name)`. In IPC,
`PersonGroup.home` and `ChannelMemberLeft.asked_home` are never set,
`ChannelGroupSummary.home_here` is, for a group without a chain, whether
its owner is on this computer.
CLI: `peko device add | join <code> | list | requests | allow [<request>]
[--number N] | decline [<request>] | stop-reset | remove <id> | approve <id> |
deny <id>`.

ADR-151 §8, starting over: IPC `account_sign_in_start_over` → `account_sign_in_state`
`starting_over { due_at }`; `device_reset_stop` → `done`; `device_list` carries
`reset { name?, requested_at, due_at, mine }`. Tunnel: `device_list_reset_request
{ requestId, account, link }` (link 0 of a new list adding the sender),
`device_list_reset_stop { requestId }`, `device_list_reset_answer { requestId, ok,
error?, dueAt? }`, `device_list_reset { account, reset? { requestedBy, name?,
requestedAt, dueAt } }` (told as it changes, on connect, and before the own
account's list). PekoHub replaces the list after the wait (a week), archiving the
old links. A sign-in that finds its own reset waiting answers `starting_over` too;
`device_reset_stop` then asks the devices again, and `account_sign_in_cancel` ends
it signed out, the folder still the account's. `peko signin --start-over`.

ADR-151 §9: a signed-in engine that hears its own account's list without this
computer on it (`AppState::sign_out_if_off_list`, on the device pump's tick), or
that PekoHub refuses as unknown, signs out and writes `runtime/removed.json`
(`how`: `not_on_list`, `forgotten`, `off_list`); Peko Chat's `setup_status`
carries it as `because` for the sign-in screen.

## Identity codes (ADR-112)

`security::identity_code::{code_of, Identity}`: an identity's 30-digit
code (`Identity::Person(genesis hash)`, `Identity::Peko(signing did)`).
`principal::policy_gate::identity_code(manager, of)` resolves `account`,
`user:hub:<id>`, `peko:hub:<id>` or one of the pekos by name or id;
`PekoKeys::pinned(hub_id)` reads a met peko's key. `SecurityRequest`
has `code` / `pinned_code`, `DevicesStatus` has `code`.
IPC, local callers only: `identity_code { of }` → `identity_code_result
{ of, name?, code? }`; `device_list_result` has `code`, its `security`
items `code` and `pinned_code`. CLI: `peko code [<who>]`.

A phone's own requests never use IPC. They arrive as `tunnel_device_request`
and are carried out by the verb table in `daemon/state/devices.rs`:
`conversations`, `read`, `post`, `mark_read`, `approvals`,
`approval_decide`, `secrets`, `secret_provide`, `secret_decline`, `access`,
`access_set`, `access_undo` (ADR-134 D11), `stop`, `board`, `watch`, `unwatch`, `unpair`,
and for chats with people (ADR-108 D14, ADR-095 D6) `requests` →
`{ requests: [{ channel, from, account, name, received_at }] }`,
`request_answer { channel, answer: accept | decline | block }` →
`{ answer, channel?, peer? }` (`channel` and `peer` on accept), and
`open_dm { account, name? }` → `{ channel, peer, created }`. Each is carried
out as `channel_dm_requests`, `channel_dm_request_answer` and
`channel_open_person_dm` from the local user. `group_create { name }` →
`{ channel, name }` (ADR-150 D8, ADR-108 D15) creates a group the person
owns, with no peko in it, as `channel_create` without a creator does; the
computer holds it and signs its roster, the phone holds no copy.
For a group's controls and profile cards (ADR-108 D16):
`group_info { channel }` → `{ channel, name, created_at?, members:
[{ address, kind, name?, display_name?, handle?, you, role: owner
| member }], can: { rename, transfer } }`. The computer verifies each change
even when the phone shows the corresponding control.
`group_transfer { channel, to }` → `{ channel, owner }` and
`group_rename { channel, name }` → `{ channel, name }`, carried out as
`channel_transfer` and `channel_rename` from the local
user, only in a conversation the person is in, each audited as
`group.roster_change` with `via_device`; and `profile { actor }` →
`{ address, kind, name?, you, handle?, bio?, display_name?, description?,
owner?, owner_name?, here?, mine?, code? }`: what this computer holds
about a person or a peko (`principal_get` for a peko hosted here,
`identity_code` for the code), with nothing asked of PekoHub. A `conversations` row for a
chat with a person carries `waiting` (as `channel_person_dms` does). A
message request that arrives or is answered sends a watching phone
`{ kind: "requests" }`; a new one is notified under the collapse key
`request:<channel>` with the asker's name and no channel, and cleared when
it is answered.
`tunnel::devices::DeviceGate` decides whether a device message is believed;
`TunnelHost::device_message` is the dispatcher's way in.
`peko_channel::ChannelStore` has `mark_person_read`, `person_read`,
`person_has_read`, `person_channels`, `newest_post` and `subscribe_all`
(`StoreSignal`).

## The local user's DM with a peko on another runtime (ADR-090)

| Component | Module | Purpose |
|-----------|--------|---------|
| `TunnelChannelPort::open_hub_dm(hub_id, bearer) -> HubDm { channel, peer, created }` | `core::tunnel::tunnel_channel_port` | Resolve a remote peko by Hub ID (with the user's token for a private one), find-or-create the DM, and queue the user's invite; offline, returns a DM opened before |
| `human_dm_channel_id(principal_key, "user:hub:<account>")` | `core::tunnel` | The pair id both runtimes derive from the wire |
| `AgentDirectory::resolve_by_hub_id_for_user(hub_id, bearer)` | `core::tunnel::hub_directory` | Lookup as the local user: `Bearer` token for this request only; the default (and without a token) is the anonymous lookup (defaulted) |
| `ChannelStore::{ensure_human_dm, channel_name}` | `peko_channel::store` | The user's side of the DM (both members, no binding); a channel's display name |
| `TunnelHost::human_dm_post`, `AppState::human_dm_recipients` | `core::tunnel::host`, `daemon::state` | After a person's root post over the tunnel is applied, start the turn of each peko bound to that DM |
| `PrincipalManager::receive_channel_dm_post` | `principal::manager` | Ingress for a post already in the channel: drive the bound session's turn acting for the author (steering when a run is active, waits when parked), post the answer |
| `RequestPacket::ChannelOpenRemoteDm` / `ResponsePacket::ChannelRemoteDmOpened` | `ipc::packet` | `channel_open_remote_dm { hub_id, token? }` → `channel_remote_dm_opened { channel, peer, hub_id, name?, created }`; local callers only |
| `ChannelHost::tunnel_channel_port` | `ipc::handlers::channel` | The concrete port the open request needs; `None` refuses it (defaulted) |
| `ChannelStore::{remote_dm_account, remote_dms, append_synced_events, history_page, purge_remote_dms}`; `ensure_human_dm(…, account)` | `peko_channel::store` | A remote DM's account; merge the host's posts by `msg_id`; page by `msg_id` cursors; delete other accounts' remote DMs (ADR-091) |
| `TunnelChannelPort::{sync_history, history_older, belongs_to_another_account}`, `HistoryPage`, `HISTORY_PAGE_LIMIT` | `core::tunnel` | Catch up from the host (stored); scroll-back (not stored); the read guard (ADR-091) |
| `TunnelMessage::{TunnelChannelHistoryRequest, TunnelChannelHistory}`, `sign_history`, `verify_history_request`, `verify_history`, `ChannelHistoryRequestPayload`, `ChannelHistoryPayload` | `core::tunnel` | The runtime-signed history request and page (ADR-091) |
| `RequestPacket::ChannelHistoryOlder` / `ResponsePacket::ChannelHistoryPage`; `RuntimeUnregister.discard_unsent` | `ipc::packet` | Scroll-back for the desktop; unregistering past undelivered messages (ADR-091) |
| `registration::unregister_runtime(…, discard_unsent)` | `core::tunnel::registration` | Refuses while remote-DM posts are unsent; deletes the person's remote DMs (ADR-091) |
| `GroupInfo`, `ChannelStore::{may_manage_group, group_owner, creator_address}`, `ChannelPort::group_info` | `peko_channel` | The owner manages group membership (ADR-159 D1a) |
| `TunnelChannelPort::check_roster_change` | `core::tunnel` | Who may change a group's roster: by its chain, or (a group only on this computer) its owner (ADR-092 D1) |
| `TunnelMessage::{TunnelGroupInvitation, TunnelGroupJoin}`, `GroupInvitationPayload`, `GroupJoinPayload`, `verify_group_invitation`, `verify_group_join` | `core::tunnel` | A group's invitation to a person's account, and their answer (ADR-092 D2) |
| `TunnelChannelPort::{group_invitations, answer_group_invitation, person_groups}` | `core::tunnel` | The person's pending invitations, their answer, the groups they joined (ADR-092 D2) |
| `GroupInvitation`; `ChannelStore::{save_invitation, invitations, take_invitation, purge_invitations, join_remote_person, person_groups}` | `peko_channel` | Pending invitations; the local user's copy of a group on another runtime (ADR-092 D2) |
| `RequestPacket::{ChannelInvitations, ChannelInvitationAnswer, ChannelPersonGroups}` / `ResponsePacket::{ChannelInvitationsResult, ChannelPersonGroupsResult}`, `PersonGroup` | `ipc::packet` | List and answer invitations; list joined groups. Local callers only (ADR-092 D2) |
| `HubGroup`, `GroupVisibility`, `InviteLink`; `ChannelStore::{hub_group, update_hub_group}`; `ChannelPort::{register_group, group_invite_link, revoke_group_links}`; `GroupInfo::{hub_id, visibility}`; `GroupInvitation::requested` | `peko_channel` | A group's PekoHub registration and invite links (ADR-092 D5) |
| `PekoJoinRequest`; `ChannelStore::{save_peko_join_request, take_peko_join_request, shared_by}`; `ChannelPort::join_group_as`; `TunnelChannelPort::join_group_as`; `RequestPacket::ChannelGroupJoin::peko`; `AgentResolution::owner_handle` | `peko_channel`, `core::tunnel`, `ipc::packet` | A peko joins a group by link for itself; the conversations two actors share; a directory answer's owner handle (ADR-098) |
| `ChannelStore::{peko_dms, newest_msg_id, oldest_msg_id}`; `history_page` orders by `at`; `TunnelChannelPort::sync_history` serves peko-to-peko DMs | `peko_channel`, `core::tunnel` | A DM has no host: a peko's copy catches up forward from the other peko's; a person's copy also fills back to the first post (ADR-095 D1–D3) |
| `peko_channel::portable_post`; `ChannelPort::restore_dm_copy`; `PortableExport::dm_logs`; `registry::packaging::dm_restore::{restore_dms, DmRestore, DM_LOGS_DIR}` | `peko_channel`, `core::registry::packaging` | Snapshots carry DM posts; import recreates each DM at its pair id after the principal loads (ADR-095 D4) |
| `ActorInfo::dm_key`; `ChannelStore::{rekey_local_user_dms, forwarded}`; `ChannelPort::{rekey_local_user_dms, forwarded}`; `principal::dm_rekey::reconcile_local_user_dms` | `peko_channel`, `core::principal` | A registered runtime's person is keyed by their Hub account in DM pair ids; their DMs move on register and back on unregister, sessions following (ADR-095 D7) |
| `TunnelMessage::{TunnelAccountDmsRequest, TunnelAccountDms}`, `AccountDm`, `AccountPersonDm`, `AccountDmsRequestPayload`, `AccountDmsPayload`, `verify_account_dms_request`, `verify_account_dms`; `ChannelStore::local_user_dm_peers` | `core::tunnel`, `peko_channel` | A runtime learns its person's DMs from the account's other runtimes (ADR-095 D5) |
| `TunnelChannelPort::{open_person_dm, answer_dm_request}`, `PersonDm`, `DmRequestAnswer`, `person_dm_channel_id`; `TunnelMessage::{TunnelPersonDmInvite, TunnelDmRoute}`, `DmRoute`, `PersonDmInvitePayload`, `DmRoutePayload`, `verify_person_dm_invite`, `verify_dm_route`; `DmRequest`; `ChannelStore::{save_dm_request, dm_requests, take_dm_request, purge_dm_requests, blocked_people, block_decisions, merge_block_decisions, is_blocked, set_blocked, person_dms}`, `BlockDecision`; `DmBlock`; `security::floor::in_people_only` | `core::tunnel`, `peko_channel`, `core::security` | People DM people: message requests, route announcements, blocking; no run's file tools reach a DM between people (ADR-095 D6) |
| `RequestPacket::ChannelPekoDms` / `ResponsePacket::ChannelPekoDmsResult`, `PekoDmSummary`; `TunnelChannelPort::peko_dm_summaries`; `ChannelPeekResult.older_elsewhere`; `ChannelStore::{history_complete, mark_history_complete}` | `ipc::packet`, `peko_channel` | List your DMs with pekos on other runtimes, including ones that followed you from your other computers (local callers only); a person's DM copy says when it reaches the first post (ADR-095 D1/D5) |
| `RequestPacket::{ChannelOpenPersonDm, ChannelPersonDms, ChannelDmRequests, ChannelDmRequestAnswer, ChannelBlockPerson, ChannelBlocked}` / `ResponsePacket::{ChannelPersonDmOpened, ChannelPersonDmsResult, ChannelDmRequestsResult, ChannelBlockedPeople}`, `PersonDmSummary`; `TunnelChannelPort::person_dm_summaries` | `ipc::packet` | Open a DM with a person, list your DMs with people (and which still wait to be accepted), list and answer requests, block and unblock (local callers only) (ADR-095 D6) |
| `TunnelMessage::{GroupRegister, GroupRegistered, GroupRegisterRejected, AccountGroupsRequest, AccountGroups, GroupLookupRequest, GroupLookup}`, `AccountGroup` | `core::tunnel` | Registering a group, an account's groups, and looking a group up (ADR-092 D4–D6) |
| `TunnelChannelPort::{join_group, sync_account_groups}`; `INVITE_LINK_DAYS`, `INVITE_LINK_MAX_DAYS` | `core::tunnel` | Join by invite link; a person's groups follow them to a new device (ADR-092 D4/D5) |
| `ResponsePacket::ChannelInfoResult::{people, created_at}`, `ChannelPerson`; `ChannelStore::adopt_created_at`; `GroupJoinPayload::name`, `ChannelInvitePayload::created_at` | `ipc::packet`, `peko_channel`, `core::tunnel` | Everyone in a channel by name; when a group began on every copy; the joiner's name signed into their request (ADR-092 D4 fix) |
| `RequestPacket::{ChannelGroupJoin, ChannelGroupRegister, ChannelGroupLink}` / `ResponsePacket::{ChannelGroupJoined, ChannelGroupRegistered, ChannelGroupLinkResult}`; `ChannelInfoResult::group` (`ChannelGroupSummary`) | `ipc::packet` | Join by invite link (local callers); register and make links as the group's owner peko (its owner only); a group's registration (ADR-092 D5) |
| `TunnelDispatcher` invite handling | `core::tunnel::dispatcher` | Accepts an unsigned invite only as a Hub user's two-member DM (`creator = creator_did = source = user:hub:<account>`) |
| `ChannelEvent::Posted::model`; `PostMsg::{model, with_model}`; `ChannelCliRouter::handle_post_attached(…, model)`; `RequestPacket::ChannelPost::model` | `peko_protocol::channel`, `peko_channel`, `ipc::packet` | A post asks the receiving peko for a model; only the local user sets it (ADR-097 D2) |
| `TunnelHost::{human_dm_post(…, model), peko_models_for_owner}`; `AppState::owner_models`; `PrincipalManager::{receive_channel_dm_post(…, model), owner_model}` | `core::tunnel::host`, `daemon::state`, `principal::manager` | The host applies a post's model for the owner and an enabled model; lists its enabled models to the peko's owner (ADR-097) |
| `TunnelMessage::{TunnelPekoModelsRequest, TunnelPekoModels}`, `PekoModel`, `PekoModelsRequestPayload`, `PekoModelsPayload`, `verify_peko_models_request`, `verify_peko_models`; `TunnelChannelPort::{peko_models, verified_peko_models_request, answer_peko_models}` | `core::tunnel` | The owner's other computer asks a peko's host for its models (ADR-097 D1) |
| `RequestPacket::ChannelPekoModels` / `ResponsePacket::ChannelPekoModelsResult` | `ipc::packet` | The desktop's model picker for one of your pekos on another computer (ADR-097 D1) |
| `TunnelMessage::{TunnelPekoUsageRequest, TunnelPekoUsage}`, `PekoUsage`, `PekoUsageRequestPayload`, `PekoUsagePayload`, `verify_peko_usage_request`, `verify_peko_usage`; `TunnelChannelPort::{peko_usage, verified_peko_usage_request, answer_peko_usage}`; `TunnelHost::peko_usage_for_owner`; `AppState::owner_usage` | `core::tunnel`, `daemon::state` | The owner's other computer asks a peko's host what it has used this cycle; the host answers only the peko's owner. Read only (ADR-154 D1) |
| `RequestPacket::ChannelPekoUsage` (answered with `ResponsePacket::QuotaStatus`) | `ipc::packet` | The desktop's usage meter for one of your pekos on another computer (ADR-154 D1) |
| `TunnelMessage::{TunnelPekoApprovalsRequest, TunnelPekoApprovals, TunnelPekoApprovalDecide, TunnelPekoApprovalDecided}`, `PekoApproval`, `PekoApprovalsRequestPayload`, `PekoApprovalsPayload`, `PekoApprovalDecidePayload`, `PekoApprovalDecidedPayload`, `verify_peko_approvals{_request,}`, `verify_peko_approval_decide{,d}`; `TunnelChannelPort::{peko_approvals, decide_peko_approval}`; `TunnelHost::{peko_approvals_for_owner, decide_peko_approval_for_owner}`; `policy_gate::decide_request_via` | `core::tunnel`, `principal::policy_gate` | The owner's other computer lists and decides a peko's approval requests on its host, only for the owner (ADR-099) |
| `RequestPacket::{ChannelPekoApprovals, ChannelPekoApprovalDecide}` / `ResponsePacket::ChannelPekoApprovalsResult` (decisions answer `ApprovalDecided`) | `ipc::packet` | The desktop's Approve / Deny for one of your pekos on another computer (ADR-099 D3) |
| `ChannelHandler` caller registration | `ipc::handlers::channel` | Registers only an unknown caller |

## A group a person owns (ADR-150 D1)

| Item | Module | Notes |
|---|---|---|
| `RequestPacket::ChannelCreate.creator_name` | `ipc::packet` | Absent or empty creates the group as the calling local person (`caller.is_local()` only), who owns it with no peko in it. A name still means that peko |
| `RequestPacket::ChannelInvite.inviter_name` | `ipc::packet` | Absent or empty invites as the calling local person, when they own the group. `invitee_name` is a peko's name, `peko:hub:<id>`, or `user:hub:<account>` |
| `ChannelGroupRegister`, `ChannelGroupLink`, `ChannelRemove` | `ipc::handlers::channel` | Work when the group's owner is the calling local person, not only a peko the caller owns |
| `[not_registered]` | IPC error code | A signed-out person invites someone on another computer, or registers their group |
| `ChannelPort::{create_as, invite_as, register_group_as, group_invite_link_as, revoke_group_links_as}` | `peko_channel::port` | The actor is an `ActorRef`: a peko hosted here or `user:local`. The `PrincipalId` methods are these for a peko |
| `ChannelCliRouter::{handle_create_as, handle_invite_as}` | `peko_channel::cli_handlers` | As above |
| `peko_channel::local_principal` | `peko_channel::port` | The hosted peko an `ActorRef` names, if any |
| `ChannelStore::channel_created_at` | `peko_channel::store` | A channel's start time |
| Inbound `TunnelChannelInvite` | `tunnel::dispatcher` | ADR-150 §4.4: a `group` invite is confirmed and dropped (groups reach another computer by their roster chain); a `TunnelGroupInvitation` without a chain is dropped |

## Channel kind, bindings, and group management (ADR-082)

| Component | Module | Purpose |
|-----------|--------|---------|
| `ConversationKind { Dm, Group }` (`as_str`, `parse`) | `peko_protocol::channel` (re-exported from `peko_channel`) | What a channel is; stored in `meta.json` and signed on the invite |
| `ChannelId::is_pair_id` | `peko_protocol::channel` | `dm_<64 hex>` — the only id a DM may have |
| `WakePolicy { Human, Mention, Off }` (`default_for`, `as_str`, `parse`) / `Binding { session, wake }` | `peko_channel::port` | A principal's runtime-local link to a channel |
| `ChannelPort::conversation_kind` / `bind` / `set_wake` | `peko_channel::port` | Read the kind; record a binding (runtime only, with a new session in the channel's compartment; keeps an existing wake and role); set a group binding's wake |
| `ChannelPort::leave_actor` | `peko_channel::port` | Remove any member (a person or a principal) from a group; a DM refuses |
| `ChannelPort::set_role`, `Binding::role` / `with_role` | `peko_channel::port` | ADR-087: the role a principal's turns run in a DM or group (`None` = its default conversation role); the default impl refuses |
| `AgentConfig::role`, `AgentView::role` | `agents::agent_config`, `peko_engine` | ADR-087 D5: the role a run plays; the prompt's role name and role note follow it (default: the agent name) |
| `genesis::seed_default_roles` | `principal::genesis` | Stamp the default roles (`root`, `conversation`, `worker`, `group`, `chair`) under `roles/`, create-if-missing (provision + every boot) |
| `ChannelPort::binding_for` | `peko_channel::port` | The principal's `Option<Binding>` for a channel |
| `ChannelStore::{create, invite, leave, join_remote}` | `peko_channel::store` | A `dm` needs a pair id; invite into and leave of a DM are refused; leaving a group drops the binding; `join_remote` takes `kind` + an optional receiver-local binding and refuses a conflicting kind |
| `ChannelCliRouter::handle_create`, `RequestPacket::ChannelCreate`, `peko channel create` | `peko_channel::cli_handlers`, `ipc::packet`, CLI | Creates groups only |
| `TunnelMessage::TunnelChannelInvite.kind`, `ChannelInviteSignedFields.kind`, `CHANNEL_INVITE_PAYLOAD_VERSION = "peko-channel-invite/3"` | `tunnel::{protocol, tunnel_channel_signature}` | The conversation's kind, signed on the invite |
| `peer_children::ensure_group_binding`, `PrincipalManager::{ensure_group_binding, ensure_channel_subscriber}` | `principal` | Provision a group session with its binding; start a post-boot subscriber |
| `ChannelTool` / `CHANNEL_TOOL_NAME` (`Channel`) | `tools::builtin::channel::channel_tool` | Principal group management ([actions](BUILTIN_TOOLS.md)); installed with the principal services |
| `floor::{CHANNEL_OWNER_ACTIONS, channel_owner_action, action_refusal}`, `judge::owner_decides` | `security` | The `Channel` actions only the owner decides (`create`, `invite`, `role`, `remove`, `register`, `link`, `join`): refused to a visitor's run, or put to the owner where its `ACCESS.toml` section sets `ask_owner` (ADR-082 D6, ADR-087 D6, ADR-113) |

## Channel waiting lists (ADR-072 D4a)

| Component | Module | Purpose |
|-----------|--------|---------|
| `AttentionItem` / `ChannelAttention` / `MAX_WAITING_PER_CHANNEL` | `peko_channel::attention` (re-exported from `peko_channel`) | Per-session waiting lists persisted at `<channel_dir>/attention.json`; `set` replaces a session's list, drops it when empty, keeps the newest 50 |
| `ChannelPort::attention` / `set_attention` | `peko_channel::port` | Read and replace a session's waiting list; defaults return none / no-op (defaulted) |
| `ChannelStore::attention` / `set_attention` | `peko_channel::store` | Store-backed impls; `set_attention` holds a `FileLock` across load → save |
| `ChannelStore::advance_read_mark` | `peko_channel::store` | Holds a `FileLock` across load → save so concurrent sessions never drop each other's marks |
| `TunnelChannelPort::attention` / `set_attention` | `core::tunnel::tunnel_channel_port` | Delegate to the local store |
| `ChannelDigestSessionContextHandler` | `principal::channel_digest` | Other principals' posts in a direct message go to the session's waiting list and head the digest ("waiting on you") on every run until a `ChannelRead` returns them or the principal posts after them on that channel |
| `ChannelReadTool::execute_with_context` | `tools::builtin::channel::channel_read` | Clears the returned posts from the reading session's waiting list (best-effort) |

## Hot kb budget (ADR-055 rev 3)

| Component | Module | Purpose |
|-----------|--------|---------|
| `HotKb` / `HotKb::load(workspace, role_name)` / `HotKb::total_bytes` | `peko_engine::prompt::memory` (re-exported from `peko_engine`) | Loads `kb/MEMORY.md`, `kb/CONVENTIONS.md`, `kb/index.md` and `kb/roles/<role>.md` under one shared budget; blank or missing files are `None`. `memories` holds every `kb/memory/` file with a description (ADR-129); `memory_list()` is that list under its cap, and `restricted_to` keeps only the memories a scope's paths name: all of them for `KB_SCOPE_UNRESTRICTED`, none for an empty scope |
| `KB_SCOPE_SECTION` / `KB_SCOPE_RESTRICTED` / `KB_SCOPE_UNRESTRICTED` | `peko_engine::prompt::{renderer, memory}` | The section that says which hot kb files a run may see. `KbScopePromptHandler` answers for every run, owner runs included. When it does not (not registered, or past its time limit), the owner's run sees all of them with a warning in the log, and any other run, or one with no stamp, sees none |
| `PROJECT_SCOPE_SECTION` / `PROJECT_FILE_READABLE` / `PROJECT_FILE_WITHHELD` | `peko_engine::prompt::renderer` | The section that says whether a run may see the `AGENTS.md` in `PromptSectionRequest::project_file`. `ProjectScopePromptHandler` answers by the path rules; when it does not answer, the owner's run gets the file and any other run does not |
| `MemoryEntry` / `MemoryList` / `KB_MEMORY_DIR` / `MEMORY_LIST_MAX_BYTES` (8 KiB) / `MEMORY_DESCRIPTION_MAX_BYTES` (200) / `description_of` / `frontmatter_field` / `frontmatter_body` | `peko_engine::prompt::memory` | A memory file as listed, the capped list (`lines`, `hidden`), and the frontmatter readers the list and the memory gate share (ADR-129) |
| `HOT_KB_BUDGET_BYTES` (32 KiB) / `HOT_KB_SECTION_MAX_BYTES` (4 KiB) / `HOT_KB_MEMORY_FLOOR_BYTES` (8 KiB) | `peko_engine::prompt::memory` | The shared budget, the per-file cap of the four small members, and memory's guaranteed share once those and a full memory list are counted |
| `PROJECT_INSTRUCTIONS_MAX_BYTES` | `peko_engine::prompt::memory` | The cap, in UTF-8 bytes including the notice |

## Open plans section

| Component | Module | Purpose |
|-----------|--------|---------|
| `WorkspacePlansPromptHandler` / `PLANS_SECTION_CAP` | `principal::plan_prompt` (crate-internal) | Renders the `plans` section for owner runs: up to 5 open plans (most recently updated first) with in-progress, ready, and blocked/failed steps, plus a count of the rest |
| `SectionSlot::Plans` / `## Open plans` tail section | `peko_engine::prompt::renderer` | Change-detected built-in slot with update/retraction notices |
| `BUILTIN_PROMPT_SECTIONS` | `peko_engine` (from `prompt::renderer`) | The built-in section names, which the tooling runtime dispatches |
| `PlanNode::check_at`, `PlanPort::set_node_check_at`, `PlanRecord::{due_check_ins, active_nodes}` | `peko_plan` | ADR-084 check-ins: snooze a step until a time; due check-ins lead the plans section and wake an attention-gated heartbeat once |

## Idle schedules

| Component | Module | Purpose |
|-----------|--------|---------|
| `IdleDetector::persistent` / `record_activity_at` / `last_activity` / `idle_job_due` | `peko_cron::idle` | Wall-clock activity keyed by `PrincipalId`, persisted as JSON; a job is due once per quiet stretch |
| `IdleDetector::record_activity` / `is_idle` | `peko_cron::idle` | Keyed by runtime `PrincipalId`; no record means active since the detector started |
| `PrincipalManager::with_idle_detector` | `principal::manager` | Ingress turns (and queued ingress messages, and owner trunk ingress) record activity |
| `AppState::idle_detector` | `daemon::state` | The persisted detector the cron engine reads |
| `identity_compat::identity_key_storage` / `default_identity_key_storage` | `identity_compat` | Identity key storage; test builds always use the master-passphrase path (never the OS keychain) |

## Tool ledger (ADR-079)

- `peko_tools_core::CallParent` (`Task { id, call_id }`, `Workflow { call_id }`,
  `Approval { id, call_id }`); `ToolContext.call_id` + `with_call_id` — the
  dispatcher's ledger id for the call (`ToolContext.tool_id` keeps the model's
  id, which MCP servers receive as `tool_call_id`).
- `peko_engine::ToolCallSpec.parent` + `with_parent`. Set by the async executor
  for background bodies, by IPC `ExecuteTool` for workflow callbacks, and by
  the policy gate for approved replays. `ToolDispatchContext` has
  `spawned_by` and `parent`; `GatedCall` has `call_id`;
  `RunTokenEntry` has `parent_call_id` and `RunTokenRegistry::mint` takes it;
  `RunTokenRegistry::live_tokens`.
- `ToolRuntime::execute_tool_full_with_workspace` takes a trailing
  `parent: Option<CallParent>`.
- `peko_observability::chain`: `ChainedJsonl::{open, append, head, dir}`,
  `verify`, `prune_before`, `read_all`, `files`, `split_line`, `hash_body`,
  `as_record`, `GENESIS_PREV`, `Problem`, `VerifyReport`.
- `peko_core::security::ledger`: `Ledger`, `Outcome`, `Start`, `End`, `Excerpt`,
  `start_record`, `end_record`, `excerpt`, `dir_for_sessions`, event-type
  constants; `ledger::redact::{Redactor, SecretSource}`;
  `ledger::read::{Call, Filter, Sessions, load_calls, reachable, row,
  audit_inputs, verify, Verification}`.
- `ToolDispatcher::{bind_ledger (crate), ledger (crate), set_secret_source,
  checkpoint_ledgers, prune_ledgers}`. `ToolDispatcher::execute` writes a
  write-ahead `start` and an `end` for every call of a bound principal; a
  principal whose ledger cannot be written runs only owner calls.
- `Vault::secret_materials`; `LocalLayout::ledger_dir`;
  `PrincipalGovernanceConfig::ledger_retention_days`.
- Builtin `ToolLog` (`tools::builtin::tool_log::{ToolLogTool, TOOL_LOG_TOOL_NAME}`),
  a principal service; CLI `peko audit ledger <peko>` and `peko audit verify <peko>`.

---

## Acting-for stamps and the trust floor (ADR-078)

- `peko_tools_core::{ActingFor, Trust, Compartment, Origin, is_runtime_text, neutralize_runtime_tags}`;
  `ToolContext.acting_for` + `with_acting_for` / `acting_for()` (fail-closed
  `ActingFor::unattributed()`). `Trust` is `Untrusted` or `Owner`.
- `peko_engine::ToolCallSpec.acting_for` and `with_acting_for`;
  `AgentView::acting_for`; `TurnPromptContext.acting_for`, `PromptSectionRequest.acting_for`;
  `ToolFunnel::list_tool_definitions(principal, acting_for)` narrows the wire
  catalog for every non-owner run to what the floor and its `ACCESS.toml`
  section allow.
- `peko_core::security`: `stamps` (`Stamps`, `TrustSource`, `Driver`,
  `trust_for`, `compartment_of`, `visible_metas`, `may_reach`), `floor`
  (`OWNER_ONLY_TOOLS`, refused to every non-owner run; `is_runtime_state`,
  `in_principal_local`, `search_root_refusal`: non-owner file tools never
  reach the runtime's own state), `proposals` (`file`, `file_held`, `pending`), `policy` (`Policy`, `seed`, `load`), `judge` (`PolicyGate`,
  `GatedCall`, `Verdict`, `needs_review`), `memory_gate` (ADR-080 D4:
  `is_scheduled_owner`, `is_memory_run`, `sources`, `cited`, `screen`,
  `SourceClass`, `Held`, and ADR-085's `Claim`, `ClaimCheck`, `claims`,
  `review_prompt`, `parse_review`, `hold_unsupported`, `best_excerpts`).
  `PolicyGate::source_class` (default `Unknown`) classifies a hot-memory
  source; `PolicyGate::check_claims` (default: unchecked, so lines are held)
  reviews sourced lines against their sources. `ledger::read::turns` groups
  ledger calls by run for `ToolLog` `turns`.
- `ToolDispatcher::{set_policy_gate, policy_gate}`;
  `PrincipalManager::install_policy_gate`; `PrincipalManager::receive_trunk`
  takes the run's `ActingFor` and refuses non-owner stamps.
- `SessionManager::set_session_compartment`; `SessionManagerRuntime::with_acting_for`.
- `ExecutionConfig.acting_for` (both the executor's and the messaging DTO);
  `SubagentRuntime::{compact_and_execute, branch_and_execute}` take the
  caller's stamp; `PeerTurnSurface::conversation_channel`.
- `peko_cron::{job_visible_to, check_non_owner_job, NON_OWNER_MAX_JOBS, NON_OWNER_MIN_INTERVAL}`.

---

## Built-in tool wire contracts

The compiled built-ins advertise exact PascalCase names
(`tools::installation::all_tool_names`). ToolCatalog uses
exact registered names; no lowercase or snake_case aliases are supported.
Every principal has every registered tool; what a run may call depends on whom
it acts for ([the trust floor](#acting-for-stamps-and-the-trust-floor-adr-078)).
Workspace/service bindings select dependencies, while resource ownership, peer
permissions, and channel membership govern access. Rust module/configuration names and IPC tags keep
their existing spelling.

Agent, Session, ModelCall, Task, Plan, Cron, and Async encode their conditional
requirements in JSON Schema and retain runtime validation. Agent requires
prompt/role/path for every action. Session uses agent_name and title.
Session describes per-action limits rather than one misleading schema default.
Workflow advertises path/args/timeout_ms/input; dispatcher validation excludes
the server-injected depth field while the runner still enforces its depth guard.
See [the complete catalog](BUILTIN_TOOLS.md) for all parameters.

TaskTool, PlanTool, and AsyncTool are exported from tools::builtin; CronTool is
exported by peko_cron. Their per-action implementations are private handlers.
CronTool::new dispatches to the daemon-installed runtime; CronTool::with_runtime
binds an explicit Arc<dyn CronRuntime>. CronRuntime::update_job takes a
peko_cron::JobPatch (enabled, wake_on_completion, model, when, schedule, message); CronJobAction::Send
carries an optional model and `when: Option<FireWhen>` (ADR-083;
`ATTENTION_MAX_QUIET_MS`, `KEEPALIVE_MAX_QUIET_MS`, `QUIET_STATUS`, `CronScheduler::record_quiet`).
`principal::genesis::fire_when` reads a job's effective `when`. CronRuntime::owns_job_history answers
history ownership for reaped one-shot jobs, whose runs outlive the job. The
test-support feature exposes peko_cron::testing::FileCronRuntime, a runtime over
real CronScheduler files. AgentCatalogTool (RoleCatalog) is workspace-only:
from_workspace scans roles/ on every call.
Task/Plan/Cron use the existing exclusive parallel gate for all actions; Async
retains parallel execution. Domain dispatch preserves the caller ToolContext and
emits one outer tool.call audit event with tool_name and action (including a declared default; otherwise null when absent or undeclared).
The pure tools-core schema::action_schema helper composes schemas only; routing
and runtime bindings remain explicit in each domain. Providers that strip schema
combinators retain the top-level property inventory; the dispatcher always
validates the complete strict schema before execution.

Agent and Session use strict action variants for both metadata and direct calls.
Caller-aware adapters share the stock tool's static contract and validate before
resolving runtime bindings. Agent defaults to new; compact refuses model.
Session requires action, declares per-action limit defaults (50/100/200), and
rejects negative, null, or unrepresentable numeric values before storage writes.
Session move applies title/retention at its new address after target changes and
returns that address as path.

## Cron interval completion policy

`CronEngine::execute_job_for_id` (used by Cron action trigger) returns the ID of the
persisted run, reserving it before asynchronous execution. A coalesced trigger
returns the existing open run ID. Timer/manual admission is shared across engine
clones and does not hold its short lock while running tools.

Runs of the same job are coalesced while one is in flight. For `Every`, a
successful run that finishes on or past its next slot sets `next_run` to the
latest slot at or before completion, so it runs once more right away
(`peko_cron::interval_catch_up_slot`); any earlier overdue slots are skipped. A
failed run, or one still `running` after its wait, advances to the first strictly
future slot. `cron.result` audit details include `scheduled_at`, `finished_at`,
`next_run_at`, `skipped_interval_slots` (null for non-interval schedules), and
`catch_up`.

`peko_cron::INTERRUPTED_STATUS` (`"interrupted"`, a run cut short by a daemon
restart), `peko_cron::SKIPPED_STATUS` (`"skipped"`, a fire coalesced with
previous work still in flight), `DEFERRED_STATUS` and `STOPPED_STATUS` are run
statuses that leave a job's `consecutive_failures` unchanged.
`MODEL_UNUSABLE_STATUS` (`"model_unusable"`, the model cannot be used with the
present settings) counts as a failure, but slows the job down at its limit
instead of disabling it (`CronJob::waits_for_model`), a one-shot from its first
fire. `CronJob::own_model` is the model a job names itself, and
`CronScheduler::resume_switched_off` turns on a job that earlier versions
disabled for this;
`peko_cron::status_resets_failures` is the one rule the scheduler and the attention heartbeat share. When an async task times
out, `AsyncExecutor` signals the task body's abort channel and gives it two
seconds before dropping it, so work the body started outside its own future (an
`Agent` child run) is cancelled too.
If an async completion wait ends with status `running`, `finished_at` is null;
`wait_finished_at` and `duration_ms` describe the wait, not task completion.
Skipped slots include late admission and execution overruns, not failed runs.

## Cron scheduler restart recovery

`CronEngine` closes unfinished persisted `Send` runs as `interrupted` when it first
loads their schedule in a new daemon lifetime. First-open recovery is shared
by clones and principal-id/DID aliases of the same schedule path, so cached
opens preserve live turns. `CronScheduler::new` and the periodic async-task
reconciler retain their existing contracts; ordinary schedule-tool reads do
not abandon running turns. See
[Data model](DATA_MODEL.md) for persisted history and partial-outcome semantics.

## Provider stream parser lifetimes

`AgenticLoop` treats `StopReason::Length` as incomplete output. It persists
partial assistant output and completed tool results, then offers at most two
recovery continuations per run with explicit smaller-response guidance. It
does not replay the provider response or raise output/quota/iteration limits.
The third output-limited response returns `AgenticError::OutputLimit` after
preserving its output/results. Existing tool validation still governs dispatch;
the runtime does not infer missing arguments or recreate failed writes.
An adapter drops a tool call whose arguments are not valid JSON. A reply that
ends with `StopReason::ToolUse` and no call is asked for again; the third in a
row returns `AgenticError::UnreadableToolCalls`.
Recovery notes are persisted as Hook-origin user messages.
Empty assistant entries retained only for billing stay in JSONL but are omitted
from provider request history; partial text and tool calls remain in context.

Cloning `ToolCallAccumulator` or a concrete API adapter starts an empty parser
lifetime, retaining adapter configuration (URL/headers) but not partial tool
calls. Anthropic adapter clones also start without pending usage or termination
reason. `Provider`
clones and the parser clone in `stream_with_tools` therefore isolate overlapping
responses, including supervisor/subagent streams at identical content indexes.
Mock adapter clones keep shared fixture queues and request capture.

`AnthropicAdapter` retains `message_delta.delta.stop_reason` (or a legacy
top-level reason) even when the same delta returns a `Usage` event. The terminal
`message_stop` emits one `Done`: `max_tokens` maps to `Length`, `tool_use` to
`ToolUse`, and other or absent reasons to `Stop`. A new `message_start` clears
pending termination state.

## Quota accounting

`QuotaMeter::charge` and `charge_with_cost` persist consumed usage before
returning, including when the charge exceeds a limit. Writes through one shared
meter are serialized; its snapshot is taken after acquiring the write lock.
`StackedMeteredProvider::stream_with_tools` awaits this persistence for each
usage event before forwarding it or yielding a quota error. A failed disk write
is logged as a warning.

---

## Module: `registry::packaging` — ADR-066 P5

`registry` contains only runtime-local snapshot packaging. `PrincipalPackager`
exports one full-existence `.peko` tar.gz; `PrincipalUnpackager` restores the same
identity, sessions, authored cron/plans, and workspace tooling. The constructor
`PrincipalManifest::new(name, did)` creates a flat inventory with `format`, `name`,
`did`, `created_at`, `peko_version`, optional `description`, and a sorted `files`
map of archive path to SHA-256. Optional `executable_files: BTreeSet<String>`
records executable workspace payloads; a manifest without it reads as none.
Legacy OCI snapshots fail with re-export guidance.

`PrincipalImportOptions` retains rename, rotation, session/local-state selection,
caller, and observability; `force` permits overwriting existing principals, never
checksum bypass. Optional `expected_manifest_checksum` binds a displayed preview
to the manifest that is actually imported. `ExecutableInventory` contains DID,
payload file count, hook and MCP ids/paths/verbatim definitions, and sorted skill
ids, and executable file paths. `principal.snapshot_import` records this inventory durably at Security
severity before writes; the CLI prints it before import without a confirmation
prompt. The boot-time drift canary remains.

`DaemonClient::{principal_import_preview, principal_import}` take a trailing
`rotate_keys: bool`, and `peko import` has `--rotate-keys`.
`PrincipalUnpackager::ensure_not_hosted(files, target, force)` refuses a snapshot
whose actor key is already hosted here (`force` lets it replace the copy at
`target`); the preview calls it, and the import repeats the check before writes.

Bundled skills (ADR-050 amendment, 2026-11-22): `SkillEntry` carries
`source: SkillSource` (`File(PathBuf)` | `Bundled(&'static str)`), with `read()` and `dir()` (`None` when bundled).
`WorkspaceSkillRuntime::with_bundled(dir)` puts
`extensions::skill::BUNDLED_SKILLS` beneath the workspace (workspace wins by
name); `WorkspaceSkillRuntime::new(dir)` stays workspace-only and is what
snapshot and seed code use.

ADR-076: `SkillRuntime` resolves only ordinary workspace definitions. The
`Skill` tool remains principal-owned; discovery cache identity includes the
workspace path. `tools::builtin::skill::{MAX_SKILL_FILE_BYTES, MAX_SKILL_BODY_BYTES, read_skill_file}`
provides the shared 1 MiB bounded read used by discovery and invocation.
Arguments are tokenized once; dynamic output is opaque to the command parser.
The combined rendered body is capped at 1 MiB while appending.

---

## Module: `tools` — ADR-066 P3–P6

The daemon constructs one `ToolingRuntime` and passes it explicitly to
`PrincipalManager`, root/peer/cron turns, agents, and their children.
Standalone callers and tests construct isolated runtimes.

| Contract | Module | Behavior |
|---|---|---|
| `ToolCatalog::{register, register_default, overlay, get, tool_definitions}` | `tools::catalog` | Stores executable bindings by `(name, PrincipalId)`; overlays inherit live parent registrations; defaults insert atomically without replacement; principal entries shadow system entries across layers; wire definitions remain sorted and unique |
| `ToolDispatcher::execute(ToolCallSpec)` | `tools::dispatcher` | Validates args, builds identity/abort context, injects workspace paths, routes timeout/detach and panic isolation, writes the call's ledger records (ADR-079), emits one `tool.call` audit event |
| `ToolingRuntime::{catalog, dispatcher, services, session_keys, agent_runs}` | `tools::runtime` | Named composition; workspace tools and async services are principal-owned, prompt providers installed once, run limits shared across overlays |
| `PromptSectionProvider::{section, priority, render}` | `tools::prompt_sections` | Plain per-turn provider for identity, roles, skills, workflows, and session context |
| `ToolingRuntime::for_run()` | `tools::runtime` | Private catalog overlay with shared router/audit/admission; ToolFunnel resolves IPC/async callbacks by principal + caller session using weak live-run bindings |
| `tools::installation::{BUILTIN_INSTALLATIONS, BuiltinScope, InstallationPhase}` | `tools::installation` | Single built-in installation manifest and name inventory; daemon Agent/Session fallbacks also have run overrides |
| `SessionKeys::{set, get}` | `tools::session_keys` | Per-runtime agent-DID fallback keys; run overlays keep these local; canonical attribution is supplied by ToolContext |

`AsyncRuntime::spawn_with_context(request, &ToolContext)` preserves caller session,
workspace, agent id, and principal name when scheduling. Its default delegates to
`spawn`, preserving existing adapter implementations. Production captures a live
run binding before scheduling and otherwise uses caller-aware daemon defaults.
Detached dispatcher futures retain their run binding through execution.

`peko_tools_core::{BackgroundContext, BackgroundSpawner, BackgroundSpawn}`:
`ToolContext.background` carries a `spawner` (the caller principal's Async
runtime, bound by `install_async` via `ToolDispatcher::bind_async_runtime`) and,
for a background-task body, a `progress` buffer. Tools start themselves in the
background through the spawner (Bash `run_in_background`), which is the
`Async action=spawn` path. `ToolCallSpec.background_progress` marks a task body;
the dispatcher runs it inline, skipping the foreground timeout router.
`SpawnRequest.timeout_millis` (internal) carries millisecond task lifetimes.
`AsyncExecutionRouter::tool_timeout(secs)` overrides the foreground timeout.
ModelList is a stable principal service.
`Principal::mcp` owns `Arc<extensions::mcp::service::PrincipalMcpRuntime>`.
Its explicit constructor binds owner/workspace/local cache/vault/resolver/meter/model.
`reconcile`, `prepare_catalog`, `catalog`, `status`, `operate`, and `shutdown`
provide workspace reconciliation, owner inventory, operational actions and teardown.
`ToolingRuntime::{bind_mcp, unbind_mcp}` binds the principal service;
`ToolCatalog::replace_mcp` atomically replaces only that owner's MCP partition.
That partition's `PrincipalMcpRuntime::context()` text rides each catalog snapshot
(`CatalogBinding.mcp_context`); `ToolingRuntime::render_prompt_sections` emits it as
the `mcp_context` section only for a request bound to the owner's own catalog, and
`PromptRenderer::render_runtime_context` renders it as a change-tracked tail section.
The frozen system prompt carries no MCP context and `{{mcp_context}}` strips as
unknown.
Native names use `mcp__<server>__<method>` with stable digests for unsafe/long/
ambiguous names, within model function-name constraints. Bindings retain exact
remote methods; duplicate aliases reject the server catalog.
`mcp::protocol` holds the client, SSE transport, OAuth, sampling, and
`McpAuthConfig` that `PrincipalMcpRuntime` uses for SSE peers.
`Vault::reload_unlocked` reloads credentials with the already-held vault key.

`peko_engine::tooling::ToolFunnel` has exactly three methods:
`execute(ToolCallSpec)`, `list_tool_definitions(&PrincipalId, Option<&ActingFor>)`, and
`render_prompt_sections(&PromptSectionRequest)`. Catalog listing returns
`ToolCatalogSnapshot { definitions, binding }`, where the optional opaque
`Arc<dyn ToolCatalogBinding>` pins executable bindings and MCP context.
`ToolCallSpec` and `PromptSectionRequest` carry `catalog_binding`;
`CatalogBoundTooling` freezes the snapshot for one model request and forwards it
to execution and prompt rendering. Foreign owner bindings fail closed.
`EngineHooks` carries
the run-ended signal (`fire_stop_hook`), session-key bookkeeping, and the parallel-execution probe;
`ToolingSeam` combines both traits without a root dependency in the engine.
`ToolCallSpec` carries tool name, params, workspace, agent/session/caller/
principal identity, principal name, optional real run/tool-call identifiers, and abort receiver. Execution returns
`Result<(String, Value, bool)>`; tool failures are data with `false`.

The generated stable runtime prompt includes the principal workspace and its
`kb/` path even when a role body has no workspace placeholder. Shared principal
memory uses absolute paths under that knowledge base; filesystem tools can have
a different default working directory.

---

## Compaction application result

`peko_engine::compaction_driver::CompactionDriver::check_and_compact` returns
`Ok(true)` only when a completed compaction replaces the live message context.
Skipped, pending, or failed attempts return `Ok(false)`. The agentic loop uses
this result, and the equivalent mid-turn result, to reset runtime-section change
tracking and materialize current source content before the next model request.
The frozen system prefix remains unchanged within the run.

## Module: `extensions`

`extensions::framework` holds shared host utilities (ADR-066): service
handles, async routing and transport, schema utilities, registry maps, and
host path/vault ports. It depends on no concrete adapter.
`extensions::framework::core::ExtensionServices` retains the channel,
model-resolver, and cross-runtime adapter handles.

Workspace adapters live beside it under `role/`, `skill/`, and `mcp/`. Role and
skill scanners supply plain prompt providers. MCP is `mcp::service`
(ADR-075: definitions with reserved parameters, `PrincipalMcpRuntime`, the
proxy that injects them) plus `mcp::protocol` (JSON-RPC client, SSE transport,
OAuth, sampling for SSE peers). Native tools are registered in `ToolCatalog`
at installation. There is no adapter trait, extension manager, global store, or
enable/disable API.

## Hooks (ADR-143)

`principal::turn_hooks` reads `hooks/<id>/hook.toml` at each turn's edges:
`parse_manifest`, `load`, `run` (workflow runner, stdin payload, scoped run
token, ledger entry), `incoming` → `Verdict`, `turn_begins` / `turn_ends`
(called by `PeerChildTurns::drive_turn` and the root runner), `held` /
`release`, `written` (the file-tool write report, D12). A retired point
refuses the manifest with what replaces it.

## Contract ownership

Where contracts shared by several crates live:

| Contracts | Home |
|---|---|
| `ToolFunnel`, `ToolCallSpec`, `EngineHooks`, `ToolingSeam`, prompt requests/results | `peko_engine::tooling` |
| `AsyncTaskStatus`, task id aliases, default data/workspace paths | `peko_tools_core::{async_status, paths}` |
| `AsyncInboxLike`, inbox envelopes, completion events, steering messages | `peko_session::{async_inbox, completion_event}` |
| `SpawnCleanupPolicy` | `peko_session::types` |
| `ToolMetadata`, `ToolSource` | `tools::metadata` |
| Workspace role id, name, description | `extensions::role::adapter::RoleMetadata` |

## Module: `principal` / `subject`

**ADRs:** ADR-039 (Principal model), ADR-041 (Principal-as-container & session blackboxing), ADR-042 (no external `session` concept in CLI/IPC)

A `Principal` is the top-level container: it owns identity (DID + keys), configuration, workspace tooling, memory, and the agent prompts that run inside it. An `ActorRef` is an addressable actor (a Principal or a human user) used for routing and authorization. Sessions are an internal concern of the Principal and are not exposed on the CLI/IPC surface (the only read path is `peko log`).

### Public Types

#### `principal::Principal`

```rust
pub struct Principal { ... }
```

The loaded runtime instance of a Principal container, produced by the `PrincipalManager`.

#### `principal::PrincipalManager`

```rust
pub struct PrincipalManager { ... }
```

Owns principal lifecycle on disk and in memory and resolves sessions to their principal for attribution, quotas, and ownership checks.

#### `principal::PrincipalConfig`

```rust
pub struct PrincipalConfig { ... }
```

On-disk identity, intent, governance, routing, quota, boot state, and inbound
permissions. A peko has no grants of its own (ADR-066).

#### Agent run admission (ADR-067)

`PrincipalGovernanceConfig.max_running_agents: NonZeroUsize` defaults to 20.
`ToolingRuntime::agent_runs()` exposes the
shared `agents::run_limits::AgentRunLimits`; `for_principal(&PrincipalId)`
returns the shared `Arc<AgentRunLimiter>`. `try_acquire()` atomically returns
an owned `AgentRunPermit` or `SpawnError::ConcurrentLimitExceeded`.
`set_limit(NonZeroUsize)` changes new admission without interrupting live runs;
`active()` includes startup, waiting parents and detached agent execution.
Permit drop releases admission when the execution future exits.
`room()` resolves once a run could be admitted and reserves nothing: a
conversation turn (`PeerChildTurns`), which holds no slot itself, waits there
at the limit and then takes its slot with `try_acquire()`. A run that holds a
slot must not wait there.

`SubagentExecutor::{new, with_registry}` use the injected runtime's principal
pool. There is no depth limit; run metadata and results report the depth.
Root/trunk runners and every Agent action share this admission mechanism.
Agent capacity refusals retain their JSON fields and return `success: false`
from the tool funnel, so async dispatch and cron record a failed invocation.

#### `subject::ActorRef`

```rust
pub enum Route { Local { id: String, runtime: Option<String> }, Hub(String) }
pub enum ActorRef { User(Route), Principal(Route), Visitor(Route), Public }
pub enum ActorKind { User, Principal, Visitor, Public }
```

The actor reference attached to a session (peer, caller), grants, owners, and
channel rows (ADR-081 §3). Scope is a type: a local route
names its issuing runtime when it is not this one, and a Hub route is a UUID.
The route's text form is `local`,
`prin_x`, `local:<id>@<runtime DID>`, `hub:<id>`), so wire and disk forms
(`{kind, id}`) are stable. `ActorRef::parse_scoped` requires an explicit
`kind:local:<id>` / `kind:hub:<id>`; `ActorRef::from_bridge_claim(kind, sub)`
maps typed bridge-token claims (ADR-058 D5). `Public` is the grant wildcard and
anonymous caller, never an actor. `peko_channel::Registration`
(`LocalOnly | Private | Public | Registered`) types `ActorInfo.registration`, and
`peko_channel::member_row` writes canonical addresses into `members.json`.

---

## Conversation log over IPC

`peko log` and the `principal_log` request read the `Posted` events of the
conversation's DM channel. What a cron `Send` fires is in the trunk session's
transcript, not in a conversation.

### `ipc::packet::PrincipalLogMessage`

```rust
pub struct PrincipalLogMessage {
    pub schema_version: u8,
    pub id: String,
    pub sender: ActorRef,
    pub timestamp: DateTime<Utc>,
    pub text: String,
    pub correlation_id: Option<String>,
    pub sender_name: Option<String>,
    /// ADR-088: attached files; `path` absolute on the runtime's host.
    pub attachments: Vec<Attachment>,
    /// ADR-093: suggested replies offered with the message.
    pub options: Vec<String>,
    /// The post's `msg_id`, which `answers` name.
    pub msg_id: Option<String>,
    /// ADR-114: questions the message asks, and the answers it gives.
    pub ask: Option<Ask>,
    pub answers: Option<Answers>,
    /// ADR-126: the message it answers, and the reactions on it.
    pub reply_to: Option<String>,
    pub reactions: Vec<peko_channel::Reaction>,
    /// ADR-148: set on what the runtime posts in the peko's place.
    pub notice: Option<Notice>,
    /// ADR-155: the message the owner wrote it about.
    pub about: Option<About>,
}
```

One immutable consumer-visible message — the row type of
`ResponsePacket::PrincipalLog`. Fields are camelCase on the wire,
`schema_version` is `PRINCIPAL_LOG_SCHEMA_VERSION`, and the daemon mints
`chan_<line>` ids from the DM channel's line numbers.

`peko_protocol::channel::Attachment { name, path, mime, size }` (ADR-088)
rides `ChannelEvent::Posted.attachments` (workspace-relative `path`) and
`PostMsg::with_attachments`. `peko_message::ContentBlock` has `Audio`
and `Video { source: ImageSource, mime_type }`; `ModelSpec` has
`video_input`; `SpecGateError` has `VideoInputUnsupported`;
IPC `ModelUpdateArgs` has `spec`. `peko_message::media` holds
`MediaKind` (`from_mime`, `max_block_bytes`, `block`) and
`unsupported_note`; `ModelSpec::takes(kind)`; `peko_engine::media` holds
`load_block`, `ToolMedia`, and `attach_to_tool_result`;
`ToolExecutionResult` has `media`.
`DaemonClient::principal_send_stream` takes
`attachments: Vec<String>` (absolute paths); `RequestPacket::PrincipalSend`
and `PrincipalSendStream` carry it with serde default empty.

ADR-093: `ChannelEvent::Posted` has `options: Vec<String>` and
`PostMsg::with_options`; `peko_channel::validate_options` checks them
against `MIN_OPTIONS` / `MAX_OPTIONS` / `MAX_OPTION_CHARS` (the store calls
it on every local post). `ResponsePacket::PrincipalSentDone` has
`options` (serde default empty). The `Suggest` built-in
(`tools::builtin::SuggestTool`) stages replies for the conversation's reply.

ADR-114: `peko_protocol::channel` has `Ask`, `Question`, `Answers`, and
`Pick`; `ChannelEvent::Posted` has `ask: Option<Ask>` and
`answers: Option<Answers>`, and `PostMsg` has `with_ask` / `with_answers`.
`peko_channel::validate_ask`, `validate_answers`, and `render_answers` check
and render them (`MAX_QUESTIONS`, `MAX_QUESTION_CHARS`, `MAX_ANSWER_CHARS`);
`ChannelStore::asked_card` reads a post's questions.
`ChannelCliRouter::handle_post_attached` takes `answers`.
`ResponsePacket::PrincipalSentDone` has `ask`; `PrincipalLogMessage` has
`msg_id`, `ask`, and `answers`; `RequestPacket::PrincipalSend`,
`PrincipalSendStream`, and `ChannelPost` have `answers` (all serde default).
The `Ask` built-in (`tools::builtin::AskTool`) stages questions for the
conversation's reply or, in a delegated run, for its result
(`agents::delegated_asks`); `SubagentResult` has `ask`, and `Agent` results
have `needs_input` / `questions` when it is set.

### `RequestPacket::PrincipalLog` / `ResponsePacket::PrincipalLog`

`RequestPacket::PrincipalLog` carries `name`, `peer`, `limit`, `since_secs`,
and `cursor`. The response is `name`, `peer`, `messages`, `next_cursor`, and
`has_more`. `peko log` prints one page; `--all` walks the older
pages (bounded), and `--cursor` starts from a page's `next_cursor`.

---

## Module: `agents`

- `agents::agent::Agent` runs turns in one session;
  `Agent::new_with_shared_executor_with_model_override` builds one on the
  principal's shared executor. Conversation turns set
  `with_conversation_channel`, compact runs `with_force_compact`.
- `agents::subagent_executor::SubagentExecutor`
  (`resume_and_execute`, `resume_and_wait`, `resume_streaming` →
  `StreamingResumeOutcome`, `compact_and_execute`, `inbox_registry`,
  `has_active_run_for_child`) starts and continues the runs behind the `Agent`
  tool and every conversation turn (`principal::child_turns::PeerChildTurns`).
- `agents::subagent_executor::ExecutionConfig` carries what one run needs:
  time limit, model, slug, title, role body (`role_prompt`), `force_compact`,
  `conversation` with `conversation_channel`, and `acting_for`.
- `agents::run_limits::AgentRunLimits`: see
  [agent run admission](#agent-run-admission-adr-067).

---

## Module: `providers`

`peko_providers` provides three API adapters: `OpenAiAdapter`,
`OpenAiResponsesAdapter`, and `AnthropicAdapter`. The factory selects by
`ModelConfig.api_format`; endpoint vendors do not require separate implementations.

`AnthropicAdapter` applies `ChatOptions.cache_retention` to the system block,
last tool, and last message's trailing text. A plain-text tail becomes a single
text-block array when caching is enabled so it can carry `cache_control`;
disabled caching retains the string shortcut. Provider cache-hit behavior is
observed through usage, not guaranteed by emitting a marker.

```rust
impl ModelConfig {
    pub fn new(id: impl Into<String>, api_format: ApiFormat,
               base_url: impl Into<String>, model_id: impl Into<String>) -> Self;
    pub fn validate(&self) -> anyhow::Result<()>;
}
```

`new` leaves limits, capabilities, pricing, and compatibility hints unset.
`validate` checks required settings, HTTP(S) URL, nonzero limits, headers, and
note length before add flows write credentials. Credentials remain vault references.

`OpenAiCompatibleAdapter::new(name, base_url)` builds an adapter for any
OpenAI-compatible endpoint.

The CLI and IPC add surfaces accept explicit endpoint/model settings. IPC
`ModelAddArgs` adds optional limits, headers, spec, compat, and note. Legacy
`custom` is accepted without effect; legacy `template` produces a migration
error. `ModelTemplates` remains a compatibility endpoint returning empty
`presets`. Existing catalog entries and their credential references still load.

`Validator::list_models(config, key)` (`peko-providers`) returns the chat
models an endpoint lists (`GET /models`, `GET /v1/models` for Anthropic
Messages) as `discovery::DiscoveredModel`s, in its order, without embedding,
speech, image or moderation models, each with the `reported` facts its list
gives. `peko_providers::discovery` reads those facts from any list shape by
field name (`parse_list`), and suggests the rest from models.dev
(`Suggestions::parse` / `suggest` / `apply`, `suggestions(source)` with a
six-hour per-process cache, `add_suggestions`, `suggestions_source()` from
`PEKO_MODEL_SUGGESTIONS`). `peko model add` and IPC `ModelDiscover` use it;
`chatgpt::PlanModel::details` carries the same for a ChatGPT plan.

`peko_providers::provider_list` (ADR-132) is the list of providers Peko
names: `bundled()`, `find(id)`, `at_base_url(url)`, `search(query,
Option<&Suggestions>)` (bundled matches, then models.dev entries with a base
URL from `Suggestions::listed_providers`), `parse(text)` for the TOML, and
`read_balance(config, key)` / `balance_from(source, body)` for an entry's
`BalanceSource`. `peko_providers::limits` keeps the rate limits successful
replies report (`read`, `note`, `last`, `key`; `HttpClient::with_limits_key`
turns it on for a provider's client, `validator::limits_key(config)` names a
configured model's key).

`peko_quota::usage` (ADR-141) is the usage record's seam: a `QuotaMeter`
given a `UsageSink` (`set_usage_sink`) hands it each charged call
(`record_call(UsageCall { model, usage, cost_usd, acting_for })`;
`usage::record_once` once per distinct meter of a stack), and
`UsageAttribution::with(record, fut)` / `current()` carry the run's
acting-for record (opaque JSON) to the charge point, like `QuotaScope`
(not across `tokio::spawn`). `ProviderView::catalog_id()` names the catalog
entry a provider was built from (`None` after `Provider::with_model_id`).
`peko_core::usage` writes the record (`UsageLog`, one per runtime, reached
through `PrincipalManager::usage_log`) and `usage::report` sums it
(`Query::parse`, `report`, `UsageRow`).

`peko_provider_api::ThinkingEffort` serializes as its lowercase wire name
(`none`, `low`, `medium`, `high`, `xhigh`, `max`, `adaptive`;
`as_wire` / `from_wire`, `LEVELS` the five a model can be set to).
`ModelConfig` has `effort: Option<ThinkingEffort>`,
`effort_levels: Vec<ThinkingEffort>` and `validate_effort()`;
`ProviderRuntimeOptions` has `thinking_effort` and `max_output_tokens`,
read through `Provider::thinking_effort()` / `max_output_tokens()` and the
`ProviderView` methods of the same names (defaulting to `None`).

---

## Module: `tools::installation`

The installation manifest declares every built-in name, primary scope, and
phase. Explicit runtime, daemon, workspace, principal-service, and run-binding
functions compose tools from their dependencies. ToolCatalog owns registration
and lookup; there is no separate configurable tool factory or disabled-tool list.

---

## Compaction pages as an archive (ADR-051)

Pages are a pure read model over the stitched event log.

| Component | Module | Purpose |
|-----------|--------|---------|
| `peko_session::pages` (`list_pages`, `read_page`, `search_pages`, `is_compaction_boundary`, `READ_PAGE_MAX_TOKENS`) | `peko_session::pages` | Logical compaction-page read model: segmentation at compaction boundaries, Read-style windowed transcript rendering with a hard per-call token cap, substring search across pages. Page numbers count from the session's first page, pruned ones included; `SearchHit.line` is `read_page`'s `offset` |
| `SessionPage` / `SearchHit` (`pages::SearchHit`) | `peko_session::pages` | Page catalog entry + page-tagged search hit DTOs (serializable) |
| `Session::{list_pages, read_page, search_pages}` | `peko_session::unified` | Thin wrappers: `load_events` + delegate to the pure `pages` functions |
| `SessionRuntime::{list_pages, read_page, search_pages}` | `tools::builtin::session` | Session tool port: page catalog / windowed page render / page search. Production adapter resolves + ownership-gates (same read gate as `get_history`), then delegates to `peko_session::pages` |
| `SessionTool` actions `list_pages` / `read_page` / `search_pages` | `tools::builtin::session::tool` | Agent-facing page retrieval, subject to session ownership checks |
| `pages::render_page_catalog` | `peko_session::pages` | `<archived-pages>` footer renderer shared by the live + resume paths (derived, never stored) |
| `compaction_summary_message(events, boundary_idx)` | `peko_session::message_conversion` | The summary message for a compaction boundary; takes the full event list so the footer can list the pages |
| `COMPACTION_SUMMARY_PREFIX` | `peko_session::message_conversion` | Shared `"[Conversation Summary"` prefix for both summary construction sites + the driver's summary-message locator |
| `SessionCore`/`SessionView::archived_pages_footer` (defaulted) | `peko_session::session_core` | Live-path footer source: the compaction driver calls it right after `record_compaction` and appends the result to the installed summary message |
| `CompactionDriver::with_force_compact` / `force_compact_once` | `peko_engine::compaction_driver` | Run-scoped forced compaction: consumed on the first `check_and_compact`, fires with `CompactionPhase::StandaloneTurn`, bypassing the threshold, the cooldown and the stop after useless summaries |
| `AgenticLoop::with_force_compact` / `Agent::with_force_compact` / `ExecutionConfig.force_compact` | `peko_engine::agentic_loop`, `agents::agent`, `agents::subagent_executor` | Carrier chain for the compact action's force flag (config → run closure → child `Agent` → loop → driver) |
| `ExecutionConfig.{conversation, conversation_channel}` / `AgentConfig.conversation_channel` / `Agent::with_conversation_channel` / `AgentView::conversation_channel` / `TurnPromptContext.conversation_channel` | `agents::subagent_executor`, `agents::agent_config`, `agents::agent`, `peko_engine::agent_view`, `peko_engine::prompt::context` | Conversation mode for peer-ingress turns: skips the subagent wrapper, loads prior session history, and renders the peer's DM channel into the `{{session_context}}` prompt section |
| `SubagentExecutor::compact_and_execute` / `SubagentRuntime::compact_and_execute` | `agents::subagent_executor`, `tools::builtin::messaging` | `Agent` `action:"compact"` — starts a continuation run that force-compacts first, then processes the prompt; guard stack is `resume_preflight` with `AttachKind::Compact` (no spawned-only gate) |
| `SubagentRuntime::{session_path, spawn_cost_estimate_usd}` / `SubagentExecutor::projected_call_cost` | `tools::builtin::messaging`, `agents::subagent_executor` | A session's `sess:/` path for results and receipts; the projected cost of a run's first call on the model it picks, for the `cost_per_call_max` gate and the spawn audit row |

## The tiered system prompt (ADR-052)

| Component | Module | Purpose |
|-----------|--------|---------|
| `ExecutionConfig.role_prompt` | `agents::subagent_executor` | D3: the resolved role Markdown body (`SpawnRequest.subagent_config.body`) threaded config → run closure → `execute_subagent_task`, where it replaces the child `AgentConfig.prompt` (spawn + resume) |
| `RuntimeContextState` (D2 notice semantics) | `peko_engine::prompt::renderer` | `take_changed` decorates re-injections with an `_Updated — replaces the previous "…" section._` notice and retracts a newly-empty section once with `_The "…" section no longer applies._`; `CurrentTime` exempt |
| `WorkspaceIdentityPromptHandler` / `IDENTITY_HOOK_PRIORITY` | `principal::identity_prompt` | D4: renders `[identity]` + `[intent]` from `<workspace>/peko.toml` into the `identity` prompt section; cached on the file's `(path, mtime, len)`; registered next to the roles and skills catalog handlers |
| `WorkspaceRolesPromptHandler` / `WorkspaceSkillsPromptHandler` | `extensions::role::adapter`, `extensions::skill::prompt` | The roles and skills catalogs, cached on per-file `(relative_path, mtime, len)` fingerprints, so an edited file is picked up; skills also key by workspace (ADR-076) |
| `SelfPositionSessionContextHandler` | `principal::child_turns` | D5: renders the agent's own session slug path + role line into `{{session_context}}`, aggregated above the peers list (priority 110 vs 100) (crate-internal) |
| `PrincipalRoutingConfig.peer_agent` / `principal::agent_prompt::resolve_agent_prompt` | `principal::config`, `principal::agent_prompt` | D3: the role conversation turns run when their binding names none (ADR-087): a workspace role file (`roles/<name>.md` / `roles/<name>/ROLE.md`) |
| `discover_project_instructions` / `PROJECT_INSTRUCTIONS_MAX_BYTES` | `peko_engine::prompt::memory` | D5 (T2): walk up from the run's focus directory to the nearest `AGENTS.md` — no workspace cap; stops after a `.git`-owning directory or at the filesystem root; non-empty only; 32 KiB cap with notice |
| `TurnPromptContext.project_instructions` / `AgenticLoop::build_turn_context` `focus_dir` param | `peko_engine::prompt::context`, `peko_engine::agentic_loop` | D5 (T2): the loop tracks the last directory a path-bearing tool call touched (per-run state) and the context carries the discovered `(path-label, content)` |
| `SectionSlot::ProjectContext` ("project instructions" tail section) | `peko_engine::prompt::renderer` | D5 (T2): renders `## Project instructions (<path>)` + environment-provided provenance note; full D2 update/retraction semantics (rides once, update notice on project/file change, retracts when leaving all AGENTS.md scopes) |
| `ToolFunnel::render_prompt_sections` | `peko_engine::tooling` (impl: `tools::runtime`) | `PromptSections` aggregating built-in providers and the turn's `BeforeTurn` sections (ADR-143 D7), except ones named `kb_scope` or `project_scope`; retains empty custom sections for retraction |
| `RuntimeContextState` custom-section map + `take_changed_custom` | `peko_engine::prompt::renderer` | D6: change tracker for sections under a name of their own (a `BeforeTurn` hook's `section`); same notices as the fixed slots, labelled with the section name. `render_runtime_context` renders them sorted, for a byte-stable order |

## A channel wake while a run is active

A channel wake that meets the run-active guard is not dropped. A post with an
author gets a turn of its own once the active run ends; one without an author is
queued as steering in the bound session's daemon-shared inbox, and what the run
never took in starts a successor turn. See the module docs of
`daemon::channel_binding`.

| Component | Module | Purpose |
|-----------|--------|---------|
| `ownership::is_run_active_error` | `session::ownership` | anyhow-chain matcher for the `err_run_active` wording — lets the channel responder distinguish the run-active collision from generic failures (log-only skip) |
| `SubagentExecutor::inbox_registry` | `agents::subagent_executor` | Accessor for the daemon-shared `InboxRegistry` bound via `with_inbox_registry` (the steering push target) |
| `SubagentExecutor::has_active_run_for_child` | `agents::subagent_executor` | The `resume_preflight` run-active registry check as a probe, keyed by the same canonical child session id (the collision watcher's poll) |

## `via` on posts

`ChannelEvent::Posted` carries an optional `via`: the posting agent's session
slug path within the author's principal (attribution only; see
[Data model](DATA_MODEL.md) §5¾.2½).

| Component | Module | Purpose |
|-----------|--------|---------|
| `ChannelEvent::Posted::via` | `peko_protocol::channel` | Optional `Option<String>` on the wire enum (`#[serde(default, skip_serializing_if = "Option::is_none")]`) — old lines and mixed-version peers deserialize to `None`; `None` emits nothing on the wire |
| `PostMsg::via` + `PostMsg::with_via` | `peko_channel::port` | Builder-stamped attribution propagated verbatim onto the persisted `Posted` event (`ChannelStore::post_attributed_with_event`); `root()`/`reply()` default to `None` |

## The channel-activity digest

A prompt-section provider renders unread channel activity into the
`{{session_context}}` tail section, backed by per-session read positions
(see [Data model](DATA_MODEL.md) §5¾.1).

| Component | Module | Purpose |
|-----------|--------|---------|
| `ChannelReadMarks` | `peko_channel::read_marks` | `HashMap<session-id, TaskId>` persisted at `<channel_dir>/read_marks.json`; `path_in`/`load` (missing ⇒ empty)/atomic `save` (tmp + fsync + rename), mirroring `cursors.rs`. Re-exported as `peko_channel::ChannelReadMarks` |
| `ChannelPort::read_mark` / `advance_read_mark` | `peko_channel::port` | Async, defaulted to `Ok(None)` / `Ok(())` so `NoopChannelPort` and in-memory test ports compile unchanged; store-backed impls override (defaulted) |
| `ChannelStore::read_mark` / `advance_read_mark` (+ `channel_dir_for_marks`) | `peko_channel::store` | Inherent methods on the JSONL store; trait-impl overrides delegate to them. `advance_read_mark` is **monotonic** for numeric line ids — a backward page never rewinds the digest position. Dir resolution probes Runtime then Shared |
| `TunnelChannelPort::read_mark` / `advance_read_mark` | `core::tunnel::tunnel_channel_port` | Delegates to the wrapped local store (local-persistence concern; no cross-runtime fan-out) |
| `ChannelDigestSessionContextHandler` / `CHANNEL_DIGEST_HOOK_PRIORITY` | `principal::channel_digest` | Renders `channel activity since you last read:` — per bound channel (the binding record, or the session's own channel stamp; kind from `meta.json`) a `N new message(s)` header with ≤5 previews (`[via <path>]` else `[<author>]`), an overflow line, and a 2 KiB whole-line cap. First observation adopts the tip and renders nothing; the mark then advances to the max line observed. Priority 90, after the self-position and peer lines (crate-internal) |
| `ChannelReadTool::execute_with_context` mark advance | `tools::builtin::channel::channel_read` | On a successful, non-empty page with `ctx.session_id` set, advances the session's read mark to the newest returned line id (best-effort; a persistence failure never fails the read) |

## Origin-signed channel messages (ADR-058)

Every cross-runtime channel envelope carries two compact JWS over the same
payload, with `iat` / `exp`: the sending runtime's, and the author principal's
under its own `did:key` key.

| Component | Module | Purpose |
|-----------|--------|---------|
| `Vault::{set_principal_identity_private_key, get_principal_identity_private_key, delete_principal_identity_private_key}` | `common::vault` | Typed adapters for per-principal ed25519 seeds under the dedicated `principal-identity` namespace (isolated from the runtime key's `identity` first-match reconstruction scan) |
| `PrincipalManager::with_identity_vault` + `identity_vault` field | `principal::manager` | The daemon hands over its open vault; without it the runtime vault is loaded. Genesis mints a per-principal ed25519 keypair, DID = `did:key` of that key, seed custodied in the vault as `{did}#keys-1`. |
| `jws_sign` / `jws_verify` | `tunnel::tunnel_channel_signature` | Compact JWS (EdDSA, embedded payload, header `{"alg":"EdDSA","typ":"JWS"}`) primitives — byte-interop with the hub's `jose` |
| `ChannelEventPayload` / `ChannelInvitePayload` (+ `CHANNEL_EVENT_PAYLOAD_VERSION` / `CHANNEL_INVITE_PAYLOAD_VERSION`) | `tunnel::tunnel_channel_signature` | The signed payloads (`v`, envelope fields, `event_b64u` / `initial_members_b64u`, `iat`, `exp`) |
| `sign_channel_event` / `sign_channel_invite` | `tunnel::tunnel_channel_signature` | `(runtime_key, author_key: Option<&SigningKey>, fields, iat, exp) -> (String, String)` — both JWS embed the SAME payload segment (D2 binding) |
| `verify_channel_event` / `verify_channel_invite` | `tunnel::tunnel_channel_signature` | `(runtime_key, compact) -> Result<(Payload, payload_segment)>`; checks the version tag and the freshness window (`exp + 30s` leeway, `iat ≤ now + 60s`) |
| `verify_author_signature` | `tunnel::tunnel_channel_signature` | Derives the author key from the `did:key` DID, verifies the JWS, and requires the author's payload segment to be byte-identical to the runtime signature's |
| `PrincipalSigningKeys` / `NoPrincipalKeys`; `CrossRuntimeChannelCtx::principal_keys` | `tunnel::cross_runtime_channel` | Async trait resolving a local principal's `did:key` + vault-backed author signing key for outbound fan-out; `NoPrincipalKeys` = runtime-vouched fallback |
| `TunnelMessage::TunnelChannelEvent::author_signature` / `TunnelChannelInvite::author_signature` (`authorSignature`) | `tunnel::protocol` | Compact JWS by the author principal's key over the same payload segment as `signature`; empty on the legacy runtime-vouched path |
| `TunnelChannelPort::is_remote_member` | `tunnel::tunnel_channel_port` | Delegate to `ChannelStore::is_remote_member`; the dispatcher gates `did:key`-authored events on it (membership claims are signature-backed) |
| Inbound `TunnelChannelEvent` / `TunnelChannelInvite` handlers | `tunnel::dispatcher` | Verify the runtime JWS + payload/envelope field consistency, then the D2 author gate: `did:key` authors need a valid author signature + remote membership (events) or `creator_did == source_principal_did` (invites); non-`did:key` authors stay runtime-vouched |
| `VaultPrincipalSigningKeys` | `daemon::state` | Production `PrincipalSigningKeys` impl: DID lookup via `PrincipalManager`, key load from the vault's `principal-identity` namespace, per-DID cache (crate-internal) |

## `ExecuteTool` over IPC (ADR-061 phase 1)

Synchronous, attributed tool execution for external workflow processes: the
daemon resolves the principal from `session_key` (never from the wire, and
refuses what it cannot resolve) and executes through the tool funnel. Wire
shape: [Data model](DATA_MODEL.md) §13½.

| Component | Module | Purpose |
|-----------|--------|---------|
| `RequestPacket::ExecuteTool` (`execute_tool`) | `ipc::packet` | `{request_id, tool_name, params, session_key, workspace, run_token?}` |
| `ResponsePacket::ToolExecuted` (`tool_executed`) | `ipc::packet` | `{request_id, content, result, success, truncated}` — the funnel's `(display, json, success)` triplet + datagram-budget truncation flag |
| `DaemonClient::execute_tool` | `ipc::client` | Single request/response call |
| `ToolRuntime::execute_tool_full_with_workspace` | `engine::tool_runtime` | Returns the triplet; takes the session id, principal, stamp (`acting_for`) and `parent` the handler resolved |
| `peko_workflow` Python SDK (`tools.call`) | `sdks/python/peko_workflow` | Stdlib-only unix-socket client for workflow processes |

## `ModelCall` and `ModelSpec.decisions` (ADR-061 phase 2a)

One-shot, sessionless inference as a built-in tool (completion + judgment
modes), metered against the calling principal. Wire shapes:
[Data model](DATA_MODEL.md) §13¾.

| Component | Module | Purpose |
|-----------|--------|---------|
| `ModelCallTool` / `MODEL_CALL_TOOL_NAME` | `tools::builtin::model_call` | The `ModelCall` built-in; holds `Weak<PrincipalManager>` for server-side meter + default-model resolution |
| `ModelSpec.decisions` | `peko_providers::spec` | Judgment-class opt-in flag (serde-default `false`, hand-edit `models.toml`); mirrored onto IPC `packet::ModelSpec` + the `ModelList` projection |
| `LlmResolver::resolve_api_key` | `peko_providers::resolver` | Credential resolution for judgment mode — same chain `build_provider` uses |
| `Provider::chat_response_with_options` | `peko_providers::core` | One-shot chat completion with caller-owned `ChatOptions` and `tools: None` on the wire |
| `compute_cost_usd` | `peko_engine::stacked_metered_provider` (re-exported `peko_engine`) | Shared PricingHint → USD formula for the tool's post-call charge |
| `compute_usage_cost_usd` | `peko_engine::stacked_metered_provider` (re-exported `peko_engine`) | Cost of a finished call from its `TokenUsage`: uncached input, cache reads, cache writes, output at their own rates; `compute_cost_usd` stays for projections |
| `PricingHint.cache_read_per_million` / `cache_write_per_million` | `peko_providers::spec` | Optional cache prices; unset falls back to `input_per_million`. Mirrored on IPC `ModelPricingHint` and the `ModelList` projection |

## `Workflow` and run tokens (ADR-061 phase 2b)

Agent-authored Python workflows (`<workspace>/workflows/*.py`) run as
subprocesses with PEKO identity env injected; callbacks authenticate with a
per-spawn run token. Spawned, resumed, conversation and delegated turns all keep
the calling principal (`SubagentExecutor::with_principal_name`), which
`Workflow` resolves. Wire shapes: [Data model](DATA_MODEL.md) §13½ and §13⅞.

| Component | Module | Purpose |
|-----------|--------|---------|
| `WorkflowTool` / `WORKFLOW_TOOL_NAME` / `MAX_WORKFLOW_DEPTH` | `tools::builtin::workflow` | The `Workflow` built-in; `Weak<PrincipalManager>` + `Arc<RunTokenRegistry>` handles |
| `WorkspaceWorkflowsPromptHandler` / `WORKFLOW_CATALOG_HOOK_PRIORITY` | `tools::builtin::workflow` | Per-turn `workflows` catalog section (renderer `SectionSlot::Workflows`) |
| `RunTokenRegistry` / `RunTokenEntry` | `ipc::run_tokens` | In-memory `PEKO_RUN_TOKEN` mint/verify with TTL + lazy expiry sweep. `RunTokenEntry` carries the stamp, the parent call, the `tools` a hook's token is narrowed to, and `caller_session_id`, the tree node the `Workflow` ran from; the `ExecuteTool` handler threads it into `ToolContext.session_id` on validated calls so tree-relative tools classify the workflow caller as that node |
| `CallerAwareSessionTool` (`for_daemon` / `for_agent`) | `tools::builtin::session::caller_aware` | `Session` builtin with per-call caller resolution: daemon mode resolves store/meter/inbox per call from `ToolContext` + `PrincipalManager`; agent mode overrides the shared cell when `ctx.session_id` is present, delegates unchanged when absent |
| `SessionManagerRuntime::with_current_session` (+ `Clone`) | `session::session_runtime_impl` | Shallow clone with a fresh per-call caller cell |
| `SpawnRequest.parent_session_id` | `tools::builtin::async_control` | Per-call parent-session stamp, filled by `AsyncTool` from `ToolContext.session_id`; `AsyncExecutorRuntime::spawn` stamps `parent_session_key` from it first (session-key cell is fallback-only for ctx-less dispatches) |
| `RequestPacket::ExecuteTool.run_token` | `ipc::packet` | Optional; validated + session-matched server-side, fail-closed |
| `DaemonClient::execute_tool_with_token` | `ipc::client` | `execute_tool` with a `run_token` |

## Async task delivery (ADR-063)

A task belongs to one principal, runs under a concurrency bound, and wakes an
idle session when it completes.

| Component | Module | Purpose |
|-----------|--------|---------|
| `AsyncToolConfig.principal_id` / `.deliver_completion` | `async_exec::executor::types` | Required `PrincipalId` owner (defaults to `PrincipalId::system()`, visible to no principal); `AsyncExecutorRuntime` shows a task only to its owner; `deliver_completion: false` suppresses the inbox push until `enable_completion_delivery` flips it (router detach). |
| `AsyncToolConfig.compartment`; `AsyncRuntime::{lookup, list, cancel, wait_for_completion}(.., caller: &ActingFor)` | `async_exec::executor::types`, `tools::builtin::async_control` | The compartment a task was started in (default `Detached`: owner runs alone); a task `caller.may_reach` refuses reads as missing (ADR-078) |
| `wake::{install_completion_wake_handler, uninstall_completion_wake_handler, notify_completion_wake, CompletionWakeNotice, CompletionWakeHandler, WAKE_TURN_MARKER}` | `async_exec::executor::wake` | Process-global idle-session wake hook; daemon handler in `daemon::completion_wake` drives the successor turn |
| `executor::DEFAULT_MAX_CONCURRENT_TASKS_PER_EXECUTOR` | `async_exec::executor` | Default task concurrency bound (8) |
| `AsyncExecutor::enable_completion_delivery` | `async_exec::executor` | Detach-time delivery flip |
| `AsyncInboxLike::drain_steering` | `peko_session::async_inbox` | Defaulted trait method; `SessionInbox` overrides atomically, so a post-run drain leaves completions |
| `AsyncTaskTransport::deliver_on_completion` | `framework::transport::async_transport` | Defaulted; `LocalAsyncTransport` delegates to the executor |

## Scheduled messages

A message the local user wrote now and the engine sends later, as the
request the user would have sent then. Not a cron job: a cron job is the
peko's own, runs a turn for it, and is listed and changed by it; a
scheduled message is the user's words, which the peko first sees when
they arrive.

IPC (`internal`; the engine's own computer only, `[forbidden]`
otherwise — not a JWT caller, not an `owner` key):

- `scheduled_add { target, text, deliver_at, attachments?, model?,
  reply_to? }` → `scheduled_saved { message }`. `target` is
  `ScheduledTarget`: `{kind: "peko", name}` or `{kind: "channel",
  channel}`. Refused: an unknown peko (`[not_found]`), an invalid channel
  id, no text and no file, a time not in the future, a file that is not
  an absolute path to a file, a hundred already waiting (`[invalid]`).
- `scheduled_list` → `scheduled_list_result { messages }`, soonest first.
- `scheduled_update { id, text?, deliver_at? }` → `scheduled_saved`.
  What is left out stays; a new time clears `error`.
- `scheduled_cancel { id }`, `scheduled_send_now { id }` → `done`.
  `[not_found]` when the message was sent or removed in the meantime.

Every request is answered with one packet; a refusal is an `error`.

`daemon::scheduled`: `ScheduledStore` (the file, see
[Data model](DATA_MODEL.md)) and `start`, the task that takes each due message
out of the store and dispatches `principal_send_stream` (a peko) or
`channel_post` (a channel) as `CallerContext::local()` with a sink that
keeps only whether the send went through. A peko send counts as sent
once its message is posted to the conversation
(`ipc::handlers::SEND_ACCEPTED`, set by `run_principal_send` after the
ingress posted, queued or parked it); a channel post once
`channel_posted` comes back. Anything else puts the message back with
the reason as `error`.

## Actor identity (ADR-073, ADR-081)

- `ChannelPort::{register_actor, resolve_actor, known_actors, actor_info, participants}`
  expose optional local and Hub IDs, name, kind, and registration state (ADR-077).
  At least one ID is present. Hub-only remote actors have `local_id: null` and a
  canonical `kind:hub:<id>` address; hosted actors use `kind:local:<id>`.
  `ActorInfo::from_subject` preserves explicit Hub scope, and `subject()` returns
  a local storage subject or a scoped Hub subject as appropriate.
  `resolve_actor` accepts explicit `kind:local:<id>` or `kind:hub:<UUID>` references.
  Signing DIDs and immutable actor keys remain internal.
- `ChannelStore::reconcile_actor_locality` reconciles old proxy records against a
  complete hosted-principal inventory at daemon startup, retaining history.
- `ChannelPort::unhost_principal` drops the local ID of a removed registered
  principal, retaining a Hub-only contact and internal historical aliases.
- `ChannelPort::{ensure_dm, binding_for}` and `dm_channel_id(a,b)` use immutable actor
  keys and independent principal-local session bindings. Membership includes humans.
- `ChannelPort::known_actors` is a runtime administration inventory, not the
  `Contacts` discovery surface.
- `Contacts (list/resolve)` supplies the caller's own profile, current channel
  participants, and explicitly learned principal profiles. Exact local IDs can
  learn hosted principals; unfamiliar Hub principals require a caller-specific
  directory lookup. User/visitor resolution stays within the caller's current
  channel participants. Arguments are strict per action and incomplete or
  local-only Hub directory identities are rejected before registration.
  `ChannelSend.to` accepts either actor alias or a channel ID. Results separate canonical `to` and actual `channel`.
  `ChannelRead.author` accepts either alias and results expose participant profiles.
- `AgentDirectory::{resolve_by_hub_id_as, resolve_by_handle_as}` resolves routing as
  the authenticated requesting principal. Receiver permissions remain authoritative.
- `SessionManager::bind_session_channel` writes only `channel_id`, clearing actor
  stamps.
- IPC `principal_register` takes `name` and `exposure` (`local_only`, `private`,
  `public`), returning `principal_registration_updated` with `local_id`, `hub_id`,
  and exposure. CLI: `peko register NAME [--public]`, `peko unregister NAME`.
- ADR-081 identity: `peko_subject::{ActorKey, ActorKeys, CanonicalKeys}` and
  `ActorRef::{canonical_address, qualified_for, localized_on, route_runtime}`;
  `ChannelPort::key_of` and `peko_channel::PortKeys` are the registry's single
  identity comparison. `peko_auth::ownership::check_permission(resource, action,
  caller, keys)` and `security::trust_for(owner, grants, keys, actor)` compare keys;
  `security::{actor_keys, shared_actor_keys}` build them. `CallerContext` has no
  Hub login: local and admin-key callers attribute as `user:local`.
- `tunnel::registration::{register_runtime, unregister_runtime, runtime_key,
  register_pop, local_user}`; CLI `peko runtime register|unregister`.
  `ChannelStore::{ensure_local_user, link_local_user, unlink_local_user,
  former_local_id}`. `PekoHubCredential` holds `url` and `tls`; `runtime_id` is set
  from the runtime identity by `load_pekohub_credential(path, runtime_did)`.
  `TunnelClient::new(credential, signing_key)` signs with the runtime identity key.
- `principal::contacts::{ContactBook, ContactRecord, LocalRoute}` is the principal's
  contact book; `PrincipalManager::{runtime_did, hub_id_of, with_runtime_did}`.
  IPC `principal_transfer` → `principal_owner_transferred`; CLI `peko transfer`.
- `registry::packaging::portable::{export_rule, import_rule, rewrite_config,
  rewrite_policy, rewrite_cron}`; `PrincipalPackager::with_portable(PortableExport)`;
  `PrincipalManifest.source_runtime`.
- `ChannelStore::replace_peer_route` and `ChannelOutbox::retarget` follow a moved
  registered principal in any channel without changing its conversation or pending
  message IDs; `TunnelChannelPort::follow_link` accepts its traffic from the runtime
  the directory confirms. Tunnel `principal_unlinked` takes a local copy offline.
- Hub records an online principal's owner (ADR-081 D4): `TunnelDispatcher::transfer_online`
  sends `principal_transfer` and waits for `principal_owner_changed` /
  `principal_transfer_rejected`; an unsolicited `principal_owner_changed` sets the
  config owner to Hub's record and re-announces. `TunnelChannelPort::has_online_local_member`
  gates inbound channel traffic to the linked copy.
