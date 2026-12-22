# Public API Surface Documentation

> Current actor addressing and conversation binding are defined in ADR-073 and
> the ADR-073 section below. Earlier sprint records describe retired contracts:
> DIDs are signing credentials, actor references use local/Hub IDs, and sessions
> bind only to channels.

> **Version:** 0.1.0 (Post-ADR-017, Post-Issue-021)  
> **Last Updated:** 2026-07-10  

This document defines the public API surface for Peko, including the new Unified Extension Architecture (ADR-017) APIs.

---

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
  `docs/reference/DATA_MODEL.md` §13⅞.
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
- ADR-146: `NetworkConfig` gains `visitors`, `visitor_hosts`,
  `visitor_proxies`, `visitor_new_per_hour`, `visitor_messages_per_minute`;
  `security::matrix::Column` gains `origins`, `greeting`, `budget_all`,
  `new_visitors` (with `check_origin`, `WEB_SETTINGS`, `DEFAULT_BUDGET_ALL`,
  `DEFAULT_WEB_VISITOR_BUDGET`, `DEFAULT_NEW_VISITORS`);
  `principal::web_visitors` (`Site`, `Limit`, `is_web_visitor`,
  `website_view`); `usage::budget::ALL_VISITORS`;
  `tunnel::client::DEGRADED_RETRY`.
- `peko_core::common::types::config::NetworkConfig` is now `{ http,
  http_hosts }`; the never-read `port`, `tls_*`, `cors_origins`,
  `request_timeout_seconds`, `max_body_size_mb` are deleted.
- `peko_auth::types::ApiKeyScope::Owner`;
  `CallerContext::{is_terminal, is_owner_key, api_key_id}`.
  `CallerContext::is_local` is now true for an `owner` key too; key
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

## A peko's browser (ADR-119)

- `peko_core::browser`: `BrowserDesk` (`found`, `start_install`,
  `install_state`, `peko`, `start`, `stop`, `ask_owner`, `view`, `control`,
  `frame`, `input`, `navigate`, `tidy`), `PekoBrowser` (`peko_may_act`,
  `remember_typed`, `scrub`, `handoff`, `controller`), `Handoff`,
  `ControlChange`, `InstallState`, `install_browser_desk`, `browser_desk`,
  `write_frame_file`; constants `BROWSER_TOOL_NAME`, `IDLE_STOP`,
  `VIEWER_GONE`, `HANDOFF_TTL_HOURS`.
- `browser::engine`: `Browser` (`launch`, `tabs`, `open`, `read`, `click`,
  `type_text`, `press`, `screenshot`, `after`, `input`, `frame`,
  `end_watch`), `Transport` (`Pipe` / `Port`), `TabInfo`, `Snapshot`,
  `Frame`, `MAX_FRAME_BASE64`, `MAX_TABS`.
- `browser::cdp`: `Cdp` (`call`, `subscribe`), `over_pipe`,
  `over_websocket`. `browser::install`: `find`, `installed`, `downloaded`,
  `download`, `BROWSER_PATH_ENV`.
- `browser::verbs::handle(desk, principal, viewer, verb, args)`: the one
  table of what a viewer asks (`state`, `frame`, `control`, `input`,
  `open`, `stop`), behind IPC, device verbs and the tunnel.
- Built-in `Browser` (`tools::builtin::BrowserTool`), owner-only.
- IPC `RequestPacket::{Browser, ChannelPekoBrowser}` →
  `ResponsePacket::BrowserResult`; `DaemonClient::browser`. CLI `peko
  browser status|install|stop`.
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
  `HttpClient::build_request` is now `async`.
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
DirectWith, DEFAULT_DIRECT_LISTEN}` and the new `NetworkConfig` fields;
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
minutes for devices that connect later). Removed: `tunnel_device_pair`, `tunnel_device_paired`,
`tunnel_device_removed`, `runtime_vouch`, and `vouches` in `runtime_keys`.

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
resets; `principal::policy_gate::decide_account_claim`). Removed:
`device_pair_start`, `computer_list`, `computer_decide`. These requests
are no longer filed on peko chats. `channel_mark_read { channel, msg_id |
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
turns each post's `annotations`; `Channel` gains `sit` and `conversations`.
IPC, local callers only and only for a conversation the person is a member
of: `channel_annotations { channel_id }` →
`channel_annotations_result { channel, rev, annotations }`;
`channel_annotate { channel_id, on?, label?, text?, remove?, id? }` →
`channel_annotated { channel, rev, annotation?, removed? }`;
`channel_sit_in { channel_id }` and
`channel_sit_in_set { channel_id, principal?, on, brief? }` →
`channel_sit_in_result { channel, peko?: { local_id, name }, on, brief }`.
`channel_read_state_result` rows gain `annotations_rev` (omitted at 0) and
`sit_in: { peko: { local_id, name }, on }` (omitted when none), which is how
a client that already polls read state learns either changed.
`principal_send` and `principal_send_stream` gain
`about: { channel_id, msg_id? }` (`peko_protocol::channel::About`,
re-exported as `ipc::packet::About`): only the owner's own message, a
conversation the owner is in and, with `msg_id`, a message this computer
holds; without `msg_id` it is about the conversation as a whole (§2b). The
turn reads it as an `<about>` block
(`principal::owner_conversations::about_note`). The post records it:
`ChannelEvent::Posted` gains optional `about` (`PostMsg::with_about`,
`ChannelEvent::about`), carried by `portable_post` and signed by a group
post's proof only when present; `PrincipalLogMessage` gains `about`. The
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
ADR-159 D1a retires `channel_admin`, the paired phone's `group_admin`,
and the CLI and tool admin actions before launch.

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
gains `chain` and `page_url`. `peko_channel::ChannelPort::rename_group`. IPC
`channel_rename { channel, name }` (`stable`, answered with `Done`);
`ChannelGroupSummary.home_here` is, for a group with a chain, whether its
owner is on this computer. The optional `signed` flag indicates a roster
chain. Only the owner can rename, transfer or issue invitation links.
`channel_group_register` supports invite-only groups. CLI
`peko channel rename <channel> <name>`. Removed in
0.17 (ADR-150 D9): `TunnelMessage::{TunnelGroupJoinRequest, GroupRoster}`,
`GroupJoinRequestPayload`, `verify_group_join_request`,
`GROUP_JOIN_REQUEST_VERSION`, `GroupInviteToken`,
`GROUP_INVITE_TOKEN_VERSION`, `AccountGroup.home_runtime`,
`PekoJoinRequest.home_runtime` (it gains `link_by` and `link_nonce`;
`ChannelStore::take_peko_join_request` takes a predicate, and
`peko_join_requests_for` lists a channel's; the runtime's predicate is
`TunnelChannelPort::chain_answers_join_request`),
`TunnelChannelPort::on_group_join_request`.

**Every shared group on its chain (ADR-150 §4.4).**
`tunnel::roster_chain`: `Held::Unchained { owner, owner_key }` and
`upgrade_chain_allowed` (rule 3 of `accept_roster_links`, the upgrade
rule; replace `Held::Legacy` and `legacy_chain_allowed`, which also took
the home); `accept_roster_links` no longer takes `from`.
`tunnel::tunnel_channel_port::group_roster`: `GroupChainCopy`,
`RosterArrival`, `NOT_SHAREABLE`, and on `TunnelChannelPort`
`share_chain`, `mint_chain`, `queue_peko_copies`, `decline_from_chain`,
`roster_envelope`; `on_group_roster` takes the frame's `request_id` and
returns what came of it; `chain_answers_join_request(roster, request,
peko)` is an associated function on the chain itself.
`TunnelHost::group_copy_from_chain` (a peko's copy of a group, made from
its chain). Outbox kind `roster` (`OutboxItem::Roster { channel }`).
`peko_channel`: `ChannelStore::{legacy_group_home, set_group_owner}`,
`MetaJson.owner` (`legacy_home` keeps an older `home` as read); removed:
`ChannelStore::{group_home, set_group_home}`, `GroupInfo.home`,
`GroupRosterView.home`, `MemberRemoval::Asked`, the `home_runtime`
parameter of `join_remote_person`; `person_groups` returns `(channel,
name)`. Removed from `core::tunnel`: `TunnelChannelPort::{is_home_here,
is_group_home, remove_here, removal_asked, sync_person_roster,
person_roster_envelope, on_person_roster, keep_offered_chain,
start_roster_with}`, `OutboxItem::PersonRoster`,
`DmChannelInviteBootstrap.person_owned`, the dispatcher's
`check_person_owned_group_invite`. IPC unchanged in shape:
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
gains `code` / `pinned_code`, `DevicesStatus` gains `code`.
IPC, local callers only: `identity_code { of }` → `identity_code_result
{ of, name?, code? }`; `device_list_result` gains `code`, its `security`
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
`peko_channel::ChannelStore` gains `mark_person_read`, `person_read`,
`person_has_read`, `person_channels`, `newest_post` and `subscribe_all`
(`StoreSignal`).

## The local user's DM with a peko on another runtime (ADR-090)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `TunnelChannelPort::open_hub_dm(hub_id, bearer) -> HubDm { channel, peer, created }` | `core::tunnel::tunnel_channel_port` | ✅ New | Resolve a remote peko by Hub ID (with the user's token for a private one), find-or-create the DM, and queue the user's invite; offline, returns a DM opened before |
| `human_dm_channel_id(principal_key, "user:hub:<account>")` | `core::tunnel` | ✅ New | The pair id both runtimes derive from the wire |
| `AgentDirectory::resolve_by_hub_id_for_user(hub_id, bearer)` | `core::tunnel::hub_directory` | ✅ New (defaulted) | Lookup as the local user: `Bearer` token for this request only; the default (and without a token) is the anonymous lookup |
| `ChannelStore::{ensure_human_dm, channel_name}` | `peko_channel::store` | ✅ New | The user's side of the DM (both members, no binding); a channel's display name |
| `TunnelHost::human_dm_post`, `AppState::human_dm_recipients` | `core::tunnel::host`, `daemon::state` | ✅ New | After a person's root post over the tunnel is applied, start the turn of each peko bound to that DM |
| `PrincipalManager::receive_channel_dm_post` | `principal::manager` | ✅ New | Ingress for a post already in the channel: drive the bound session's turn acting for the author (steering when a run is active, waits when parked), post the answer |
| `RequestPacket::ChannelOpenRemoteDm` / `ResponsePacket::ChannelRemoteDmOpened` | `ipc::packet` | ✅ New | `channel_open_remote_dm { hub_id, token? }` → `channel_remote_dm_opened { channel, peer, hub_id, name?, created }`; local callers only |
| `ChannelHost::tunnel_channel_port` | `ipc::handlers::channel` | ✅ New (defaulted) | The concrete port the open request needs; `None` refuses it |
| `ChannelStore::{remote_dm_account, remote_dms, append_synced_events, history_page, purge_remote_dms}`; `ensure_human_dm(…, account)` | `peko_channel::store` | ✅ New (ADR-091) | A remote DM's account; merge the host's posts by `msg_id`; page by `msg_id` cursors; delete other accounts' remote DMs |
| `TunnelChannelPort::{sync_history, history_older, belongs_to_another_account}`, `HistoryPage`, `HISTORY_PAGE_LIMIT` | `core::tunnel` | ✅ New (ADR-091) | Catch up from the host (stored); scroll-back (not stored); the read guard |
| `TunnelMessage::{TunnelChannelHistoryRequest, TunnelChannelHistory}`, `sign_history`, `verify_history_request`, `verify_history`, `ChannelHistoryRequestPayload`, `ChannelHistoryPayload` | `core::tunnel` | ✅ New (ADR-091) | The runtime-signed history request and page |
| `RequestPacket::ChannelHistoryOlder` / `ResponsePacket::ChannelHistoryPage`; `RuntimeUnregister.discard_unsent` | `ipc::packet` | ✅ New (ADR-091) | Scroll-back for the desktop; unregistering past undelivered messages |
| `registration::unregister_runtime(…, discard_unsent)` | `core::tunnel::registration` | ⚠️ Changed (ADR-091) | Refuses while remote-DM posts are unsent; deletes the person's remote DMs |
| `GroupInfo`, `ChannelStore::{may_manage_group, group_owner, creator_address}`, `ChannelPort::group_info` | `peko_channel` | Changed (ADR-159 D1a) | The owner manages group membership |
| `TunnelChannelPort::check_roster_change` | `core::tunnel` | ✅ New (ADR-092 D1) | Who may change a group's roster: by its chain, or (a group only on this computer) its owner |
| `TunnelMessage::{TunnelGroupInvitation, TunnelGroupJoin}`, `GroupInvitationPayload`, `GroupJoinPayload`, `verify_group_invitation`, `verify_group_join` | `core::tunnel` | ✅ New (ADR-092 D2) | A group's invitation to a person's account; their answer to the home |
| `TunnelChannelPort::{group_invitations, answer_group_invitation, person_groups}` | `core::tunnel` | ✅ New (ADR-092 D2) | The person's pending invitations, their answer, the groups they joined |
| `HistoryVisibility`; `ChannelStore::{history_visibility, set_history_visibility, joined_at, history_page_since}`; `ChannelPort::set_group_history`; `TunnelChannelPort::group_history_page` | `peko_channel`, `core::tunnel` | ✅ New (ADR-092 D3) | A group's history visibility and the pages its home serves to members |
| `GroupInvitation`; `ChannelStore::{save_invitation, invitations, take_invitation, purge_invitations, join_remote_person, person_groups}` | `peko_channel` | ✅ New (ADR-092 D2) | Pending invitations; the local user's copy of a group on another runtime |
| `RequestPacket::{ChannelInvitations, ChannelInvitationAnswer, ChannelPersonGroups}` / `ResponsePacket::{ChannelInvitationsResult, ChannelPersonGroupsResult}`, `PersonGroup` | `ipc::packet` | ✅ New (ADR-092 D2) | List and answer invitations; list joined groups. Local callers only |
| `HubGroup`, `GroupVisibility`, `InviteLink`; `ChannelStore::{hub_group, update_hub_group}`; `ChannelPort::{register_group, group_invite_link, revoke_group_links}`; `GroupInfo::{hub_id, visibility}`; `GroupInvitation::requested` | `peko_channel` | ✅ New (ADR-092 D5) | A group's PekoHub registration and invite links, kept at its home |
| `PekoJoinRequest`; `ChannelStore::{save_peko_join_request, take_peko_join_request, shared_by}`; `ChannelPort::join_group_as`; `TunnelChannelPort::join_group_as`; `TunnelMessage::TunnelGroupJoinRequest::source_hub_id`; `RequestPacket::ChannelGroupJoin::peko`; `AgentResolution::owner_handle` | `peko_channel`, `core::tunnel`, `ipc::packet` | ✅ New (ADR-098) | A peko joins a group by link for itself; the conversations two actors share; a directory answer's owner handle |
| `ChannelStore::{peko_dms, newest_msg_id, oldest_msg_id}`; `history_page` orders by `at`; `TunnelChannelPort::sync_history` serves peko-to-peko DMs | `peko_channel`, `core::tunnel` | ✅ New (ADR-095 D1–D3) | A DM has no host: a peko's copy catches up forward from the other peko's; a person's copy also fills back to the first post |
| `peko_channel::portable_post`; `ChannelPort::restore_dm_copy`; `PortableExport::dm_logs`; `registry::packaging::dm_restore::{restore_dms, DmRestore, DM_LOGS_DIR}` | `peko_channel`, `core::registry::packaging` | ✅ New (ADR-095 D4) | Snapshots carry DM posts; import recreates each DM at its pair id after the principal loads |
| `ActorInfo::dm_key`; `ChannelStore::{rekey_local_user_dms, forwarded}`; `ChannelPort::{rekey_local_user_dms, forwarded}`; `principal::dm_rekey::reconcile_local_user_dms` | `peko_channel`, `core::principal` | ✅ New (ADR-095 D7) | A registered runtime's person is keyed by their Hub account in DM pair ids; their DMs move on register and back on unregister, sessions following |
| `TunnelMessage::{TunnelAccountDmsRequest, TunnelAccountDms}`, `AccountDm`, `AccountPersonDm`, `AccountDmsRequestPayload`, `AccountDmsPayload`, `verify_account_dms_request`, `verify_account_dms`; `ChannelStore::local_user_dm_peers` | `core::tunnel`, `peko_channel` | ✅ New (ADR-095 D5) | A runtime learns its person's DMs from the account's other runtimes |
| `TunnelChannelPort::{open_person_dm, answer_dm_request}`, `PersonDm`, `DmRequestAnswer`, `person_dm_channel_id`; `TunnelMessage::{TunnelPersonDmInvite, TunnelDmRoute}`, `DmRoute`, `PersonDmInvitePayload`, `DmRoutePayload`, `verify_person_dm_invite`, `verify_dm_route`; `DmRequest`; `ChannelStore::{save_dm_request, dm_requests, take_dm_request, purge_dm_requests, blocked_people, block_decisions, merge_block_decisions, is_blocked, set_blocked, person_dms}`, `BlockDecision`; `DmBlock`; `security::floor::in_people_only` | `core::tunnel`, `peko_channel`, `core::security` | ✅ New (ADR-095 D6) | People DM people: message requests, route announcements, blocking; no run's file tools reach a DM between people |
| `RequestPacket::ChannelPekoDms` / `ResponsePacket::ChannelPekoDmsResult`, `PekoDmSummary`; `TunnelChannelPort::peko_dm_summaries`; `ChannelPeekResult.older_elsewhere`; `ChannelStore::{history_complete, mark_history_complete}` | `ipc::packet`, `peko_channel` | ✅ New (ADR-095 D1/D5) | List your DMs with pekos on other runtimes, including ones that followed you from your other computers (local callers only); a person's DM copy says when it reaches the first post |
| `RequestPacket::{ChannelOpenPersonDm, ChannelPersonDms, ChannelDmRequests, ChannelDmRequestAnswer, ChannelBlockPerson, ChannelBlocked}` / `ResponsePacket::{ChannelPersonDmOpened, ChannelPersonDmsResult, ChannelDmRequestsResult, ChannelBlockedPeople}`, `PersonDmSummary`; `TunnelChannelPort::person_dm_summaries` | `ipc::packet` | ✅ New (ADR-095 D6) | Open a DM with a person, list your DMs with people (and which still wait to be accepted), list and answer requests, block and unblock (local callers only) |
| `TunnelMessage::{TunnelGroupJoinRequest, GroupRegister, GroupRegistered, GroupRegisterRejected, GroupRoster, AccountGroupsRequest, AccountGroups, GroupLookupRequest, GroupLookup}`, `AccountGroup`, `GroupJoinRequestPayload`, `GroupInviteToken`, `verify_group_join_request` | `core::tunnel` | ✅ New (ADR-092 D4–D6) | Registering, rosters, an account's groups, looking a group up, and asking its home to join |
| `TunnelChannelPort::{join_group, sync_account_groups}`; `INVITE_LINK_DAYS`, `INVITE_LINK_MAX_DAYS` | `core::tunnel` | ✅ New (ADR-092 D4/D5) | Join by invite link; a person's groups follow them to a new device |
| `ResponsePacket::ChannelInfoResult::{people, created_at}`, `ChannelPerson`; `ChannelStore::adopt_created_at`; `GroupJoinPayload::name`, `GroupJoinRequestPayload::name`, `ChannelInvitePayload::created_at` | `ipc::packet`, `peko_channel`, `core::tunnel` | ✅ New (ADR-092 D4 fix) | Everyone in a channel by name; when a group began on every copy; the joiner's name signed into their request |
| `RequestPacket::{ChannelGroupJoin, ChannelGroupRegister, ChannelGroupLink}` / `ResponsePacket::{ChannelGroupJoined, ChannelGroupRegistered, ChannelGroupLinkResult}`; `ChannelInfoResult::group` (`ChannelGroupSummary`) | `ipc::packet` | ✅ New (ADR-092 D5) | Join by invite link (local callers); register and make links as the group's owner peko (its owner only); a group's home and registration |
| `TunnelDispatcher` invite handling | `core::tunnel::dispatcher` | ⚠️ Changed | Accepts an unsigned invite only as a Hub user's two-member DM (`creator = creator_did = source = user:hub:<account>`) |
| `ChannelEvent::Posted::model`; `PostMsg::{model, with_model}`; `ChannelCliRouter::handle_post_attached(…, model)`; `RequestPacket::ChannelPost::model` | `peko_protocol::channel`, `peko_channel`, `ipc::packet` | ✅ New (ADR-097 D2) | A post asks the receiving peko for a model; only the local user sets it |
| `TunnelHost::{human_dm_post(…, model), peko_models_for_owner}`; `AppState::owner_models`; `PrincipalManager::{receive_channel_dm_post(…, model), owner_model}` | `core::tunnel::host`, `daemon::state`, `principal::manager` | ⚠️ Changed / ✅ New (ADR-097) | The host applies a post's model for the owner and an enabled model; lists its enabled models to the peko's owner |
| `TunnelMessage::{TunnelPekoModelsRequest, TunnelPekoModels}`, `PekoModel`, `PekoModelsRequestPayload`, `PekoModelsPayload`, `verify_peko_models_request`, `verify_peko_models`; `TunnelChannelPort::{peko_models, verified_peko_models_request, answer_peko_models}` | `core::tunnel` | ✅ New (ADR-097 D1) | The owner's other computer asks a peko's host for its models |
| `RequestPacket::ChannelPekoModels` / `ResponsePacket::ChannelPekoModelsResult` | `ipc::packet` | ✅ New (ADR-097 D1) | The desktop's model picker for one of your pekos on another computer |
| `TunnelMessage::{TunnelPekoUsageRequest, TunnelPekoUsage}`, `PekoUsage`, `PekoUsageRequestPayload`, `PekoUsagePayload`, `verify_peko_usage_request`, `verify_peko_usage`; `TunnelChannelPort::{peko_usage, verified_peko_usage_request, answer_peko_usage}`; `TunnelHost::peko_usage_for_owner`; `AppState::owner_usage` | `core::tunnel`, `daemon::state` | ✅ New (ADR-154 D1) | The owner's other computer asks a peko's host what it has used this cycle; the host answers only the peko's owner. Read only |
| `RequestPacket::ChannelPekoUsage` (answered with `ResponsePacket::QuotaStatus`) | `ipc::packet` | ✅ New (ADR-154 D1) | The desktop's usage meter for one of your pekos on another computer |
| `TunnelMessage::{TunnelPekoApprovalsRequest, TunnelPekoApprovals, TunnelPekoApprovalDecide, TunnelPekoApprovalDecided}`, `PekoApproval`, `PekoApprovals{Request,}Payload`, `PekoApprovalDecide{,d}Payload`, `verify_peko_approvals{_request,}`, `verify_peko_approval_decide{,d}`; `TunnelChannelPort::{peko_approvals, decide_peko_approval}`; `TunnelHost::{peko_approvals_for_owner, decide_peko_approval_for_owner}`; `policy_gate::decide_request_via` | `core::tunnel`, `principal::policy_gate` | ✅ New (ADR-099) | The owner's other computer lists and decides a peko's approval requests on its host, only for the owner |
| `RequestPacket::{ChannelPekoApprovals, ChannelPekoApprovalDecide}` / `ResponsePacket::ChannelPekoApprovalsResult` (decisions answer `ApprovalDecided`) | `ipc::packet` | ✅ New (ADR-099 D3) | The desktop's Approve / Deny for one of your pekos on another computer |
| `ChannelHandler` caller registration | `ipc::handlers::channel` | ⚠️ Changed | Registers only an unknown caller; no longer drops the local user's Hub account on every request |

## A group a person owns (ADR-150 D1)

| Item | Where | Status | Notes |
|---|---|---|---|
| `RequestPacket::ChannelCreate.creator_name` | `ipc::packet` | ⚠️ Changed | Now `#[serde(default)]`: absent or empty creates the group as the calling local person (`caller.is_local()` only), who owns it with no peko in it. A name still means that peko |
| `RequestPacket::ChannelInvite.inviter_name` | `ipc::packet` | ⚠️ Changed | Now `#[serde(default)]`: absent or empty invites as the calling local person, when they own the group. `invitee_name` is a peko's name, `peko:hub:<id>`, or `user:hub:<account>` |
| `ChannelGroupRegister`, `ChannelGroupLink`, `ChannelRemove` | `ipc::handlers::channel` | ⚠️ Changed | Also work when the group's owner is the calling local person, not only a peko the caller owns |
| `[not_registered]` | IPC error code | ✅ New | A signed-out person invites someone on another computer, or registers their group |
| `ChannelPort::{create_as, invite_as, register_group_as, group_invite_link_as, revoke_group_links_as}` | `peko_channel::port` | ✅ New | The actor is an `ActorRef`: a peko hosted here or `user:local`. The `PrincipalId` methods are these for a peko |
| `ChannelCliRouter::{handle_create_as, handle_invite_as}` | `peko_channel::cli_handlers` | ✅ New | As above |
| `peko_channel::local_principal` | `peko_channel::port` | ✅ New | The hosted peko an `ActorRef` names, if any |
| `ChannelStore::channel_created_at` | `peko_channel::store` | ✅ New | A channel's start time |
| `DmChannelInviteBootstrap::person_owned` | `tunnel::host` | ✅ New | Set by the dispatcher when its person-owned group check passed; a group invite with a `user:` creator is bootstrapped only with it |
| Inbound `TunnelChannelInvite` | `tunnel::dispatcher` | ⚠️ Changed | ADR-150 §4.4: a `group` invite is confirmed and dropped (groups reach another computer by their roster chain); a `TunnelGroupInvitation` without a chain is dropped |

## Channel kind, bindings, and group management (ADR-082)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ConversationKind { Dm, Group }` (`as_str`, `parse`) | `peko_protocol::channel` (re-exported from `peko_channel`) | ✅ New | What a channel is; stored in `meta.json` and signed on the invite |
| `ChannelId::is_pair_id` | `peko_protocol::channel` | ✅ New | `dm_<64 hex>` — the only id a DM may have |
| `WakePolicy { Human, Mention, Off }` (`default_for`, `as_str`, `parse`) / `Binding { session, wake }` | `peko_channel::port` | ✅ New | A principal's runtime-local link to a channel |
| `ChannelPort::conversation_kind` / `bind` / `set_wake` | `peko_channel::port` | ✅ New | Read the kind; record a binding (runtime only, with a new session in the channel's compartment; keeps an existing wake and role); set a group binding's wake |
| `ChannelPort::leave_actor` | `peko_channel::port` | ✅ New | Remove any member (a person or a principal) from a group; a DM refuses |
| `ChannelPort::set_role`, `Binding::role` / `with_role` | `peko_channel::port` | ✅ New | ADR-087: the role a principal's turns run in a DM or group (`None` = its default conversation role); the default impl refuses |
| `AgentConfig::role`, `AgentView::role` | `agents::agent_config`, `peko_engine` | ✅ New | ADR-087 D5: the role a run plays; the prompt's role name and role note follow it (default: the agent name) |
| `genesis::{seed_default_roles, seed_default_conversation_role}` | `principal::genesis` | ✅ New | Stamp `roles/root.md` and `roles/conversation.md` create-if-missing (provision + every boot) |
| `ChannelPort::binding_for` | `peko_channel::port` | ⚠️ Changed | Returns `Option<Binding>` instead of `Option<String>` |
| `ChannelPort::passive_binding`, `CreateOpts::{passive_binding, with_passive_binding}` | `peko_channel::port` | ❌ Removed | Replaced by `CreateOpts::{kind, with_kind}` and the binding record |
| `ChannelStore::{create, invite, leave, join_remote}` | `peko_channel::store` | ⚠️ Changed | A `dm` needs a pair id; invite into and leave of a DM are refused; leaving a group drops the binding; `join_remote` takes `kind` + an optional receiver-local binding and refuses a conflicting kind |
| `ChannelCliRouter::handle_create`, `RequestPacket::ChannelCreate`, `peko channel create` | `peko_channel::cli_handlers`, `ipc::packet`, CLI | ⚠️ Changed | `passive_binding` / `--bind` removed; creates groups only |
| `TunnelMessage::TunnelChannelInvite.kind`, `ChannelInviteSignedFields.kind`, `CHANNEL_INVITE_PAYLOAD_VERSION = "peko-channel-invite/3"` | `tunnel::{protocol, tunnel_channel_signature}` | ⚠️ Changed | `kind` replaces the creator's session path (`passive_binding`) |
| `peer_children::ensure_group_binding`, `PrincipalManager::{ensure_group_binding, ensure_channel_subscriber}` | `principal` | ✅ New | Provision a group session with its binding; start a post-boot subscriber |
| `ChannelTool` / `CHANNEL_TOOL_NAME` (`Channel`: create / invite / leave / wake / info) | `tools::builtin::channel::channel_tool` | ✅ New | Principal group management; installed with the principal services |
| `floor::{CHANNEL_OWNER_ACTIONS, channel_owner_action, action_refusal}`, `judge::owner_decides` | `security` | ✅ New | Untrusted runs never change a roster or a conversation's role; a trusted run's `create` / `invite` / `role` waits for the owner instead of the reviewer (ADR-082 D6, ADR-087 D6) |

## Channel waiting lists (ADR-072 D4a)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `AttentionItem` / `ChannelAttention` / `MAX_WAITING_PER_CHANNEL` | `peko_channel::attention` (re-exported from `peko_channel`) | ✅ New | Per-session waiting lists persisted at `<channel_dir>/attention.json`; `set` replaces a session's list, drops it when empty, keeps the newest 50 |
| `ChannelPort::attention` / `set_attention` | `peko_channel::port` | ✅ New (defaulted) | Read and replace a session's waiting list; defaults return none / no-op |
| `ChannelStore::attention` / `set_attention` | `peko_channel::store` | ✅ New | Store-backed impls; `set_attention` holds a `FileLock` across load → save |
| `ChannelStore::advance_read_mark` | `peko_channel::store` | ⚠️ Changed | Now holds a `FileLock` across load → save so concurrent sessions never drop each other's marks |
| `TunnelChannelPort::attention` / `set_attention` | `core::tunnel::tunnel_channel_port` | ✅ New | Delegate to the local store |
| `ChannelDigestSessionContextHandler` | `principal::channel_digest` | ⚠️ Changed | Other principals' posts go to the session's waiting list and head the digest ("waiting on you") on every run until a `ChannelRead` returns them or the principal posts after them on that channel |
| `ChannelReadTool::execute_with_context` | `tools::builtin::channel::channel_read` | ⚠️ Changed | Clears the returned posts from the reading session's waiting list (best-effort) |

## Hot kb budget (ADR-055 rev 3)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `HotKb` / `HotKb::load(workspace, role_name)` / `HotKb::total_bytes` | `peko_engine::prompt::memory` (re-exported from `peko_engine`) | ✅ New | Loads `kb/MEMORY.md`, `kb/CONVENTIONS.md`, `kb/index.md` and `kb/roles/<role>.md` under one shared budget; blank or missing files are `None`. `memories` holds every `kb/memory/` file with a description (ADR-129); `memory_list()` is that list under its cap, and `restricted_to` keeps only the memories a scope's paths name |
| `MemoryEntry` / `MemoryList` / `KB_MEMORY_DIR` / `MEMORY_LIST_MAX_BYTES` (8 KiB) / `MEMORY_DESCRIPTION_MAX_BYTES` (200) / `description_of` / `frontmatter_field` / `frontmatter_body` | `peko_engine::prompt::memory` | ✅ New | A memory file as listed, the capped list (`lines`, `hidden`), and the frontmatter readers the list and the memory gate share (ADR-129) |
| `HOT_KB_BUDGET_BYTES` (32 KiB) / `HOT_KB_SECTION_MAX_BYTES` (4 KiB) / `HOT_KB_MEMORY_FLOOR_BYTES` (8 KiB) | `peko_engine::prompt::memory` | ✅ New | The shared budget, the per-file cap of the four small members, and memory's guaranteed share once those and a full memory list are counted |
| `PROJECT_INSTRUCTIONS_MAX_BYTES` | `peko_engine::prompt::memory` | ⚠️ Changed | `usize` (was `u64`); the cap now counts UTF-8 bytes including the notice |
| `load_principal_memory`, `load_principal_conventions`, `load_kb_index`, `load_binding_note`, `load_role_note`, `PRINCIPAL_MEMORY_MAX_BYTES`, `PRINCIPAL_CONVENTIONS_MAX_BYTES`, `KB_INDEX_MAX_BYTES`, `KB_NOTE_MAX_BYTES` | `peko_engine::prompt::memory` | ❌ Removed | Replaced by `HotKb::load` |
| `discover_shared_context`, `SHARED_CONTEXT_MAX_BYTES` | `peko_engine::prompt::memory` | ❌ Removed | No callers; `discover_project_instructions` is the `AGENTS.md` path |
| `SystemPromptBuilder`, `PromptMode` (`prompt::builder`) | `peko_engine` | ❌ Removed | No production users; `PromptRenderer` is the only prompt path |
| `TurnPromptContext.principal_memory`, `TurnPromptContext.has_gateway`, `Placeholder::SelfUpdate` | `peko_engine::prompt` | ❌ Removed | Memory loads from the workspace with the rest of the hot set. The Self-Update section advertised OpenClaw actions (`config.apply`, `update.run`) Peko never had; `{{self_update}}` in old templates is stripped |
| `PrincipalMemoryConfig`, `MemoryTier`, `ConsolidationConfig`, `TtlPolicy`, `ArtifactKind`, `PrincipalConfig.memory`, `DelegationGrant`, `PrincipalGovernanceConfig.delegations` | `principal::config` | ❌ Removed | Parsed but never read. Legacy `[memory]` and `[[governance.delegations]]` tables are ignored on load and not written back |

## Open plans section

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `WorkspacePlansPromptHandler` / `PLANS_SECTION_CAP` | `principal::plan_prompt` (crate-internal) | ✅ New | Renders the `plans` section for owner runs: up to 5 open plans (most recently updated first) with in-progress, ready, and blocked/failed steps, plus a count of the rest |
| `SectionSlot::Plans` / `## Open plans` tail section | `peko_engine::prompt::renderer` | ✅ New | Change-detected built-in slot with update/retraction notices |
| `BUILTIN_PROMPT_SECTIONS` | `peko_engine` (from `prompt::renderer`) | ⚠️ Changed | Now public and gains `plans`; the tooling runtime dispatches this list instead of keeping its own copy |
| `PlanPort::current_focus`, `PlanStorage::current_focus` | `peko_plan` | ❌ Removed | No callers |
| `PlanNode::check_at`, `PlanPort::set_node_check_at`, `PlanRecord::{due_check_ins, active_nodes}` | `peko_plan` | ✅ New | ADR-084 check-ins: snooze a step until a time; due check-ins lead the plans section and wake an attention-gated heartbeat once |
| `ContextInjectionKind::{Memory, File, Todo, Plan}` | `principal::router` | ❌ Removed | Never constructed (`Plan` was the trunk-only plan injection, replaced by the `plans` section); `Session` remains |

## Idle schedules

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `IdleDetector::persistent` / `record_activity_at` / `last_activity` / `idle_job_due` | `peko_cron::idle` | ✅ New | Wall-clock activity keyed by `PrincipalId`, persisted as JSON; a job is due once per quiet stretch |
| `IdleDetector::record_activity` / `is_idle` | `peko_cron::idle` | ⚠️ Changed | Keyed by runtime `PrincipalId` (was name); `is_idle` takes `now`; no record means active since the detector started (was idle) |
| `PrincipalManager::with_idle_detector` | `principal::manager` | ✅ New | Ingress turns (and queued ingress messages, and owner trunk ingress) record activity |
| `AppState::idle_detector` | `daemon::state` | ✅ New | The persisted detector the cron engine reads; replaces `set_idle_detector` |
| `AppState::record_principal_activity`, `AppState::set_idle_detector`, IPC `PrincipalHost::record_principal_activity` | `daemon::state`, `ipc::handlers::principal` | ❌ Removed | Superseded by recording at the ingress turn driver |
| `identity_compat::identity_key_storage` / `default_identity_key_storage` | `identity_compat` | ✅ New | Identity key storage; test builds always use the master-passphrase path (never the OS keychain) |

## Dead session helpers removed (2026-10-15)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `subagent_key` (`generate_subagent_key`, `parse_subagent_key`, `is_subagent_key`, `extract_agent_name`, `extract_subagent_uuid`, `get_parent_key`, `get_key_depth`, `format_display_key`) | `peko_session` | ❌ Removed | No callers; child ids are plain UUIDs |
| `in_subtree`, `err_out_of_tree`, `err_resume_self`, `err_resume_cross_family`, `err_context_out_of_tree` | `session::ownership` | ❌ Removed | No callers since the subtree rule was retired (ADR-078 compartments) |
| `SharedLayout::mcps_dir` → `mcp_dir` | `common::paths` | ⚠️ Changed | Now `<principal>/mcp`, the directory the MCP service scans (was an unused `mcps/`) |

## Tool ledger (ADR-079)

- `peko_tools_core::CallParent` (`Task { id, call_id }`, `Workflow { call_id }`,
  `Approval { id, call_id }`); `ToolContext.call_id` + `with_call_id` — the
  dispatcher's ledger id for the call (`ToolContext.tool_id` keeps the model's
  id, which MCP servers receive as `tool_call_id`).
- `peko_engine::ToolCallSpec.parent` + `with_parent`. Set by the async executor
  for background bodies, by IPC `ExecuteTool` for workflow callbacks, and by
  the policy gate for approved replays. `ToolDispatchContext` gains
  `spawned_by` and `parent`; `GatedCall` gains `call_id`;
  `RunTokenEntry` gains `parent_call_id` and `RunTokenRegistry::mint` takes it;
  `RunTokenRegistry::live_tokens`.
- `ToolRuntime::execute_tool_full_with_workspace` takes a trailing
  `parent: Option<CallParent>`.
- `peko_observability::chain`: `ChainedJsonl::{open, append, head, dir}`,
  `verify`, `prune_before`, `read_all`, `files`, `split_line`, `hash_body`,
  `as_record`, `GENESIS_PREV`, `Problem`, `VerifyReport`.
- `peko::security::ledger`: `Ledger`, `Outcome`, `Start`, `End`, `Excerpt`,
  `start_record`, `end_record`, `excerpt`, `dir_for_sessions`, event-type
  constants; `ledger::redact::{Redactor, SecretSource}`;
  `ledger::read::{Call, Filter, Sessions, load_calls, reachable, row,
  audit_inputs, verify, Verification}`.
- `ToolDispatcher::{bind_ledger (crate), ledger (crate), set_secret_source,
  checkpoint_ledgers, prune_ledgers}`. `ToolDispatcher::execute` writes a
  write-ahead `start` and an `end` for every call of a bound principal; a
  principal whose ledger cannot be written runs only owner calls.
- `Vault::secret_materials`; `LocalLayout::ledger_dir`;
  `PrincipalGovernanceConfig::ledger_retention_days` (replaces the unread
  `audit: AuditLevel`; `AuditLevel` is removed).
- Builtin `ToolLog` (`tools::builtin::tool_log::{ToolLogTool, TOOL_LOG_TOOL_NAME}`),
  a principal service; CLI `peko audit ledger <peko>` and `peko audit verify <peko>`.
- **Removed** (dead or superseded): `async_exec::executor::task_file`
  (`TaskFileWriter`, `TaskFileRecord`), `AsyncExecutor::{with_task_file_writer,
  task_file_writer}`, `AsyncTaskReceipt.task_file` and the detach receipt's
  `task_file` field, `CompletionEvent.output_path` / `CompletionEnvelope.output_path`,
  `PathResolver::async_tasks_dir`, `framework::paths::default_async_tasks_dir`,
  `common::services::SessionService` (never called) and
  `AppState::session_service`, `peko_session::session_info` (`SessionInfo`,
  `HistoryEvent`, `HistoryQuery`, `HistoryResult`, `BranchResult`,
  `SessionDetails`, `HistorySummary`, `session_event_to_history`),
  `SessionEntry::to_info`, `MetadataController::list_session_info_for_peer`,
  and the never-written `SessionEvent::{ToolCall, ToolResult}` with
  `ToolCallEvent` / `ToolResultEvent`.

---

## Acting-for stamps and the trust floor (ADR-078)

- `peko_tools_core::{ActingFor, Trust, Compartment, Origin, neutralize_runtime_tags}`;
  `ToolContext.acting_for` + `with_acting_for` / `acting_for()` (fail-closed
  `ActingFor::unattributed()`), replacing the unused `peer_id` / `with_peer_id`.
- `peko_engine::ToolCallSpec.acting_for` (replaces `caller_id`) and
  `with_acting_for`; `AgentView::acting_for` replaces `conversation_peer`;
  `TurnPromptContext.acting_for`, `PromptSectionRequest.acting_for`;
  `ToolFunnel::list_tool_definitions(principal, acting_for)` narrows the wire
  catalog for every non-owner run (the floor's refusals: `MCP` below
  trusted, `Plan` and `Bash` below owner). `AgenticLoop::with_caller_id` and the
  `caller_id` parameters of the funnel, tool executor, and `Agent` run
  methods are removed.
- `peko::security`: `stamps` (`Stamps`, `TrustSource`, `Driver`,
  `trust_for`, `compartment_of`, `visible_metas`, `may_reach`), `floor`
  (`OWNER_ONLY_TOOLS`: `Plan` and `Bash` are refused to every non-owner run;
  `Plan` is no longer in `judge::EXEMPT_TOOLS`; `is_runtime_state`,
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
- `ExecutionConfig.acting_for` (both the executor's and the messaging DTO)
  replaces `conversation_peer`; `SubagentRuntime::{compact,branch}_and_execute`
  take the caller's stamp; `PeerTurnSurface::peer_surface` becomes
  `conversation_channel`; `PeerMessenger::originating_peer` is removed.
- `peko_cron::{job_visible_to, check_non_owner_job, NON_OWNER_MAX_JOBS, NON_OWNER_MIN_INTERVAL}`;
  `peko_auth::Permission::Trusted`; `common::hub_login::HubLogin` (moved from
  `tunnel::credential`, still re-exported there).

---

## Built-in tool wire contracts

All 19 compiled built-ins advertise exact PascalCase names. ToolCatalog uses
exact registered names; no lowercase or snake_case aliases are supported.
Every principal can use every registered tool. Workspace/service bindings
select dependencies, while resource ownership, peer permissions, and channel
membership govern access. Rust module/configuration names and IPC tags keep
their existing spelling.

Agent, Session, ModelCall, Task, Plan, Cron, and Async encode their conditional
requirements in JSON Schema and retain runtime validation. Agent requires
prompt/role/path for every action. Session uses agent_name and title.
Session describes per-action limits rather than one misleading schema default.
Workflow advertises only path/args/timeout_ms; dispatcher validation excludes
the server-injected depth field while the runner still enforces its depth guard.
See [the complete catalog](BUILTIN_TOOLS.md) for all parameters.

TaskTool, PlanTool, and AsyncTool are exported from tools::builtin; CronTool is
exported by peko_cron. Their per-action implementations are private handlers.
CronTool::new dispatches to the daemon-installed runtime; CronTool::with_runtime
binds an explicit Arc<dyn CronRuntime>. CronRuntime::update_job takes a
peko_cron::JobPatch (enabled, wake_on_completion, model, when); CronJobAction::Send
carries an optional model and `when: Option<FireWhen>` (ADR-083;
`ATTENTION_MAX_QUIET_MS`, `QUIET_STATUS`, `CronScheduler::record_quiet`).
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
returns that address as path. The old per-call Agent _timeout injection is removed;
the router's existing constant timeout governs execution.

## Cron interval completion policy

`CronEngine::execute_job_for_id` (used by Cron action trigger) returns the ID of the
persisted run, reserving it before asynchronous execution. A coalesced trigger
returns the existing open run ID. Timer/manual admission is shared across engine
clones and does not hold its short lock while running tools. Public signatures
and wire types are unchanged.

Runs of the same job are coalesced while one is in flight. For `Every`, a
successful run that finishes on or past its next slot sets `next_run` to the
latest slot at or before completion, so it runs once more right away
(`peko_cron::interval_catch_up_slot`); any earlier overdue slots are skipped. A
failed run, or one still `running` after its wait, advances to the first strictly
future slot. `cron.result` audit details include `scheduled_at`, `finished_at`,
`next_run_at`, `skipped_interval_slots` (null for non-interval schedules), and
`catch_up`.

`peko_cron::INTERRUPTED_STATUS` (`"interrupted"`, a run cut short by a daemon
restart) and `peko_cron::SKIPPED_STATUS` (`"skipped"`, a fire coalesced with
previous work still in flight) are run statuses that leave a job's
`consecutive_failures` unchanged; `peko_cron::status_resets_failures` is the one
rule the scheduler and the attention heartbeat share. When an async task times
out, `AsyncExecutor` signals the task body's abort channel and gives it two
seconds before dropping it, so work the body started outside its own future (an
`Agent` child run) is cancelled too.
If an async completion wait ends with status `running`, `finished_at` is null;
`wait_finished_at` and `duration_ms` describe the wait, not task completion.
Skipped slots include late admission and execution overruns, not failed runs.
Scheduling behavior and public signatures are unchanged.

## Cron scheduler restart recovery

`CronEngine` closes unfinished persisted `Send` runs as failed when it first
loads their schedule in a new daemon lifetime. First-open recovery is shared
by clones and principal-id/DID aliases of the same schedule path, so cached
opens preserve live turns. `CronScheduler::new` and the periodic async-task
reconciler retain their existing contracts; ordinary schedule-tool reads do
not abandon running turns. No public signatures or wire types changed. See
`DATA_MODEL.md` for persisted history and partial-outcome semantics.

## Provider stream parser lifetimes

`AgenticLoop` treats `StopReason::Length` as incomplete output. It persists
partial assistant output and completed tool results, then offers at most two
recovery continuations per run with explicit smaller-response guidance. It
does not replay the provider response or raise output/quota/iteration limits.
The third output-limited response returns `AgenticError::OutputLimit` after
preserving its output/results. Existing tool validation still governs dispatch;
the runtime does not infer missing arguments or recreate failed writes.
Recovery notes are persisted as Hook-origin user messages.
Empty assistant entries retained only for billing stay in JSONL but are omitted
from provider request history; partial text and tool calls remain in context.

Cloning `ToolCallAccumulator` or a concrete API adapter starts an empty parser
lifetime, retaining adapter configuration (URL/headers) but not partial tool
calls. Anthropic adapter clones also start without pending usage or termination
reason. `Provider`
clones and the parser clone in `stream_with_tools` therefore isolate overlapping
responses, including supervisor/subagent streams at identical content indexes.
Mock adapter clones keep shared fixture queues and request capture. Public
signatures and wire types are unchanged.

`AnthropicAdapter` retains `message_delta.delta.stop_reason` (or a legacy
top-level reason) even when the same delta returns a `Usage` event. The terminal
`message_stop` emits one `Done`: `max_tokens` maps to `Length`, `tool_use` to
`ToolUse`, and other or absent reasons to `Stop`. A new `message_start` clears
pending termination state. This preserves provider termination information;
the agent loop's tool-validation and retry behavior is unchanged.

## Table of Contents

1. [Module: `extensions::framework`](#module-extensionsframework) - Shared host utilities (ADR-066)
2. [Module: `extensions`](#module-extensions) - Extension Type Implementations
3. [Module: `principal` / `subject`](#module-principal--subject) - Principal container & actor (ADR-039/041)
4. [Module: `agent`](#module-agent)
5. [Module: `providers`](#module-providers)
6. [Module: `common::services`](#module-commonservices)
7. [Module: `tools::installation`](#module-toolsinstallation)
8. [Module: `session::context`](#module-sessioncontext)
9. [Compatibility Notes](#compatibility-notes)
10. [Local Snapshot Packaging](#module-registrypackaging--adr-066-p5)

### Quota accounting durability (2026-10-05)

`QuotaMeter::charge` and `charge_with_cost` persist consumed usage before
returning, including when the charge exceeds a limit. Writes through one shared
meter are serialized; its snapshot is taken after acquiring the write lock.
`StackedMeteredProvider::stream_with_tools` awaits this persistence for each
usage event before forwarding it or yielding a quota error. The synchronous
`try_charge` / `try_charge_with_cost` APIs remain in-memory operations and do
not provide restart durability. Disk-write failures retain the existing warning
behavior. Persisted formats and quota-limit semantics are unchanged.

---

## Module: `registry::packaging` — ADR-066 P5

`registry` now contains only runtime-local snapshot packaging. `PrincipalPackager`
exports one full-existence `.peko` tar.gz; `PrincipalUnpackager` restores the same
identity, sessions, authored cron/plans, and workspace tooling. The constructor
`PrincipalManifest::new(name, did)` creates a flat inventory with `format`, `name`,
`did`, `created_at`, `peko_version`, optional `description`, and a sorted `files`
map of archive path to SHA-256. Optional `executable_files: BTreeSet<String>`
records executable workspace payloads; old v1 manifests default to an empty set.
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
`source: SkillSource` (`File(PathBuf)` | `Bundled(&'static str)`) in place of
`path`, with `read()` and `dir()` (`None` when bundled).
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

Deleted: registry client/config/cache, OCI manifests/media types/blob layers,
`PrincipalLayers`, signatures/trust stores, embedded-extension packaging, registry
export descriptors, and CLI `push`/`pull`/`search`/`registry` (including global
`--registry` for push/pull). `DaemonClient::{principal_push,principal_pull_preview,
principal_pull}` and their request/response variants are gone. Local import wire
packets shed `allow_unsigned` and `confirmed`; preview responses replace `signed`
with `inventory` and `manifest_checksum`. Import packets and preview responses no longer carry capability negotiation or
embedded-extension fields (P6). PekoHub login and signed peer transport are unchanged.

---

## Module: `tools` — ADR-066 P3–P6

The daemon constructs one `ToolingRuntime` and passes it explicitly to
`PrincipalManager`, root/peer/cron turns, agents, and their children.
Standalone callers and tests construct isolated runtimes.

| Contract | Module | Behavior |
|---|---|---|
| `ToolCatalog::{register, register_default, overlay, get, tool_definitions}` | `tools::catalog` | Stores executable bindings by `(name, PrincipalId)`; overlays inherit live parent registrations; defaults insert atomically without replacement; principal entries shadow system entries across layers; wire definitions remain sorted and unique |
| `ToolDispatcher::execute(ToolCallSpec)` | `tools::dispatcher` | Validates args, builds identity/abort context, injects workspace paths, routes timeout/detach and panic isolation, fires observe-only Pre/Post hooks, writes the call's ledger records (ADR-079), emits one `tool.call` audit event |
| `ToolingRuntime::{catalog, dispatcher, hooks, services, session_keys}` | `tools::runtime` | Named composition; workspace tools and async services are principal-owned, prompt providers installed once, run limits shared across overlays |
| `PromptSectionProvider::{section, priority, render}` | `tools::prompt_sections` | Plain per-turn provider for identity, roles, skills, workflows, and session context |
| `ToolingRuntime::for_run()` | `tools::runtime` | Private catalog overlay with shared hooks/router/audit/admission; ToolFunnel resolves IPC/async callbacks by principal + caller session using weak live-run bindings |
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
ModelList is a stable principal service; AgentConfig has no tool visibility toggle.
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
The engine's `McpPromptContextProvider` / `EmptyMcpPromptContextProvider`,
`PromptRenderer::with_mcp_context_provider`, `AgenticLoop::with_mcp_context_provider`,
`Agent::with_mcp_context_provider`, and `Placeholder::McpContext` are deleted; the
frozen system prompt carries no MCP context and `{{mcp_context}}` strips as unknown.
Native names use `mcp__<server>__<method>` with stable digests for unsafe/long/
ambiguous names, within model function-name constraints. Bindings retain exact
remote methods; duplicate aliases reject the server catalog.
The process-global MCP accessor and `McpReload`/`McpReloaded` IPC contracts are retired.
The legacy shared-manager stack (`McpManager`, `McpClientRegistry`, `McpRuntimeAdapter`,
`McpToolProxy`) is deleted; `mcp::protocol` keeps only the client, SSE transport, OAuth,
sampling, and `McpAuthConfig` that `PrincipalMcpRuntime` uses for legacy SSE peers.
`Vault::reload_unlocked` reloads credentials with the already-held vault key.

`peko_engine::tooling::ToolFunnel` has exactly three methods:
`execute(ToolCallSpec)`, `list_tool_definitions(&PrincipalId)`, and
`render_prompt_sections(&PromptSectionRequest)`. Catalog listing returns
`ToolCatalogSnapshot { definitions, binding }`, where the optional opaque
`Arc<dyn ToolCatalogBinding>` pins executable bindings and MCP context.
`ToolCallSpec` and `PromptSectionRequest` carry `catalog_binding`;
`CatalogBoundTooling` freezes the snapshot for one model request and forwards it
to execution and prompt rendering. Foreign owner bindings fail closed.
`EngineHooks` carries
the run-ended signal (`fire_stop_hook`; workspace `Stop` / `AfterAgent` hooks
were retired by ADR-143), session-key bookkeeping, and the parallel-execution probe;
`ToolingSeam` combines both traits without a root dependency in the engine.
`ToolCallSpec` carries tool name, params, workspace, agent/session/caller/
principal identity, principal name, optional real run/tool-call identifiers, and abort receiver. Execution returns
`Result<(String, Value, bool)>`; tool failures are data with `false`.

The generated stable runtime prompt includes the principal workspace and its
`kb/` path even when a role body has no workspace placeholder. Shared principal
memory uses absolute paths under that knowledge base; filesystem tools can have
a different default working directory. This prompt clarification does not
change file-tool path resolution.

---

## Compaction application result

`peko_engine::compaction_driver::CompactionDriver::check_and_compact` returns
`Ok(true)` only when a completed compaction replaces the live message context.
Skipped, pending, or failed attempts return `Ok(false)`. The agentic loop uses
this result, and the equivalent mid-turn result, to reset runtime-section change
tracking and materialize current source content before the next model request.
The frozen system prefix remains unchanged within the run.

## Module: `extensions::framework`

**Status:** Shared host utilities (ADR-066)

The extension registration and lifecycle framework is retired. This directory
retains service handles, async routing/transport, schema utilities, registry
maps, and host path/vault ports. It has no concrete adapter dependencies.

### `extensions::framework::core`

`ExtensionServices` retains channel, model-resolver, and cross-runtime
adapter handles. The hook registry, point zoo, bindings, handler factories,
priority/wildcard dispatch, and hook telemetry scaffolding were deleted in P4.

### Hooks (ADR-143)

`extensions::workspace_dispatcher`, `extensions::workspace_hooks` and
`extensions::command_handler` were deleted with the six older hook points.
`principal::turn_hooks` reads `hooks/<id>/hook.toml` at each turn's edges:
`parse_manifest`, `load`, `run` (workflow runner, stdin payload, scoped run
token, ledger entry), `incoming` → `Verdict`, `turn_begins` / `turn_ends`
(called by `PeerChildTurns::drive_turn` and the root runner), `held` /
`release`, `written` (the file-tool write report, D12). A retired point
refuses the manifest with what replaces it.

`Tool::exposure`, `ToolMetadata::exposure`, `ToolExposure`, tool-search config /
probes, `__tool_search`, and its metadata/scoring backend were deleted. The
compaction driver calls its built-in backend directly; the unused compaction /
session-state hooks were removed from `EngineHooks`.

---

## Contract ownership (ADR-066 P6)

`peko-extension-api` is deleted. Live contracts now live with their consumers:

| Contracts | Home |
|---|---|
| `ToolFunnel`, `ToolCallSpec`, `EngineHooks`, `ToolingSeam`, prompt requests/results | `peko_engine::tooling` |
| `AsyncTaskStatus`, task id/result aliases, default data/workspace paths | `peko_tools_core::{async_status, paths}` |
| `AsyncInboxLike`, inbox envelopes, completion events, steering messages | `peko_session::{async_inbox, completion_event}` |
| `SessionSnapshot`, `SpawnCleanupPolicy` | `peko_session::{snapshot, types}` |
| `ToolMetadata`, `ToolSource` | `tools::metadata` |
| `HookInput`, `HookOutput`, `HookResult`, `ToolRuntimeContext` | `extensions::workspace_io` |
| Workspace role id, name, description | `extensions::role::adapter::RoleMetadata` |

The workspace observer payloads contain only the live tool, session, JSON, and
prompt-text shapes. Extension ids/manifests, hook priorities, receipts and
compaction-hook payloads are deleted. Tool metadata no longer carries an empty
reserved-parameter configuration; MCP injection belongs to its proxy.

## Module: `extensions`

Workspace adapters live under `builtin/`, `role/`, `skill/`, and `mcp/`.
Installation registers native tools directly in `ToolCatalog`; role and
skill scanners supply plain prompt providers. MCP is `mcp::service`
(ADR-075: definitions with reserved parameters, `PrincipalMcpRuntime`, the
proxy that injects them) plus `mcp::protocol` (JSON-RPC client, SSE transport,
OAuth, sampling for legacy SSE peers). The shared-manager stack
(`McpManager`, `McpClientRegistry`, runtime starter/adapter/proxies,
`load_workspace_mcp_servers`, `McpServerConfig`, `reserved_params`) and the
daemon's `background_runtime` supervisor are deleted. Hooks are read by
`principal::turn_hooks` (ADR-143).
There is no adapter trait, extension manager, global store, or enable/disable API.

## Module: `principal` / `subject`

**Status:** ACTIVE  
**ADRs:** ADR-039 (Principal model), ADR-041 (Principal-as-container & session blackboxing), ADR-042 (no external `session` concept in CLI/IPC)

A `Principal` is the top-level container: it owns identity (DID + keys), configuration, workspace tooling, memory, and the agent prompts that run inside it. An `ActorRef` is an addressable actor (a Principal or a human user) used for routing and authorization. Sessions are an internal concern of the Principal and are not exposed on the CLI/IPC surface (the only read path is `peko log`).

### Public Types

#### `principal::Principal` (ACTIVE)

```rust
pub struct Principal { ... }
```

The loaded runtime instance of a Principal container, produced by the `PrincipalManager`.

#### `principal::PrincipalManager` (ACTIVE)

```rust
pub struct PrincipalManager { ... }
```

Owns principal lifecycle on disk and in memory and resolves sessions to their principal for attribution, quotas, and ownership checks.

#### `principal::PrincipalConfig` (ACTIVE)

```rust
pub struct PrincipalConfig { ... }
```

On-disk identity, intent, governance, routing, quota, boot state, and inbound
permissions. There is no `Capabilities` field or runtime grant set. Legacy grant
bytes are handled only during deserialization (ADR-066 P6).

#### Agent run admission (ADR-067)

`PrincipalGovernanceConfig.max_running_agents: NonZeroUsize` defaults to 20.
`max_delegation_depth` is removed. `ToolingRuntime::agent_runs()` exposes the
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

`SubagentExecutor::{new, with_registry}` no longer take a concurrency argument;
they use the injected runtime's principal pool. Both execution-config DTOs and
`SubagentRuntime` no longer carry `max_depth`; `SpawnError::DepthLimitExceeded`
is removed. Diagnostic depth in run metadata/results remains available.
Root/trunk runners and every Agent action share this admission mechanism.
Agent capacity refusals retain their JSON fields and return `success: false`
from the tool funnel, so async dispatch and cron record a failed invocation.

#### `subject::ActorRef` (ACTIVE)

```rust
pub enum Route { Local { id: String, runtime: Option<String> }, Hub(String) }
pub enum ActorRef { User(Route), Principal(Route), Visitor(Route), Public }
pub enum ActorKind { User, Principal, Visitor, Public }
```

The actor reference attached to a session (peer, caller), grants, owners, and
channel rows (ADR-081 §3, formerly `Subject`). Scope is a type: a local route
names its issuing runtime when it is not this one, and a Hub route is a UUID.
The route's text form is unchanged from the string-scoped era (`local`,
`prin_x`, `local:<id>@<runtime DID>`, `hub:<id>`), so wire and disk forms
(`{kind, id}`) are stable. `ActorRef::parse_scoped` requires an explicit
`kind:local:<id>` / `kind:hub:<id>`; `ActorRef::from_bridge_claim(kind, sub)`
maps typed bridge-token claims (ADR-058 D5). `Public` is the grant wildcard and
anonymous caller, never an actor. `peko_channel::Registration`
(`LocalOnly | Private | Public | Registered`) types `ActorInfo.registration`, and
`peko_channel::member_row` writes canonical addresses into `members.json`.

---

## Module: `chat_log` (Runtime-Owned Consumer-Visible History)

**Status:** RETIRED (sprint 3 Phase 13, 2026-08-19)  
**ADRs:** ADR-042 (no external `session` concept in CLI/IPC surface)

The `peko-chat-log` crate (`ChatLogStore` / `ChatThreadKey` /
`ChatLogMessage` / `ChatLogPage` / `ChatLogError`) was deleted from
the workspace. Sprint 3 re-founded the consumer-visible conversation
record on the per-peer **DM channels** (see the `channel` module):
`peko log` and the `principal_log` IPC read the DM channel's
`Posted` events. The cron `Send` fired-prompt projection
(`PrincipalManager::record_cron_input`) — the store's last writer —
was dropped; fired prompts live in the trunk session JSONL.

The `peko log` row DTO survives, moved and renamed:

#### `ipc::packet::PrincipalLogMessage` (ACTIVE)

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
    pub attachments: Vec<peko_protocol::channel::Attachment>,
    /// ADR-093: suggested replies offered with the message.
    pub options: Vec<String>,
}
```

One immutable consumer-visible message — the row type of
`ResponsePacket::PrincipalLog`. Wire shape is byte-identical to the
retired `ChatLogMessage` (camelCase fields,
`PRINCIPAL_LOG_SCHEMA_VERSION`); the daemon mints `chan_<line>` ids
from the DM channel's line numbers.

`peko_protocol::channel::Attachment { name, path, mime, size }` (ADR-088)
rides `ChannelEvent::Posted.attachments` (workspace-relative `path`) and
`PostMsg::with_attachments`. `peko_message::ContentBlock` gains `Audio`
and `Video { source: ImageSource, mime_type }`; `ModelSpec` gains
`video_input`; `SpecGateError` gains `VideoInputUnsupported`;
IPC `ModelUpdateArgs` gains `spec`. `peko_message::media` holds
`MediaKind` (`from_mime`, `max_block_bytes`, `block`) and
`unsupported_note`; `ModelSpec::takes(kind)`; `peko_engine::media` holds
`load_block`, `ToolMedia`, and `attach_to_tool_result`;
`ToolExecutionResult` gains `media`.
`DaemonClient::principal_send_stream` takes
`attachments: Vec<String>` (absolute paths); `RequestPacket::PrincipalSend`
and `PrincipalSendStream` carry it with serde default empty.

ADR-093: `ChannelEvent::Posted` gains `options: Vec<String>` and
`PostMsg::with_options`; `peko_channel::validate_options` checks them
against `MIN_OPTIONS` / `MAX_OPTIONS` / `MAX_OPTION_CHARS` (the store calls
it on every local post). `ResponsePacket::PrincipalSentDone` gains
`options` (serde default empty). The `Suggest` built-in
(`tools::builtin::SuggestTool`) stages replies for the conversation's reply.

ADR-114: `peko_protocol::channel` gains `Ask`, `Question`, `Answers`, and
`Pick`; `ChannelEvent::Posted` gains `ask: Option<Ask>` and
`answers: Option<Answers>`, and `PostMsg` gains `with_ask` / `with_answers`.
`peko_channel::validate_ask`, `validate_answers`, and `render_answers` check
and render them (`MAX_QUESTIONS`, `MAX_QUESTION_CHARS`, `MAX_ANSWER_CHARS`);
`ChannelStore::asked_card` reads a post's questions.
`ChannelRouter::handle_post_attached` takes `answers`.
`ResponsePacket::PrincipalSentDone` gains `ask`; `PrincipalLogMessage` gains
`msg_id`, `ask`, and `answers`; `RequestPacket::PrincipalSend`,
`PrincipalSendStream`, and `ChannelPost` gain `answers` (all serde default).
The `Ask` built-in (`tools::builtin::AskTool`) stages questions for the
conversation's reply or, in a delegated run, for its result
(`agents::delegated_asks`); `SubagentResult` gains `ask`, and `Agent` results
gain `needs_input` / `questions` when it is set.

### IPC: `RequestPacket::PrincipalLog` / `ResponsePacket::PrincipalLog`

`RequestPacket::PrincipalLog` carries `name`, `peer`,
`limit`, `since_secs`, and `cursor` (the new field). The
response is `name`, `peer`, `messages`, `next_cursor`, and
`has_more`. The legacy `events: Vec<HistoryEvent>` and
`truncated: bool` fields were removed: a chat thread is not a
session, and session-internal `kind` rows no longer leak into
the user-visible surface. `Pe ko log` walks pages via
`--cursor` until exhaustion (or a 25-page hard cap) so a
runaway caller can't pin the daemon forever.

---

## Module: `agents`

### Public Types

#### `agents::stateless_service` (ACTIVE)

```rust
pub struct StatelessAgentService { ... }

impl StatelessAgentService {
    pub async fn new(
        config_service: Arc<ConfigAuthorityImpl>,
        path_resolver: PathResolver,
    ) -> Result<Self>

    pub async fn execute_message(&self, request: MessageRequest) -> Result<MessageResult>
    pub async fn execute(&self, request: ExecutionRequest) -> Result<ExecutionResult>
    pub fn resolver(&self) -> Option<&Arc<LlmResolver>>
}
```

`StatelessAgentService` is the cold-start execution entry point for all agent turns. It resolves the agent configuration through `ConfigAuthority`, builds an `Agent` instance, and runs the turn-based loop. It replaces the legacy `AgentManager`, `MessageService`, and `AgentCreationService`.

#### `agents::manager` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `StatelessAgentService`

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

ADR-068 removes `templates`, `ProviderTemplate`, `ModelTemplate`,
`find_template`, `iter_templates`, `ModelConfig::from_template`, and the
vendor convenience constructors on `OpenAiCompatibleAdapter`.
`OpenAiCompatibleAdapter::new(name, base_url)` remains available.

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
`ModelConfig` gains `effort: Option<ThinkingEffort>`,
`effort_levels: Vec<ThinkingEffort>` and `validate_effort()`;
`ProviderRuntimeOptions` gains `thinking_effort` and `max_output_tokens`,
read through `Provider::thinking_effort()` / `max_output_tokens()` and the
`ProviderView` methods of the same names (defaulting to `None`).

---

## Module: `common::services`

### Public Types

#### `common::services::agent_service` (ACTIVE)

```rust
pub struct AgentService { ... }

impl AgentService {
    pub fn new(resolver: PathResolver) -> Self
    pub fn for_principal(workspace: impl Into<PathBuf>) -> Self
    pub async fn resolve_subagent_type(&self, name: &str) -> Result<AgentConfig>
    pub fn agent_exists(&self, name: &str) -> bool
    pub fn resolver(&self) -> &PathResolver
}
```

`AgentService` is now a **subagent resolution helper** for the built-in `Agent` tool. It no longer implements standalone agent CRUD, export, or import. Given a `subagent_type` name, it resolves the prompt/config from the Principal workspace (`agents/<name>/AGENT.md` or `agents/<name>.md`) and falls back to the global `~/.peko/agents/<name>/config.toml` layout.

#### `common::services::config_authority` (ACTIVE)

```rust
#[async_trait]
pub trait ConfigAuthority: Send + Sync {
    async fn get(&self, agent_name: &str) -> ConfigResult<Option<AgentConfigEntry>>;
    async fn save(&self, agent_name: &str, config: &AgentConfig) -> ConfigResult<PathBuf>;
    async fn exists(&self, agent_name: &str) -> ConfigResult<bool>;
    async fn list_all(&self) -> ConfigResult<Vec<AgentConfigEntry>>;
    async fn delete(&self, agent_name: &str) -> ConfigResult<bool>;
    async fn clear_cache(&self);
    async fn invalidate_cache(&self, agent_name: &str);
    fn path_resolver(&self) -> &PathResolver;
}

pub struct ConfigAuthorityImpl { ... }
pub struct AgentConfigEntry { ... }
```

`ConfigAuthority` is the single interface for loading and persisting standalone agent configurations. It has no team-scoped operations.

#### `common::services::agent_config_service` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `ConfigAuthority` / `StatelessAgentService`

#### `common::services::agent_creation_service` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `StatelessAgentService`

#### `common::services::agent_config_builder` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `ConfigAuthority`

#### `common::services::message_service` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `StatelessAgentService`

---

## Module: `tools::installation`

The installation manifest declares every built-in name, primary scope, and
phase. Explicit runtime, daemon, workspace, principal-service, and run-binding
functions compose tools from their dependencies. ToolCatalog owns registration
and lookup; there is no separate configurable tool factory or disabled-tool list.

---

## Module: `session::context`

### Public Types

#### `session::context::SessionContext`

**Status:** ACTIVE

```rust
pub struct SessionContext {
    pub session_id: String,
    pub agent_name: String,
    pub session_key: String,
    pub full_session_key: String,
    pub peer: ActorRef,
    pub channel_type: Option<ChannelType>,
    pub is_subagent: bool,
    pub is_isolated: bool,
}
```

Lightweight routing metadata for a resolved session. For actual session operations, use the `SessionHandle` obtained from `SessionManager::resolve_session`.

#### `session::key::SessionKeyContext` (REMOVED 2026-09-24)

**Status:** ❌ REMOVED (ADR-061 follow-up)
**Also removed:** `derive_session_key`, `SessionScope`, `ChatType`,
`scope_from_key` — the legacy OpenClaw derivation machinery had no
production callers left. Session keys are minted by
`derive_base_session_key` (peer routing) and UUID session ids; parsing
(`parse_session_key`, v2 peer/overlay helpers) and the filename/key
sanitizers remain in `peko_session::key`.

#### `agent::context::AgentContext` (REMOVED in 0.1.0)

**Status:** ❌ REMOVED  
**Replaced by:** `SessionContext`

---

## Compatibility Notes

### Breaking Changes (0.1.0)

| Component | Status | Replacement |
|-----------|--------|-------------|
| `AgentManager` | ❌ Removed | `StatelessAgentService` |
| `MessageService` | ❌ Removed | `StatelessAgentService` |
| `AgentCreationService` | ❌ Removed | `StatelessAgentService` |
| `AgentConfigService` | ❌ Removed | `ConfigAuthority` |
| `AgentConfigBuilder` | ❌ Removed | `ConfigAuthority` |
| `SessionResolver` | ❌ Removed | `SessionManager::resolve_session()` |
| `AgentContext` | ❌ Removed | `SessionContext` |
| `KimiCodeProvider` | ❌ Removed | `AnthropicProvider` or `KimiProvider` |
| Standalone `AgentService` CRUD / export / import | ❌ Removed | `ConfigAuthority` (config persistence) and `AgentService::resolve_subagent_type` (subagent lookup) |

### New APIs (0.1.0)

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ToolingRuntime` | `tools::runtime` | ⚠️ Changed | Explicit daemon tooling composition; no process-global accessor |
| `WorkspaceHookPoint`, `WorkspaceHookHandler`, `WorkspaceHookDispatcher` | `extensions::workspace_dispatcher` | ❌ Deleted | The six older hook points (ADR-143); hooks are `principal::turn_hooks` |
| `turn_hooks::{Point, TurnHook, Verdict, turn_begins, turn_ends, incoming}` | `principal::turn_hooks` | ✅ New | Hooks at a turn's edges (ADR-143) |
| `tools::installation` | `tools` | ✅ Current | Native tool composition; the redundant BuiltinToolAdapter is retired |

> **PR-E #1–#5 deletions (2026-08-26):** the `ExtensionManager`,
> `BuiltInAdapters`, `GeneralExtensionAdapter`, `SkillAdapter`,
> `McpAdapter`, `UniversalToolAdapter`, `GatewayAdapter` types and
> their backing `extensions::framework::manager` / `::general` /
> `::validation` modules were deleted as part of the
> extension-removal series (commit `224e4162` + earlier). The
> runtime now relies on workspace-resident extensions driven by
> `EngineChannelResponder` (peko-channel) and the F37 funnel gate
> (`peko_engine::funnel`); no adapter registry remains. Legacy HookPoint
> dropped from 22 to 17 variants in PR-E #4.
>
> **ADR-066 P1–P6 (2026-10-02):** The extension store, adapter trait,
> capability evaluator, exposure filters, remote registry, and contract crate
> are retired. Async execution lives in `async_exec`; tooling uses the explicit
> catalog/dispatcher/runtime composition above. Legacy `[capabilities].grants`
> is consumed only during configuration deserialization, warned once, and
> omitted on serialization; no grant state reaches agents, prompts, or
> compaction. Cross-principal writes are governed by filesystem ownership and
> emit a Security audit event on denial. `RuntimeAuthority::*_write` is async.

### Agent-Owned Session Management (2026-08-09; revised 2026-08-13)

The unified session/run framework ("coin model"): `Agent` runs work in
sessions (actions `new` / `resume` / `compact`), the `Session` tool
manages them (9 storage actions). Session ids are stable for life;
oversized transcripts page in place. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `SessionRuntime` v2 (adds `search_sessions`, `branch_session`, `rename_session`, `set_archived`, `delete_session`, `request_compaction`; `list_sessions` gains `include_archived`) | `tools::builtin::session` | ✅ Extended | Session tool port trait |
| `SessionInfo` (+`archived`, +`run_active`), `SessionSearchHit`, `BranchOutcome`, `DeleteOutcome` | `tools::builtin::session` | ✅ New | Session tool DTOs (`CompactRequestOutcome` removed 2026-09-05 with the immediate-compact rework) |
| `ownership::{CallerContext, caller_context, in_subtree, descendants_of, err_*}` | `session::ownership` | ✅ New | Ownership tree + guard refusals (shared by both tools) |
| `SessionManager::{set_archived, set_session_title, delete_session_by_id}` | `peko_session::manager` | ✅ New | Controller passthroughs (`set_compact_requested` removed 2026-09-05) |
| `SessionStorage::search_transcripts` / `TranscriptSearchHit` | `peko_session::jsonl` | ✅ New | Case-insensitive transcript substring search |
| `RotationOutcome::Paged` / `page_numbers` / `page_path` | `peko_session::jsonl` | ✅ New | Stable-id transcript paging (`<id>.N.jsonl` pages, transparent read-path stitching) |
| `SessionCore`/`SessionView::{peek_compact_request, clear_compact_request}` (defaulted) | `peko_session::session_core` | ❌ Removed (2026-09-05) | Forced-compaction flag port (plan D2) — replaced by the run-scoped `force_compact` flag |
| `SessionIndex::get_uncached` | `peko_session::index` | ❌ Removed (2026-12-12) | Cache-bypassing entry read; no callers were left |
| `MetadataController::{set_archived}` | `peko_session::metadata_controller` | ✅ New | Flag writers (`set_compact_requested` / `peek_compact_requested` removed 2026-09-05) |
| `SubagentExecutor::{resume_and_execute, resume_and_wait, compact_and_execute, validate_context_parent}` | `agents::subagent_executor` | ✅ New | Persistent subagents (`Agent` `action:"resume"`) + immediate compact-and-continue (`action:"compact"`; replaced `request_compaction` 2026-09-05) |
| `SpawnRequest` (+`resume_session`, +`caller_session_key`) | `tools::builtin::messaging` | ✅ Extended | Agent tool port input |
| `SubagentRuntime::compact_and_execute` | `tools::builtin::messaging` | ✅ New | Agent tool compact-action port method (replaced `request_compaction` 2026-09-05) |
| `SubagentMetadata.child_session_id` / `AsyncTaskRegistry::has_active_subagent_run_for_child` | `async_exec::executor` | ✅ New | Subagent active-run detection |

### Agent–Session Paradigm Sprint (2026-08-15)

Branch `feat/agent-session-paradigm`; see
`docs/architecture/AGENT_SESSION_PARADIGM.md`. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `SessionMetadata`/`SessionEntry` (+`standing`, +`slug`) | `peko_session::{metadata,index}` | ✅ Extended | Durability flag (prune exemption) + per-parent-unique path segment |
| `MetadataController::{set_parent, set_slug, set_standing}` / `SessionManager::{move_session, set_session_slug, set_standing}` | `peko_session::{metadata_controller,manager}` | ✅ New | Reparent / slug / standing writers |
| `peko_session::path` (`resolve_path`, `compute_path`, `validate_slug`, `derive_branch_slug`) | `peko_session::path` | ✅ New | `/a/b/c` path addressing over the session tree; trunk display path is `sess:/`, reusable for history/status/page reads and list/find scopes (2026-10-07); mutation path validation is unchanged |
| `SessionRuntime::move_session`; `rename_session` (+`slug`); `SessionInfo` (+`slug`, +`path`) | `tools::builtin::session` | ✅ Extended | Session tool 10th action + path-aware DTOs |
| `ownership::{err_move_ancestor, err_move_cycle}` | `session::ownership` | ✅ New | Move guard refusals (incl. cycle prevention) |
| `SpawnRequest.name` / `ExecutionConfig.{slug, subagent_type}` | `tools::builtin::messaging`, `agents` | ✅ Extended | Named spawns + standing-child attach |
| `PrincipalConfig.children` / `ChildDeclaration` | `principal::config` | ✅ New | `[children]` standing-children declaration |
| `principal::children::ensure_declared_children` / `session::standing` helpers | `principal::children`, `session::standing` | ✅ New | Ensure-declared + declaration recovery |
| `trunk_session_id()` / `ChannelKind::Trunk` / `PrincipalManager::receive_trunk` | `principal::routers::root`, `principal::router`, `principal::manager` | ✅ New | Principal trunk session `root:self` (peer-less, cron-kept) |
| `CronJobAction::Send` (+`target`); `SEND_TARGET_TRUNK` / `validate_send_target` | `peko_cron::tools` | ✅ Extended | `target = "trunk"` routes the turn into `root:self` |

### PEKO Sprint 2 (2026-08-17) — external ingress off the root

Breaking (prelaunch): per-peer `root:{peer}` / `root:cron:{owner}`
sessions retired; all external ingress lands in per-peer standing
children of the trunk. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `SessionMetadata`/`SessionEntry` (+`privileged`) | `peko_session::{metadata,index}` | ✅ Extended | Owner's child gets whole-store guard reach |
| `CallerContext.privileged` | `session::ownership` | ✅ Extended | Privilege = guard reach, not tree membership |
| `peer_child_slug` / `ensure_peer_child` | `principal::peer_children` | ✅ New | Spawn-on-contact per-peer children (`/local-user`, `/user-x`, `/principal-{did}`), trunk-anchored |
| `PeerChildTurns` (`ensure_child`, `drive_turn_streaming`) | `principal::child_turns` | ✅ New | Persona-inheriting child turn driver (shared with channel binding) |
| `SubagentExecutor::resume_streaming` / `StreamingResumeOutcome` | `agents::subagent_executor` | ✅ New | Streaming child turns (same event shape as the root path) |
| `PrincipalManager::record_peer_recall` | `principal::manager` | ✅ New | Per-peer recall artifact → peer-child session id |
| ~~`PrincipalManager::receive`~~ / `receive_streaming` | `principal::manager` | ❌ Deleted / ⚠️ Changed | Peer channels route to peer children; Trunk/Cron → `receive_trunk`. The one-shot `receive` was deleted in sprint 3 Phase 12b (its only production callers were the retired A2A RPC paths) |

### Sprint 4 (2026-08-19) — `send_peer` consolidated into `ChannelSend`

Breaking (prelaunch): the parallel `send_peer` tool and the bare-post
`ChannelSend` are folded into one tool — `ChannelSend` (registered
per principal with caller DID bound at construction; ADR-069). The LLM picks the
dispatch branch by choosing the wire form of its `channel` parameter:

| `channel` value        | Dispatch                                  |
|------------------------|-------------------------------------------|
| `chan_<8 base36>`      | Bare post (today's `ChannelSend`)         |
| `principal:<did>`      | RPC: ensure_peer_child + await reply      |
| `user:<id>`            | Peer messenger note (originating-user gate) |
| `group:<slug>`         | Bare post to a group channel              |

The runtime owns await / timeout / mirror / exposure-gate /
originating-user-gate policies — no parallel state machine, no second
tool name. Deleted/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `tunnel::principal_send_tool` (`SendPeerTool`, `SendPeerArgs`, `PrincipalSendResult`, `build_tool`) | `tunnel::principal_send_tool` | ❌ Deleted | Whole module retired (1775 lines); consolidated into `tools::builtin::channel::ChannelSendTool` with typed-prefix dispatch |
| `ChannelSendTool::new` (single-arg constructor) | `tools::builtin::channel::channel_send` | ❌ Deleted | Replaced by `new_local_only(port, did)` (local-only direct calls; `new_with_peer` was removed 2026-10-09 with no callers). Production uses `build_channel_send_tool` for a stable principal binding that resolves the current tunnel service per invocation. |
| `SendPeerArgs` / `PrincipalSendResult` | (renamed) | ⚠️ Renamed | `ChannelSendArgs` / `ChannelSendResult` in `tools::builtin::channel`. JSON wire shape `{ to?, text, parent? }` (`label` retired 2026-12-04) — no `target` / `message` fields; the wire form of `channel` carries the routing identity. |
| `ChannelSend` registration | `tools::installation` | ⚠️ Moved | Principal-owned default with caller DID and channel services; `send_peer` removed. |
| `ExtensionServices::channel_port()` / `set_channel_port` | `extensions::framework::core::config` | ✅ New | Lets the principal-scoped `ChannelSendTool` factory find the file-backed `ChannelPort`. `daemon/state.rs` installs it on the same path as `set_cross_runtime_a2a_ctx`. |
| `ChannelId` constructors | `peko_protocol::channel` | ✅ New | `ChannelId::for_principal(did)`, `for_user(id)`, `for_group(slug)`. `parse()` accepts any of the four wire forms; `kind()` returns the dispatch kind. |
| `CreateOpts::id` | `peko_channel::port` | ✅ New | Pin the channel id on creation. Used by `peer_dm` for principal peers so the routing `ChannelId` is `principal:<did>` and `peko log` consumers and `ChannelSend`'s principal-branch agree without translation. |
| `peko_channel::fs` (`channel_dir_name`, `channel_dir_name_inverse`, `id_needs_colon_normalization`) | `peko_channel::fs` | ✅ New | On-disk path normalizer: typed-prefix ids gain colons that are invalid in directory names on Windows / classic Unix filesystems; `.3A.` replaces `:` for the storage path only. Wire form unchanged. |
| `ensure_peer_dm_channel` routing id | `principal::peer_dm` | ⚠️ Changed | Principal peers now route on `ChannelId::for_principal(did)` (`CreateOpts::id`). Display name stays `dm-<slug>` for `peko log` continuity (tests pin). User / public peers keep the slug-based routing id since the user-branch dispatch is messenger-port, not channel-port. |

### Sprint 3 Phase 12b (2026-08-19) — principal DM over channels; A2A RPC stack retired

Breaking (prelaunch): principal-to-principal messaging runs over the
peer DM channels now. Deleted/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `TunnelMessage::{PrincipalToPrincipalRequest, PrincipalToPrincipalResponse}` | `tunnel::protocol` | ❌ Deleted | Signed RPC envelopes superseded by `TunnelChannelEvent`/`TunnelChannelInvite` fan-out |
| `PendingA2aResponses` / `A2aResponsePayload` / `A2aWaitError`; `tunnel::a2a_audit` | `tunnel::{a2a_pending,a2a_audit}` | ❌ Deleted | Response correlation registry + audit helpers for the retired RPC stack |
| `SignedFields` / `sign_request` / `verify_request` | `tunnel::a2a_signature` | ❌ Deleted | `build_pre_image` / `sign_pre_image` / `verify_pre_image` / `A2A_SIGNATURE_DOMAIN` remain (consumed by `invite_token`; `tunnel_channel_signature` moved to JWS under ADR-058) |
| `tunnel::direct` (server/client/manager/routing/handshake) | `tunnel::direct` | ❌ Deleted | Direct transport retired; `tls.rs` relocated to `tunnel::tls` (tunnel client still consumes `build_client_config`) |
| `TunnelHost::pending_a2a_responses`; `AppState::{pending_a2a_responses, direct_manager, direct_*}`; `DirectHealth` | `tunnel::host`, `daemon::state` | ❌ Deleted | Host/state surface of the retired stack |
| `CrossRuntimeA2aCtx` | `tunnel::cross_runtime` | ⚠️ Changed | Now `{ directory, caller_runtime_id, principal_manager, channel_port: Arc<TunnelChannelPort>, response_timeout }` |
| `PeerMessenger::deliver_note` | `principal::messenger` | ⚠️ Changed | Note posts to the peer's DM channel (principal-authored root) instead of the chat log; child-JSONL append + trunk `[notify]` unchanged |
| ~~`root_session_id`~~; `root_session_id_for_channel` (trunk-only) | `principal::routers::root` | ❌ Deleted / narrowed | Per-peer root routing retired |
| Cron `Send` default target | `daemon::cron_engine`, `peko_cron` | ⚠️ Changed | Default = trunk; `TRUNK_MIN_INTERVAL_MS` covers `target: None` |
| `TRUNK_MIN_INTERVAL_MS` / `validate_trunk_send_interval` | `peko_cron::tools` | ✅ New | Phase 3b: 60s floor for trunk-targeted `Every` keepalive (token-burn guard); SpawnTool wake posts to `root:self` |

### Type Aliases for Backward Compatibility

```rust
// SessionContext → ExecutionContext
pub type SessionContext = ExecutionContext;

// SessionContext (key module) → SessionKeyContext  — RETIRED 2026-09-24:
// `SessionKeyContext` (and the OpenClaw derivation machinery around it)
// was removed with no production callers; the alias no longer exists.
```

### PEKO Sprint 5 (2026-08-20) — slug-path addressing on the LLM-facing surface

Breaking (prelaunch): the LLM-facing addressing surface collapses to
slug paths. Three commits land in order (`96d3e55a`, `89ca46d9`,
then the doc sweep this section belongs to). Engine-internal call
sites keep using raw session ids via `resolve_id_or_path`; the
`SessionStoreBindingResolver` (channel binding) keeps its raw-id
passthrough by design — bindings are config-authored, not
LLM-authored. **Sprint 6 commit 2 collapsed the three-form grammar
to two and retired the engine-internal `resolve_id_or_path`** — see
the Sprint 6 section below.

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `peko_session::path::resolve_reference` | `peko_session::path` | ✅ New | Single LLM-facing entry point: `/a/b/c` → `resolve_path`, `agent-c` → `resolve_relative` (BFS), raw id → REFUSED. **Sprint 6 commit 2** collapsed to two arms (`/`-path or caller self-reference); see below |
| `peko_session::path::resolve_id_or_path` | `peko_session::path` | ⚠️ Retired | Engine-internal entry point: same dispatch, raw ids pass through verbatim. Used by `resume_preflight`, `request_compaction`, `validate_context_parent` in `agents::subagent_executor.rs`. **Retired in sprint 6 commit 2** — engine sites now canonicalize via `SessionId::from` |
| `peko_session::path::resolve_relative` | `peko_session::path` | ⚠️ Retired | BFS descent resolver: direct children first (unique-per-parent), then breadth-first. **Retired in sprint 6 commit 2** alongside the caller-relative slug arm |
| `peko_session::path::looks_like_session_id` | `peko_session::path` | ⚠️ Retired | Shape heuristic for raw-id refusal: `:`-bearing values + 32+ char all-hex/dash blobs. **Retired in sprint 6 commit 2** — UUIDs lose discriminative power over legacy `:`-bearing shapes once engine ids are opaque |
| `validate_slug` (+`:` arm) | `peko_session::path` | ✅ Extended | Rejects `:` so slugs cannot collide with raw ids by construction |
| `Agent` `name` (REQUIRED for `action = "new"`) | `tools::builtin::messaging::agent` | ✅ Breaking | `validate_slug` runs upfront; old in-repo callers updated to pass `"writer"` |
| `Agent` `session_key` (raw-id refusal) | `tools::builtin::messaging::agent` | ✅ Breaking | `Resume` / `Compact` errors cite the slug-path grammar instead of "pass a session id" |
| `channel_binding::SessionStoreBindingResolver` (raw-id passthrough retained, doc-only) | `daemon::channel_binding` | ✅ Documented | Deliberate divergence — bindings come from `principals.toml` and never go through the tool surface |

**Deferred to follow-ups (NOT in sprint 5; some closed in sprint 6):**

- ✅ `peko_session::path::resolve_id_or_path` engine-internal helper — closed in sprint 6 commit 2 (engine sites canonicalize via `SessionId::from`).
- ✅ `peko_session::path::resolve_relative` BFS helper — closed in sprint 6 commit 2 alongside the caller-relative slug arm.
- ✅ `peko_session::path::looks_like_session_id` heuristic — closed in sprint 6 commit 2.
- `SessionInfo` dropping `session_key` / `session_id` (keep only `path` / `slug`)
- `SessionStatusResult` / `BranchOutcome` / `DeleteOutcome` / `CompactRequestOutcome` — replace raw `session_id` with computed `path`
- `ListScope { root: Option<String>, principal: bool }` + `SessionRuntime::list_sessions(scope: ListScope)` signature change
- `session list` default scope = caller's subtree (with `scope: "principal"` widening for privileged trunk callers and `path: "/other"` subtree scoping)
- `SessionCache` (test impl) — path-resolution seam
- Spawn response — replace `child_session_key` with `path` + `slug` (additive `child_path` on `SubagentMetadata` → `SubagentRunView`)

### PEKO Sprint 6 (2026-08-20) — opaque UUID session ids, peer is a channel concern

Breaking (prelaunch): the session layer takes back one job — storage
+ parent chain — and gives up peer routing, which has lived at the
channel layer since sprint 3 phase 12b. Three commits land in order
on `feat/agent-session-paradigm`:

1. `feat(session)!: opaque UUID session ids + peer via parent walk` (`6bcfa9fa`)
2. `refactor(session): collapse path resolver heuristics` (`2294f13e`)
3. The doc sweep (this section).

**Three-layer identity model:**

| Layer | Id shape | Job |
|---|---|---|
| LLM surface (Agent + session tools) | slug path (`/a/b/c`) | Address by human-meaningful name |
| Engine-internal session | opaque UUID | Storage key + parent-chain walk |
| Peer / routing | channel id (`principal:<did>`, `user:<id>`, `chan_<8>`, `group:<slug>`) | Conversation surface + cross-runtime |

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `peko_session::SessionId` | `peko_session::id` | ✅ New | Newtype around `Uuid`, `#[serde(transparent)]`, `Copy`. Engine-internal `SessionMetadata.session_id` and `parent_session_id` are `SessionId`. `SessionId::from(s)` falls back to v5 UUID for non-UUID inputs so fixture-style literals round-trip without breakage |
| `peko_session::ownership::find_trunk_session` | `peko_session::ownership` | ✅ New | Replaces `trunk_session_id()` magic string. Returns the session with `parent_session_id = None`, or `None` if no trunk exists. The anchor for engine-managed guards (`err_live_base_managed`), `ensure_declared_children`, `ensure_peer_child`, `principal::routers::root::root_session_id_for_channel` |
| `peko_session::ownership::resolve_peer_via_parent_walk` | `peko_session::ownership` | ✅ New | Replaces `peer_from_session_key`. Walks `parent_session_id` from any leaf up to `parent_session_id = None`, reading stamped `peer_type` / `peer_id` on each ancestor; the trunk has no peer stamped so the walk terminates with `None`. Filter skips the `standing_*` / `spawn_*` placeholders |
| `peko_session::path::resolve_reference` (collapsed) | `peko_session::path` | ✅ Breaking | Three-form grammar (sprint 5) → two-form. `/`-prefixed path → `resolve_path`; non-`/` non-self → REFUSED. Caller self-reference shortcut retained for engine `current_session` shape |
| ❌ `trunk_session_id()` | `principal::routers::root` | ❌ Retired | Replaced by `find_trunk_session(metas)`. The legacy `root:self` magic-string id is gone |
| ❌ `peer_from_session_key` | `principal::messenger` | ❌ Retired | Replaced by `resolve_peer_via_parent_walk` |
| ❌ `parse_session_key_v2`, `parse_session_key` (v1), `base_key_from_overlay` | `peko_session::key` | ❌ Retired | The `agent:{a}:peer:{type}:{id}[:subagent:{uuid}][:overlay:{type}:{id}]` shape is gone. Peer identity comes from stamped metadata; agent identity from `meta.agent_name`; subagent / overlay identity from `parent_session_id` linking. JSONL filenames use `SessionId::as_str()` (UUIDs are filesystem-safe) |
| ❌ `peko_session::path::looks_like_session_id` | `peko_session::path` | ❌ Retired | Engine-internal ids are opaque UUIDs, so the heuristic loses discriminative power; the LLM-facing refusal now keys on the strict two-form grammar instead |
| ❌ `peko_session::path::resolve_id_or_path` | `peko_session::path` | ❌ Retired | Engine-internal callers in `agents::subagent_executor.rs` canonicalize via `SessionId::from` directly — no shape heuristic, no separate resolver |

**Risk callouts (none materialized):**

- **Subagent key shape change**: 15+ test files using `:peer:` / `:subagent:` / `:overlay:` literals migrated to UUID fixtures with parent-chain metadata. Mechanical sweep.
- **`find_trunk_session` `Option` return**: sites that load the principal use `.expect("trunk exists")`; sites that handle the no-trunk case use `.unwrap_or_default()`. Both patterns verified.
- **`child_session_key` → `child_session_id` DTO ripple**: DTOs are `serde(transparent)` over `SessionId`, so the wire shape stays a string. No IPC packet actually carries this field today.
- **`live_root_id` integration test helper**: rewritten to walk `sessions.json` for the entry with `parent_session_id = None`.

**Out of scope (deferred):**

- Migrating pre-existing on-disk sessions — prelaunch posture, no on-disk sessions exist.
- Multi-principal trunk lookup — today there's exactly one principal per runtime instance.
- Hash-keyed map optimization (`HashMap<String, ...>` → `HashMap<Uuid, ...>`) — opportunistic, not audited.

### ADR-051 (2026-09-05) — compaction pages as an addressable archive

Prototype on branch `session-pages`; see
ADR-051.
Pages are a pure read model over the stitched event log — the on-disk
format is unchanged. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `peko_session::pages` (`list_pages`, `read_page`, `search_pages`, `is_compaction_boundary`, `READ_PAGE_MAX_TOKENS`) | `peko_session::pages` | ✅ New | Logical compaction-page read model: segmentation at compaction boundaries, Read-style windowed transcript rendering with a hard per-call token cap, substring search across pages |
| `SessionPage` / `SearchHit` (`pages::SearchHit`) | `peko_session::pages` | ✅ New | Page catalog entry + page-tagged search hit DTOs (serializable) |
| `Session::{list_pages, read_page, search_pages}` | `peko_session::unified` | ✅ New | Thin wrappers: `load_events` + delegate to the pure `pages` functions |
| `SessionRuntime::{list_pages, read_page, search_pages}` | `tools::builtin::session` | ✅ Extended | Session tool port: page catalog / windowed page render / page search. Production adapter resolves + ownership-gates (same read gate as `get_history`), then delegates to `peko_session::pages` |
| `SessionTool` actions `list_pages` / `read_page` / `search_pages` (10 actions total) | `tools::builtin::session::tool` | ✅ Extended | Agent-facing page retrieval, subject to session ownership checks |
| `pages::render_page_catalog` | `peko_session::pages` | ✅ New | `<archived-pages>` footer renderer shared by the live + resume paths (derived, never stored) |
| `compaction_summary_message(events, boundary_idx)` | `peko_session::message_conversion` | ⚠️ Changed | Signature takes the full event list + boundary index (was `&SessionEvent`) so the resume path can enumerate pages for the footer |
| `COMPACTION_SUMMARY_PREFIX` | `peko_session::message_conversion` | ✅ New | Shared `"[Conversation Summary"` prefix for both summary construction sites + the driver's summary-message locator |
| `SessionCore`/`SessionView::archived_pages_footer` (defaulted) | `peko_session::session_core` | ✅ Extended | Live-path footer source: the compaction driver calls it right after `record_compaction` and appends the result to the installed summary message |
| `CompactionDriver::with_force_compact` / `force_compact_once` | `peko_engine::compaction_driver` | ✅ New | Run-scoped forced compaction: consumed on the first `check_and_compact`, fires with `CompactionPhase::StandaloneTurn`, bypassing the threshold / cooldown / consecutive-auto gates |
| `AgenticLoop::with_force_compact` / `Agent::with_force_compact` / `ExecutionConfig.force_compact` | `peko_engine::agentic_loop`, `agents::agent`, `agents::subagent_executor` | ✅ New | Carrier chain for the compact action's force flag (config → run closure → child `Agent` → loop → driver) |
| `ExecutionConfig.{conversation, conversation_channel, conversation_peer}` / `AgentConfig.{conversation_channel, conversation_peer}` / `Agent::with_conversation_{channel, peer}` / `AgentView::conversation_{channel, peer}` / `TurnPromptContext.conversation_{channel, peer}` | `agents::subagent_executor`, `agents::agent_config`, `agents::agent`, `peko_engine::agent_view`, `peko_engine::prompt::context` | ✅ New | Conversation mode for peer-ingress turns: skips the subagent wrapper, loads prior session history, and renders the peer's DM channel + subject into the `{{session_context}}` prompt section |
| `SubagentExecutor::compact_and_execute` / `SubagentRuntime::compact_and_execute` | `agents::subagent_executor`, `tools::builtin::messaging` | ✅ New | `Agent` `action:"compact"` — starts a continuation run that force-compacts first, then processes the prompt; guard stack is `resume_preflight` with `AttachKind::Compact` (no spawned-only gate) |
| `SessionEntry.compact_requested` + `SessionManager`/`MetadataController`/`SessionCore` flag methods + `CompactRequestOutcome` | `peko_session`, `tools::builtin::session` | ❌ Removed | The persisted flag-and-defer machinery; old `sessions.json` files carrying the field still deserialize (no `deny_unknown_fields`) |

### ADR-052 (2026-09-11) — tiered system prompt (D2/D4/D5 prototype slices + D3 fix + D5 T2 project context + D6 workspace-hook prompt sections)

Prototype on branch `adr-052-tiered-system-prompt`; see
ADR-052. New/changed public
items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ExecutionConfig.role_prompt` | `agents::subagent_executor` | ✅ New | D3: the resolved role Markdown body (`SpawnRequest.subagent_config.body`) threaded config → run closure → `execute_subagent_task`, where it replaces the child `AgentConfig.prompt` (spawn + resume). `None` inherits the parent persona |
| `RuntimeContextState` (D2 notice semantics) | `peko_engine::prompt::renderer` | ⚠️ Changed | `take_changed` now decorates re-injections with an `_Updated — replaces the previous "…" section._` notice and retracts a newly-empty section once with `_The "…" section no longer applies._`; `CurrentTime` exempt. Signature unchanged |
| `WorkspaceIdentityPromptHandler` / `IDENTITY_HOOK_PRIORITY` | `principal::identity_prompt` | ✅ New | D4: renders `[identity]` + `[intent]` from `<workspace>/peko.toml` into the `identity` prompt section; cached on the file's `(path, mtime, len)`; registered on the daemon-global core next to the agents/skills catalog handlers |
| `WorkspaceAgentsPromptHandler` / `WorkspaceSkillsPromptHandler` cache keys | `extensions::agent::adapter`, `extensions::skill::prompt` | ⚠️ Changed | Skills additionally key by workspace (ADR-076). D2 cache fix: per-file `(relative_path, mtime, len)` fingerprints replace `(dir_mtime, child_count)` — in-place content edits now invalidate the catalogs |
| `SelfPositionSessionContextHandler` | `principal::child_turns` | ✅ New (crate-internal) | D5: renders the agent's own session slug path + role line into `{{session_context}}`, aggregated above the peers list (priority 110 vs 100) |
| `PrincipalRoutingConfig.peer_agent` / `principal::agent_prompt::resolve_agent_prompt` | `principal::config`, `principal::agent_prompt` | ✅ New | D3: opt-in T1 role for peer-facing turns — names a workspace role file (`agents/<name>.md` / `agents/<name>/AGENT.md`) whose body replaces the root persona in `peer_child_agent_config`; only the prompt body swaps (registry-key invariant kept); unresolvable roles warn + fall back to the root persona |
| `discover_project_instructions` / `PROJECT_INSTRUCTIONS_MAX_BYTES` | `peko_engine::prompt::memory` | ✅ New | D5 (T2): walk up from the run's focus directory to the nearest `AGENTS.md` — no workspace cap; stops after a `.git`-owning directory or at the filesystem root; non-empty only; 32 KiB cap with notice |
| `TurnPromptContext.project_instructions` / `AgenticLoop::build_turn_context` `focus_dir` param | `peko_engine::prompt::context`, `peko_engine::agentic_loop` | ⚠️ Changed | D5 (T2): the loop tracks the last directory a path-bearing tool call touched (per-run state) and the context carries the discovered `(path-label, content)`; `build_turn_context` gains a `focus_dir: Option<&Path>` parameter |
| `SectionSlot::ProjectContext` ("project instructions" tail section) | `peko_engine::prompt::renderer` | ✅ New | D5 (T2): renders `## Project instructions (<path>)` + environment-provided provenance note; full D2 update/retraction semantics (rides once, update notice on project/file change, retracts when leaving all AGENTS.md scopes) |
| `ToolFunnel::render_prompt_sections` | `peko_engine::tooling` (impl: `tools::runtime`) | ⚠️ Changed | Returns `PromptSections` aggregating built-in providers and the turn's `BeforeTurn` sections (ADR-143 D7); retains empty custom sections for retraction |
| `BindSpec.section` + `PromptSection` bind point | `extensions::workspace_hooks` | ❌ Deleted | Retired by ADR-143; `BeforeTurn` with `section` replaces it |
| `RuntimeContextState` custom-section map + `take_changed_custom` | `peko_engine::prompt::renderer` | ✅ New | D6: open `HashMap<String, String>` change tracker for workspace-hook sections; shares the D2 notice-decision helper (`take_changed_cell`) with the fixed slots — notices always on, label = section name. `render_runtime_context` dedupes `registered_prompt_sections` against the built-in dispatches and renders sorted for byte-stable ordering |

### Channel-binding wake collision → queued steering (2026-09-12)

Branch `fix/channel-wake-steering-on-collision`; see the module docs in
`daemon::channel_binding` ("Run-active collision" bullet). A channel wake
that loses `resume_and_execute`'s run-active guard is no longer dropped —
it converts to queued steering in the bound session's daemon-shared inbox,
with a bounded leftover watch that drives successor turns (replies posted
as channel ROOT posts). New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ownership::is_run_active_error` | `session::ownership` | ✅ New | anyhow-chain matcher for the `err_run_active` wording — lets the channel responder distinguish the run-active collision (convert to steering) from generic failures (log-only skip) |
| `SubagentExecutor::inbox_registry` | `agents::subagent_executor` | ✅ New | Accessor for the daemon-shared `InboxRegistry` bound via `with_inbox_registry` (the steering push target) |
| `SubagentExecutor::has_active_run_for_child` | `agents::subagent_executor` | ✅ New | The `resume_preflight` run-active registry check as a probe, keyed by the same canonical child session id (the collision watcher's poll) |

### Channel `via` attribution (2026-09-12)

Same branch. `ChannelEvent::Posted` carries an optional `via` — the
posting agent's session slug path within the author's principal
(attribution only; see DATA_MODEL.md §5¾.2½). New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ChannelEvent::Posted::via` | `peko_protocol::channel` | ✅ New | Optional `Option<String>` on the wire enum (`#[serde(default, skip_serializing_if = "Option::is_none")]`) — old lines and mixed-version peers deserialize to `None`; `None` emits nothing on the wire |
| `PostMsg::via` + `PostMsg::with_via` | `peko_channel::port` | ✅ New | Builder-stamped attribution propagated verbatim onto the persisted `Posted` event (`ChannelStore::post_attributed_with_event`); `root()`/`reply()` default to `None` |

### Channel-activity digest (2026-09-12)

Same branch. A `SessionContextBuild` handler renders unread channel
activity into the `{{session_context}}` tail section, backed by
per-session read positions (see DATA_MODEL.md §5¾.1). New/changed
public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ChannelReadMarks` | `peko_channel::read_marks` | ✅ New | `HashMap<session-id, TaskId>` persisted at `<channel_dir>/read_marks.json`; `path_in`/`load` (missing ⇒ empty)/atomic `save` (tmp + fsync + rename), mirroring `cursors.rs`. Re-exported as `peko_channel::ChannelReadMarks` |
| `ChannelPort::read_mark` / `advance_read_mark` | `peko_channel::port` | ✅ New (defaulted) | Async, defaulted to `Ok(None)` / `Ok(())` so `NoopChannelPort` and in-memory test ports compile unchanged; store-backed impls override |
| `ChannelStore::read_mark` / `advance_read_mark` (+ `channel_dir_for_marks`) | `peko_channel::store` | ✅ New | Inherent methods on the JSONL store; trait-impl overrides delegate to them. `advance_read_mark` is **monotonic** for numeric line ids — a backward page never rewinds the digest position. Dir resolution probes Runtime then Shared |
| `TunnelChannelPort::read_mark` / `advance_read_mark` | `core::tunnel::tunnel_channel_port` | ✅ New | Delegates to the wrapped local store (local-persistence concern; no cross-runtime fan-out) |
| `ChannelDigestSessionContextHandler` / `CHANNEL_DIGEST_HOOK_PRIORITY` | `principal::channel_digest` | ✅ New (crate-internal) | Renders `channel activity since you last read:` — per bound channel (the binding record, or the session's own channel stamp; kind from `meta.json`) a `N new message(s)` header with ≤5 previews (`[via <path>]` else `[<author>]`), an overflow line, and a 2 KiB whole-line cap. First observation adopts the tip and renders nothing; the mark then advances to the max line observed. Registered on the daemon-global core as `principal:channel-digest-context` (priority 90) |
| `ChannelReadTool::execute_with_context` mark advance | `tools::builtin::channel::channel_read` | ⚠️ Changed | On a successful, non-empty page with `ctx.session_id` set, advances the session's read mark to the newest returned line id (best-effort; a persistence failure never fails the read) |

### ADR-058 D1/D2/D3 — origin-signed messaging (2026-09-16)

Branch `docs/adr-058-origin-signed-messaging`. Cross-runtime channel
envelopes migrate from channel security to object security: per-principal
`did:key` keys (D1), a second author signature on every envelope (D2),
and JWS compact serialization with `iat`/`exp` replacing the bespoke
length-prefixed pre-image (D3). Breaking wire change, no compat shim.
New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `Vault::{set,get,delete}_principal_identity_private_key` | `common::vault` | ✅ New | Typed adapters for per-principal ed25519 seeds under the dedicated `principal-identity` namespace (isolated from the runtime key's `identity` first-match reconstruction scan) |
| `PrincipalManager::with_identity_vault` + `identity_vault` field | `principal::manager` | ✅ New | Daemon-wired vault; when attached, genesis mints a per-principal ed25519 keypair, DID = `did:key` of that key (was `did:peko:public:<name>:<hash>`), seed custodied in the vault as `{did}#keys-1`. `generate_identity` now returns `Result<String, _>` (the DID) |
| `jws_sign` / `jws_verify` | `tunnel::tunnel_channel_signature` | ✅ New | Compact JWS (EdDSA, embedded payload, header `{"alg":"EdDSA","typ":"JWS"}`) primitives — byte-interop with the hub's `jose` |
| `ChannelEventPayload` / `ChannelInvitePayload` (+ `CHANNEL_EVENT_PAYLOAD_VERSION` / `CHANNEL_INVITE_PAYLOAD_VERSION`) | `tunnel::tunnel_channel_signature` | ✅ New | The v2 signed payloads (`v`, envelope fields, `event_b64u` / `initial_members_b64u`, `iat`, `exp`) |
| `sign_channel_event` / `sign_channel_invite` | `tunnel::tunnel_channel_signature` | ⚠️ Changed | Now `(runtime_key, author_key: Option<&SigningKey>, fields, iat, exp) -> (String, String)` — both JWS embed the SAME payload segment (D2 binding) |
| `verify_channel_event` / `verify_channel_invite` | `tunnel::tunnel_channel_signature` | ⚠️ Changed | Now `(runtime_key, compact) -> Result<(Payload, payload_segment)>`; checks the version tag and the freshness window (`exp + 30s` leeway, `iat ≤ now + 60s`) |
| `verify_author_signature` | `tunnel::tunnel_channel_signature` | ✅ New | Derives the author key from the `did:key` DID, verifies the JWS, and requires the author's payload segment to be byte-identical to the runtime signature's |
| `CHANNEL_SIGNATURE_DOMAIN` / `CHANNEL_INVITE_SIGNATURE_DOMAIN` / `canonical_pre_image` / `invite_canonical_pre_image` | `tunnel::tunnel_channel_signature` | ❌ Deleted | The v1 bespoke pre-image is replaced by JWS (D3) |
| `PrincipalSigningKeys` / `NoPrincipalKeys`; `CrossRuntimeChannelCtx::principal_keys` | `tunnel::cross_runtime_channel` | ✅ New | Async trait resolving a local principal's `did:key` + vault-backed author signing key for outbound fan-out; `NoPrincipalKeys` = runtime-vouched fallback |
| `TunnelMessage::TunnelChannelEvent::author_signature` / `TunnelChannelInvite::author_signature` (`authorSignature`) | `tunnel::protocol` | ✅ New | Compact JWS by the author principal's key over the same payload segment as `signature`; empty on the legacy runtime-vouched path |
| `TunnelChannelPort::is_remote_member` | `tunnel::tunnel_channel_port` | ✅ New | Delegate to `ChannelStore::is_remote_member`; the dispatcher gates `did:key`-authored events on it (membership claims are now signature-backed) |
| Inbound `TunnelChannelEvent` / `TunnelChannelInvite` handlers | `tunnel::dispatcher` | ⚠️ Changed | Verify the runtime JWS + payload/envelope field consistency, then the D2 author gate: `did:key` authors need a valid author signature + remote membership (events) or `creator_did == source_principal_did` (invites); non-`did:key` authors stay runtime-vouched |
| `VaultPrincipalSigningKeys` | `daemon::state` | ✅ New (crate-internal) | Production `PrincipalSigningKeys` impl: DID lookup via `PrincipalManager`, key load from the vault's `principal-identity` namespace, per-DID cache |

### ADR-061 phase 1 — `ExecuteTool` IPC (2026-09-22)

Branch `feat/agent-workflows`. Synchronous, attributed tool execution for
external workflow processes: the daemon resolves the principal from
`session_key` server-side and resolves principal attribution from it (never from the
wire, fail-closed to deny-all), and executes through the F37 funnel.
Wire shape documented in `DATA_MODEL.md` §13½. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `RequestPacket::ExecuteTool` (`execute_tool`) | `ipc::packet` | ✅ New | `{request_id, tool_name, params, session_key, workspace}` — mirrors `Async action spawn` |
| `ResponsePacket::ToolExecuted` (`tool_executed`) | `ipc::packet` | ✅ New | `{request_id, content, result, success, truncated}` — the funnel's `(display, json, success)` triplet + datagram-budget truncation flag |
| `DaemonClient::execute_tool` | `ipc::client` | ✅ New | Single request/response call mirroring `spawn_async_task`'s structure |
| `ToolRuntime::execute_tool_full_with_workspace` | `engine::tool_runtime` | ✅ New | Triplet-returning execution variant; `execute_tool_with_workspace` now delegates to it |
| `ToolHandler::resolve_execution_attribution` | `ipc::handlers::tool` (crate-internal) | ✅ New | The Async spawn/`ExecuteTool` shared attribution path |
| `peko_workflow` Python SDK (`tools.call`) | `sdks/python/peko_workflow` | ✅ New | Stdlib-only unix-socket client for workflow processes |

### ADR-061 phase 2a — `ModelCall` built-in + `ModelSpec.decisions` (2026-09-23)

Branch `feat/agent-workflows`. One-shot, sessionless inference as a built-in
tool (completion + judgment modes), metered against the calling principal.
Wire shapes documented in `DATA_MODEL.md` §13¾. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `ModelCallTool` / `MODEL_CALL_TOOL_NAME` | `tools::builtin::model_call` | ✅ New | The `ModelCall` built-in (`tool:ModelCall` gate); holds `Weak<PrincipalManager>` for server-side meter + default-model resolution |
| `ModelSpec.decisions` | `peko_providers::spec` | ✅ Extended | Judgment-class opt-in flag (serde-default `false`, hand-edit `models.toml`); mirrored onto IPC `packet::ModelSpec` + the `ModelList` projection |
| `LlmResolver::resolve_api_key` | `peko_providers::resolver` | ✅ Visibility (was private) | Credential resolution for judgment mode — same chain `build_provider` uses |
| `Provider::chat_response_with_options` | `peko_providers::core` | ✅ New | One-shot chat completion with caller-owned `ChatOptions` and `tools: None` on the wire |
| `compute_cost_usd` | `peko_engine::stacked_metered_provider` (re-exported `peko_engine`) | ✅ Visibility (was private) | Shared PricingHint → USD formula for the tool's post-call charge |
| `compute_usage_cost_usd` | `peko_engine::stacked_metered_provider` (re-exported `peko_engine`) | ✅ New (2026-11-06) | Cost of a finished call from its `TokenUsage`: uncached input, cache reads, cache writes, output at their own rates; `compute_cost_usd` stays for projections |
| `PricingHint.cache_read_per_million` / `cache_write_per_million` | `peko_providers::spec` | ✅ New (2026-11-06) | Optional cache prices; unset falls back to `input_per_million`. Mirrored on IPC `ModelPricingHint` and the `ModelList` projection |
| `ToolRuntime::execute_tool_full_with_workspace` | `engine::tool_runtime` | ✅ Extended | Gains `principal_id` / `principal_name` params so `ExecuteTool` carries server-resolved attribution into the funnel |

### ADR-061 phase 2b — `Workflow` runner + run tokens (2026-09-23)

Child executor reconstruction preserves `SubagentExecutor::with_principal_name`
alongside the stable principal id (2026-10-07). Spawned, resumed, peer-ingress
and recursively delegated turns retain the same calling-principal tool context;
`Workflow` no longer loses caller resolution at this boundary. No tool arguments
or wire shapes change.

Branch `feat/agent-workflows`. Agent-authored Python workflows
(`<workspace>/workflows/*.py`) run as subprocesses with PEKO identity env
injected; callbacks authenticate with a per-spawn run token. Wire shapes in
`DATA_MODEL.md` §13½ + §13⅞. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `WorkflowTool` / `WORKFLOW_TOOL_NAME` / `MAX_WORKFLOW_DEPTH` | `tools::builtin::workflow` | ✅ New | The `Workflow` built-in (`tool:Workflow` gate); `Weak<PrincipalManager>` + `Arc<RunTokenRegistry>` handles |
| `WorkspaceWorkflowsPromptHandler` / `WORKFLOW_CATALOG_HOOK_PRIORITY` | `tools::builtin::workflow` | ✅ New | Per-turn `workflows` catalog section (renderer `SectionSlot::Workflows`) |
| `RunTokenRegistry` / `RunTokenEntry` | `ipc::run_tokens` | ✅ New | In-memory `PEKO_RUN_TOKEN` mint/verify with TTL + lazy expiry sweep. **2026-09-23 (caller-awareness):** `RunTokenEntry` gains `caller_session_id: Option<String>` — the tree node the `Workflow` ran from; the `ExecuteTool` handler threads it into `ToolContext.session_id` on validated calls so tree-relative tools classify the workflow caller as that node |
| `CallerAwareSessionTool` (`for_daemon` / `for_agent`) | `tools::builtin::session::caller_aware` | ✅ New (2026-09-23) | `Session` builtin with per-call caller resolution: daemon mode resolves store/meter/inbox per call from `ToolContext` + `PrincipalManager`; agent mode overrides the shared cell when `ctx.session_id` is present, delegates unchanged when absent (loop-path behavior identical) |
| `SessionManagerRuntime::with_current_session` (+ `Clone`) | `session::session_runtime_impl` | ✅ Extended (2026-09-23) | Shallow clone with a fresh per-call caller cell; the `SessionRuntime` port trait is untouched |
| `SpawnRequest.parent_session_id` | `tools::builtin::async_control` | ✅ Extended (2026-09-24) | Per-call parent-session stamp, filled by `AsyncTool` from `ToolContext.session_id`; `AsyncExecutorRuntime::spawn` stamps `parent_session_key` from it first (session-key cell is fallback-only for ctx-less dispatches) |
| `RequestPacket::ExecuteTool.run_token` | `ipc::packet` | ✅ Extended | Optional additive field; validated + session-matched server-side, fail-closed |
| `DaemonClient::execute_tool_with_token` | `ipc::client` | ✅ New | `execute_tool` + `run_token`; the old method delegates with `None` |
| `ToolRuntime::execute_tool_full_with_workspace` | `engine::tool_runtime` | ✅ Extended | Gains `session_id` (the handler threads the packet's `session_key` into `ToolContext`) |

### ADR-063 — async task delivery consolidation (2026-09-27)

Branch `fix/async-task-review`. Closes the async delivery gap (idle
sessions wake on task completion), adds per-principal task ownership and a
concurrency bound, and deletes the dead IPC async-spawn path + legacy
delivery stack. New/changed public items:

| Component | Module | Status | Purpose |
|-----------|--------|--------|---------|
| `AsyncToolConfig.principal_id` / `.deliver_completion` | `async_exec::executor::types` | ✅ Extended | Required `PrincipalId` owner (defaults to `PrincipalId::system()`, visible to no principal); `AsyncExecutorRuntime` shows a task only to its owner; `deliver_completion: false` suppresses the inbox push until `enable_completion_delivery` flips it (router detach). `delivery_mode`/`delivery_target` removed |
| `wake::{install_completion_wake_handler, uninstall_completion_wake_handler, notify_completion_wake, CompletionWakeNotice, CompletionWakeHandler, WAKE_TURN_MARKER}` | `async_exec::executor::wake` | ✅ New | Process-global idle-session wake hook; daemon handler in `daemon::completion_wake` drives the successor turn |
| `executor::{install_shared_inbox_registry, shared_inbox_registry, DEFAULT_MAX_CONCURRENT_TASKS}` | `async_exec::executor` | ✅ New | Process-global daemon inbox registry slot (installed by `AppState::new`); default task concurrency bound |
| `AsyncExecutor::{enable_completion_delivery, with_max_concurrent}` | `async_exec::executor` | ✅ New | Detach-time delivery flip; bound override. (`execute_cancellable` was removed 2026-10-09: background `Bash` spawns through the dispatcher's task body path.) |
| `AsyncExecutor::with_registries` | `async_exec::executor` | ⚠️ Signature | The `queue_manager` parameter is gone with the queue delivery stack |
| `AsyncInboxLike::drain_steering` | `peko_session::async_inbox` | ✅ Extended | Defaulted trait method; `SessionInbox` overrides atomically. Post-run drains no longer destroy completions |
| `AsyncTaskTransport::deliver_on_completion` | `framework::transport::async_transport` | ✅ Extended | Defaulted; `LocalAsyncTransport` delegates to the executor |
| **Removed** | — | ❌ Deleted | `RequestPacket::AsyncSpawn`/`AsyncCancel`, `ResponsePacket::AsyncReceipt` (wire change), `DaemonClient::{spawn_async_task,cancel_async_task}`, `DaemonIpcTransport`, `UnavailableAsyncTransport`, `DaemonTransport`, `ipc::create_transport`, `AsyncResultQueue{,Manager}`, `QueueDelivery`/`ChannelDelivery`/`CallbackDelivery`, `AsyncTaskEventBus`, `ExtensionAsyncTool`, `TaskFileWriter::read`, `AsyncResultDeliveryMode`/`DeliveryTarget`/`SessionMessageType` (+ `async_control` mirrors) |

---

### Scheduled messages (2026-12-03)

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

`daemon::scheduled`: `ScheduledStore` (the file, see DATA_MODEL
"Scheduled messages") and `start`, the task that takes each due message
out of the store and dispatches `principal_send_stream` (a peko) or
`channel_post` (a channel) as `CallerContext::local()` with a sink that
keeps only whether the send went through. A peko send counts as sent
once its message is posted to the conversation
(`ipc::handlers::SEND_ACCEPTED`, set by `run_principal_send` after the
ingress posted, queued or parked it); a channel post once
`channel_posted` comes back. Anything else puts the message back with
the reason as `error`.

## Test Coverage Requirements

### Critical Paths

The following operations must be tested:

1. **Extension Lifecycle**
   - Register extension
   - Enable/disable hooks
   - Invoke hooks
   - Unregister extension

2. **Agent Lifecycle**
   - Create agent
   - Get agent info
   - List agents
   - Delete agent

3. **Provider Operations**
   - Chat with tools
   - Stream responses
   - Token usage tracking

4. **Session Operations**
   - Create session
   - Add messages
   - Branch session
   - Delete session

5. **Tool Operations**
   - Register tools via ToolCatalog
   - Execute built-in tools
   - Execute MCP tools

---

## Related Documentation

- Extension System
- ADR-017: Unified Extension Architecture
- [Data Model](DATA_MODEL.md)

---

*Version 0.1.0 · Post-ADR-017 · Post-Issue-015/020/021 · 2026-07-10*

## ADR-073 dual identity API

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
- `ChannelPort::{known_contacts, remember_contact}` persists explicitly learned
  actor relationships per principal; `known_actors` remains a runtime administration
  inventory, not the Contacts discovery surface.
- `Contacts (list/resolve)` supplies the caller's own profile, current channel
  participants, and explicitly learned principal profiles. Exact local IDs can
  learn hosted principals; unfamiliar Hub principals require a caller-specific
  directory lookup. User/visitor resolution stays within the caller's current
  channel participants. Arguments are strict per action and incomplete or
  local-only Hub directory identities are rejected before registration.
  `ChannelSend.to` accepts either actor alias or a channel ID. The old
  `channel` argument is rejected. Results separate canonical `to` and actual `channel`.
  `ChannelRead.author` accepts either alias and results expose participant profiles.
- `AgentDirectory::{resolve_by_hub_id_as, resolve_by_handle_as}` resolves routing as
  the authenticated requesting principal. Receiver permissions remain authoritative.
- `SessionManager::bind_session_channel` writes only `channel_id`, clearing actor
  stamps. `PeerTurnSurface::peer_surface` returns `(None, channel_id)` for conversations.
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

See ADR-073
for the coordinated pre-launch replacement contract.
