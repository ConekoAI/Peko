//! Peko-desktop Tauri IPC client.
//!
//! The desktop talks to the local daemon over Tauri's IPC. The
//! daemon-side surface is documented in
//! `peko-runtime/docs/architecture/adr/ADR-041-principal-as-container.md`
//! (Principal-as-container) and
//! `ADR-042-no-external-session-concept.md` (no external session surface,
//! §5 terminology map). All IPC and wire-type additions in this file must
//! align with the ADR-042 terminology map: `principal_*` is the public
//! actor surface; `session` is internal storage only and must not appear
//! as a user-facing noun.
//!
//! The pre-#125 `agent_*` and `session_*` IPC variants are gone; this
//! file is the canonical entry point and is kept in lockstep with the
//! runtime's `RequestPacket`/`ResponsePacket` enums.

import type { CommunityOperation, CommunityResults } from "./communities";
import { invoke, Channel } from "@tauri-apps/api/core";
import { t } from "../i18n";

import type {
  AccessPerson,
  AccessRule,
  Answers,
  ApprovalRequest,
  SecretRequest,
  TurnChanges,
  UndoResult,
  BoardItem,
  BoardOp,
  BootState,
  ChannelDetail,
  ChannelEvent,
  ChannelInviteResult,
  ChannelLeaveResult,
  ChannelMembers,
  ChannelSummary,
  CredentialDetail,
  ChatLogPage,
  ModelAddArgs,
  DiscoveredModel,
  ModelLeft,
  ProviderInfo,
  ModelSummary,
  ModelTestResult,
  PlanSignInStarted,
  PlanSignInState,
  ModelUpdateArgs,
  PrincipalExposure,
  PekoRegistration,
  PekoAccess,
  PekoUsage,
  RuntimeConnection,
  Setting,
  UsageLimits,
  UsageQuery,
  UsageReport,
  AccessChange,
  AccessSetResult,
} from "../types";

// ─── Runtimes ───────────────────────────────────────────────────

export async function runtimeList(): Promise<RuntimeConnection[]> {
  return invoke("runtime_list");
}

export async function runtimeAdd(
  id: string,
  name: string,
  pekohubUrl?: string,
): Promise<RuntimeConnection> {
  return invoke("runtime_add", { id, name, pekohub_url: pekohubUrl });
}

export async function runtimeRemove(id: string): Promise<void> {
  return invoke("runtime_remove", { id });
}

export async function runtimeReconnect(id: string): Promise<RuntimeConnection> {
  return invoke("runtime_reconnect", { id });
}

export async function runtimeRename(
  id: string,
  name: string,
): Promise<RuntimeConnection> {
  return invoke("runtime_rename", { id, name });
}

// ─── Daemon ─────────────────────────────────────────────────────
//
// Legacy daemon commands. As of ADR-043 the engine lifecycle is
// owned by the sidecar supervisor; these wrappers remain so the
// pre-#127 callers (StatusBar legacy paths, etc.) keep working
// while we migrate UI surfaces to `engine_*`. New code should use
// the wrappers below this section instead.

// ─── Engine (ADR-043) ────────────────────────────────────────────
//
// Engine commands talk to the sidecar supervisor directly. The
// supervisor is the canonical owner of the bundled `peko` child
// process — its `EngineState` is what the UI should drive the
// header badge and version banners from.

import type { EngineState } from "../types";

export async function engineStatus(): Promise<EngineState> {
  return invoke<EngineState>("engine_status");
}

export async function engineRestart(): Promise<number> {
  return invoke<number>("engine_restart");
}

// ─── Principal (ADR-041) ─────────────────────────────────────────

/**
 * Lightweight summary row for the principal list / sidebar.
 *
 * Mirrors the desktop's `PrincipalSummary` struct in
 * `src-tauri/src/commands/principal.rs` (the desktop projects the
 * runtime's full `PrincipalSummary` down to this lightweight shape).
 */
export interface PrincipalSummary {
  /** Its handle: unique on its computer, in its PekoHub address. */
  name: string;
  /**
   * The name people see (runtime ADR-142 D7); absent shows the handle.
   * Use `pekoTitle` to show it.
   */
  displayName?: string | null;
  /** The runtime's stable local id (`prin_…`); empty from older runtimes. */
  localId?: string;
  /** An emoji or short monogram, if set. */
  avatar?: string | null;
  /**
   * Its PekoHub ID once it is on PekoHub; null while it is only on this
   * computer, whatever `exposure` says it should be.
   */
  hubId?: string | null;
  exposure: PrincipalExposure;
  status: string;
  description?: string;
  preferredModelId?: string;
  owner: string;
  runtimeId: string;
  /**
   * Genesis pipeline state (peko-runtime ADR-054). Mirrors the Rust
   * `PrincipalSummary.boot_state` field (serde-renamed to camelCase
   * on the wire). Optional: runtimes older than the genesis pipeline
   * omit it — treat an absent value as `organized`.
   */
  bootState?: BootState;
}

/**
 * PR #3: thread `runtimeId` through every principal invoke so the
 * multi-runtime IPC layer can route to the correct transport. The
 * desktop-side default keeps every existing JS caller
 * backward-compatible — `runtimeId` is optional; omitted / undefined
 * / `"local"` all resolve to the local IPC client.
 */
export type RuntimeId = string | null | undefined;

export async function principalList(
  runtimeId?: RuntimeId,
): Promise<PrincipalSummary[]> {
  return invoke<PrincipalSummary[]>("principal_list", {
    runtimeId: runtimeId ?? null,
  });
}

/**
 * Look up a single Principal by name. Returns `null` on a miss —
 * the runtime surfaces misses as `{principal: null}` envelopes,
 * never as errors.
 */
export async function principalGet(
  name: string,
  runtimeId?: RuntimeId,
): Promise<PrincipalSummary | null> {
  return invoke<PrincipalSummary | null>("principal_get", {
    name,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * Create a new Principal on the active local runtime. Thin proxy
 * over the runtime's `principal_create` IPC variant (peko-runtime PR
 * #185); the runtime persists the workspace, `agents/primary.md`,
 * `principal.toml`, and registers the principal in the in-memory
 * manager.
 *
 * Model-first migration: every new Principal must be pinned to a
 * configured model. `modelId` is forwarded as `model_id` to the
 * runtime command.
 *
 * Genesis (ADR-054): `peko create` now blocks through the genesis
 * boot sequence, so this invoke can take minutes to settle. The returned summary may still carry
 * `bootState: "genesis_pending"` when the runtime returns early —
 * callers should keep polling `principal_get` until `organized`
 * (`usePrincipalCreate` does this automatically).
 */
export interface PrincipalCreateRequest {
  name: string;
  description?: string;
  modelId: string;
  /**
   * A seed's TOML text (ADR-060), e.g. a `.seed.toml` from PekoHub: the
   * peko grows from it with a fresh identity that you own. `modelId` and
   * `description` override the seed's.
   */
  seed?: string;
  /**
   * The person read what the seed brings (`seedContents`: its setup steps
   * and files) and agreed to it. Without it such a seed is refused: it
   * changes this computer.
   */
  acceptSetup?: boolean;
  runtimeId?: RuntimeId;
}

/** One file a seed carries. */
export interface SeedFile {
  path: string;
  /** Bytes of text. */
  size: number;
  /** Its text, when it names something this computer will run. */
  content: string | null;
}

/** What a seed brings beyond a definition. */
/**
 * One shell command a seed runs before the new peko's first turn (its
 * `[bootstrap]` table): every shell's text, with what runs here apart.
 */
export interface SeedCommand {
  name: string;
  /** What runs on this computer; `null` when the step has nothing for it. */
  here: string | null;
  /** The shell `here` runs in: `Bash` or `PowerShell`. */
  shell: string;
  /** What the step runs on other systems, in `otherShell`. */
  elsewhere: string | null;
  otherShell: string;
  /** The peko secrets the command is given, by name. */
  secrets: string[];
}

export interface SeedContents {
  /** Setup steps the new peko will carry out. */
  steps: string[];
  /** Files written into its folder. */
  files: SeedFile[];
  /** Shell commands run before anything else, in order. */
  commands?: SeedCommand[];
  /** The commands end setup: no model is used. */
  commandsFinish?: boolean;
}

/** What a seed will do to this computer; both lists empty when nothing. */
export async function seedContents(seed: string): Promise<SeedContents> {
  return invoke<SeedContents>("seed_contents", { seed });
}

/** One thing a peko did on its first turn. */
export interface SetupStep {
  callId: string;
  tool: string;
  line: string;
  /** `null` while it is still running; `"ok"` when it worked. */
  outcome: string | null;
}

/** One of the seed's shell commands and how it stands. */
export interface BootstrapStep {
  name: string;
  /** `ok` | `skipped` (nothing for this computer) | `failed` | `pending`. */
  status: string;
  exitCode: number | null;
  /** Why it failed, in a line. */
  note: string | null;
  /** The end of what it printed, secret values taken out. */
  output: string | null;
}

/** One setup step from the peko's seed and how it stands. */
export interface SetupResult {
  step: string;
  status: "ready" | "failed" | "pending" | string;
  /** How it checked, or why it failed and what to do. */
  note: string | null;
}

/** How a peko's first turn and its setup steps are going. */
export interface SetupStatus {
  /** False once the first turn is over (done, or stopped). */
  settingUp: boolean;
  /** Whether there is something to stop right now. */
  running: boolean;
  /** The setup steps its seed listed. */
  setup: string[];
  steps: SetupStep[];
  /** Its own report of how setup went, once written. */
  report: string | null;
  /** `none` | `pending` | `running` | `done`; empty when not known. */
  setupState: string;
  /** Each setup step with its result; empty when not known. */
  results: SetupResult[];
  /**
   * The shell commands its seed runs before its first turn, in order;
   * absent or empty for a peko with none.
   */
  bootstrap?: BootstrapStep[];
  /** Why its first turn last failed, while nothing will run it again. */
  firstTurnError?: string | null;
  /**
   * The model its turns need and this computer doesn't have: the id it is
   * set to, or `""` when it is set to none. Absent when its model is here,
   * and from engines that don't say.
   */
  missingModel?: string | null;
}

/** `null` for a remote peko, or when nothing can be said about it. */
export async function principalSetupStatus(
  name: string,
  runtimeId?: RuntimeId,
): Promise<SetupStatus | null> {
  return invoke<SetupStatus | null>("principal_setup_status", {
    name,
    runtimeId: runtimeId ?? null,
  });
}

/** Have a peko go through its setup steps again. */
export async function principalSetupRun(name: string, runtimeId?: RuntimeId): Promise<void> {
  return invoke<void>("principal_setup_run", { name, runtimeId: runtimeId ?? null });
}

/**
 * Stop what a peko is doing on its own (its first turn, or scheduled
 * work). Resolves to whether there was something to stop.
 */
export async function principalStopSetup(name: string, runtimeId?: RuntimeId): Promise<boolean> {
  return invoke<boolean>("principal_stop_setup", { name, runtimeId: runtimeId ?? null });
}

export async function principalCreate(
  req: PrincipalCreateRequest,
): Promise<PrincipalSummary> {
  return invoke<PrincipalSummary>("principal_create", {
    name: req.name,
    description: req.description ?? null,
    modelId: req.modelId,
    seed: req.seed ?? null,
    acceptSetup: req.acceptSetup ?? null,
    runtimeId: req.runtimeId ?? null,
  });
}

export interface PrincipalUpdateRequest {
  name: string;
  description?: string;
  status?: string;
  exposure?: string;
  preferredModelId?: string;
  /** A preset (`garden:aloe`), an emoji or short monogram; `""` clears it. */
  avatar?: string;
  /** The name people see; `""` goes back to the handle (runtime ADR-142 D7). */
  displayName?: string;
  runtimeId?: RuntimeId;
}

/**
 * Make `image` (standard base64 of the cropped picture) the peko's own
 * picture (runtime ADR-137): the engine scales it to 256×256, keeps it,
 * and names it in the peko's avatar as `img:<hash>`.
 */
export async function principalAvatarSet(name: string, image: string): Promise<PrincipalSummary> {
  return invoke<PrincipalSummary>("principal_avatar_set", { name, image });
}

/** Where the engine may find a picture (runtime ADR-137 D4). */
export interface AvatarSource {
  /** A peko on this computer. */
  name?: string | null;
  /** A peko elsewhere: its signing DID, its computer, its PekoHub ID. */
  principalDid?: string | null;
  runtimeId?: string | null;
  hubId?: string | null;
  /** A public peko: PekoHub's copy may stand in. */
  public?: boolean;
}

/** The picture named `hash` as a `data:` URL, or `null` when it can't be had now. */
export function avatarGet(hash: string, source: AvatarSource = {}): Promise<string | null> {
  return invoke<string | null>("avatar_get", {
    req: {
      hash,
      name: source.name ?? null,
      principalDid: source.principalDid ?? null,
      runtimeId: source.runtimeId ?? null,
      hubId: source.hubId ?? null,
      public: source.public ?? false,
    },
  });
}

export async function principalUpdate(
  req: PrincipalUpdateRequest,
): Promise<PrincipalSummary> {
  // The Rust command takes one struct argument named `req`, so the
  // fields travel inside it (flat keys fail Tauri's argument check).
  return invoke<PrincipalSummary>("principal_update", {
    req: {
      name: req.name,
      description: req.description ?? null,
      status: req.status ?? null,
      exposure: req.exposure ?? null,
      preferredModelId: req.preferredModelId ?? null,
      avatar: req.avatar ?? null,
      displayName: req.displayName ?? null,
      runtimeId: req.runtimeId ?? null,
    },
  });
}

export async function principalRemove(
  name: string,
  runtimeId?: RuntimeId,
): Promise<boolean> {
  return invoke<boolean>("principal_remove", {
    name,
    runtimeId: runtimeId ?? null,
  });
}

// ─── `.peko` package export / import (ADR-056) ───────────────────
//
// A `.peko` package is a full-existence export of a principal —
// workspace, memory, and private keys. Export writes the package to
// `output` (a file path chosen via the save dialog, conventionally
// `<name>.peko`); import wakes a principal from a package at `path`.
// After a local import the runtime requires a `principal_reload` so
// its in-memory manager picks up the restored directory.

/**
 * Export a principal's full existence to a `.peko` package at
 * `output`. The package contains the principal's private keys — the
 * UI surfaces a sensitivity warning before calling this.
 */
export async function principalExport(args: {
  name: string;
  output: string;
}): Promise<unknown> {
  return invoke("principal_export", {
    name: args.name,
    output: args.output,
  });
}

/** One hook or MCP server definition listed by an import preview. */
export interface ImportExecutable {
  id: string;
  path: string;
  definition: string;
}

/** `principal_import_previewed`, passed through (snake_case). */
export interface ImportPreview {
  name: string;
  version: string;
  did: string;
  description: string | null;
  agents: string[];
  inventory: {
    did: string;
    file_count: number;
    hooks: ImportExecutable[];
    mcp_servers: ImportExecutable[];
    skills: string[];
    executable_files: string[];
  };
  manifest_checksum: string;
  validation_errors: string[];
  validation_warnings: string[];
}

/**
 * Read a `.peko` package at `path` without importing it: what it is
 * and everything in it that can run. `rotateKeys` imports it as a new
 * peko with a fresh identity; without it, a package of a peko already
 * hosted here is refused.
 */
export async function principalImportPreview(args: {
  path: string;
  rotateKeys?: boolean;
}): Promise<ImportPreview> {
  return invoke<ImportPreview>("principal_import_preview", {
    filePath: args.path,
    name: null,
    rotateKeys: args.rotateKeys ?? false,
    runtimeId: null,
  });
}

/**
 * Import (wake) a principal from a `.peko` package at `path`, after
 * the user reviewed `principalImportPreview`. `manifestChecksum` is
 * the preview's; the runtime refuses the import if the package
 * changed in between. The Tauri command follows a successful import
 * with `principal_reload` itself, so the peko is live daemon-side when
 * this resolves. Keyless packages reject with the runtime's "ground it
 * with `peko create`" guidance, verbatim.
 */
export async function principalImport(args: {
  path: string;
  manifestChecksum: string;
  rotateKeys?: boolean;
}): Promise<unknown> {
  return invoke("principal_import", {
    filePath: args.path,
    name: null,
    expectedManifestChecksum: args.manifestChecksum,
    rotateKeys: args.rotateKeys ?? false,
    runtimeId: null,
  });
}

/**
 * Send a non-streaming message to a Principal and return the
 * supervisor's final answer.
 */
export async function principalSend(
  name: string,
  message: string,
  runtimeId?: RuntimeId,
): Promise<string> {
  return invoke<string>("principal_send", {
    name,
    message,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * Result of a streaming send. `requestId` is the runtime correlation
 * id for the run. `content` is empty when the message was queued
 * behind a running turn (see the `queued` stream event).
 */
export interface PrincipalSendStreamResult {
  requestId: number;
  content: string;
}

/**
 * Stream event payload from `principalSendStream`. Mirrors the Rust
 * `ChatStreamMsg` enum (tagged `kind: "chunk" | "iteration"`):
 *
 * - `chunk`     — assistant text delta for the current iteration.
 * - `iteration` — content-free boundary marker; emitted at the start
 *                 of every agentic loop iteration. The frontend uses
 *                 it to break chat bubbles between iterations and
 *                 drive the "Thinking…" pill. The counter starts at 1.
 */
export type ChatStreamMsg =
  | { kind: "chunk"; delta: string }
  | { kind: "iteration"; iteration: number }
  /** The peko was busy; the message was queued for its running turn. */
  | { kind: "queued"; message: string }
  /** A tool call started; `input` (owner only) is a short redacted summary. */
  | { kind: "toolStart"; toolId: string; name: string; input: string | null }
  /** A tool call finished; `output` (owner only) is a short redacted excerpt. */
  | {
      kind: "toolEnd";
      toolId: string;
      name: string;
      success: boolean;
      durationMs: number;
      output: string | null;
    }
  /** A thinking (reasoning) delta; owner only. */
  | { kind: "thinking"; delta: string }
  /** Sent once per finished run. */
  | {
      kind: "runSummary";
      iterations: number;
      totalTokens: number | null;
      toolErrors: { toolName: string | null; errorMessage: string }[];
    };

/**
 * Send a streaming message to a Principal. Each supervisor event
 * (chunk delta or iteration boundary) is pushed to `onEvent` as it
 * arrives; the resolved promise carries the full final answer plus
 * the runtime correlation id.
 *
 * `requestId` is supplied by the caller (see `nextRequestId` in
 * `usePrincipals`) so concurrent streams never share an id. Sending
 * while the peko is already working on this thread is how the user
 * steers it: the runtime queues the message for the running turn and
 * this call settles at once with a `queued` event.
 */
export async function principalSendStream(
  name: string,
  message: string,
  requestId: number,
  onEvent: (msg: ChatStreamMsg) => void,
  runtimeId?: RuntimeId,
  overrideModel?: string,
  attachments?: string[],
  answers?: Answers,
  /** The DM message this one replies to, by `msg_id` (runtime ADR-126). */
  replyTo?: string | null,
  /**
   * The conversation of yours this message is about, and one message
   * in it when it names one (runtime ADR-155 D3): the peko is told
   * which. A local peko only.
   */
  about?: MessageRef | null,
): Promise<PrincipalSendStreamResult> {
  const channel = new Channel<ChatStreamMsg>();
  channel.onmessage = onEvent;
  return invoke<PrincipalSendStreamResult>("principal_send_stream", {
    name,
    message,
    requestId,
    onEvent: channel,
    runtimeId: runtimeId ?? null,
    // A configured model id for this message only; omitted = the
    // peko's own model. Local runtime only.
    overrideModel: overrideModel ?? null,
    // Absolute paths; the engine copies each file into the peko's
    // workspace (ADR-088). Local runtime only.
    attachments: attachments ?? [],
    // Answers to a message's questions (ADR-114); `message` is their
    // readable text.
    answers: answers ?? null,
    replyTo: replyTo ?? null,
    about: about ?? null,
  });
}

/**
 * Put your `emoji` on a message in your DM with a peko, or take it off
 * (runtime ADR-126). `channel` is the DM (`ChatLogPage.channel`).
 */
export async function principalReact(
  name: string,
  runtimeId: RuntimeId | undefined,
  channel: string | null | undefined,
  to: string,
  emoji: string,
  remove = false,
): Promise<void> {
  return invoke<void>("principal_react", {
    name,
    runtimeId: runtimeId ?? null,
    channel: channel ?? null,
    to,
    emoji,
    remove,
  });
}

/** Put your `emoji` on a message in a group or DM, or take it off (runtime ADR-126). */
export async function channelReact(
  channelId: string,
  to: string,
  emoji: string,
  remove = false,
): Promise<void> {
  return invoke<void>("channel_react", { channelId, to, emoji, remove });
}

/**
 * What a message to one of your pekos is about (runtime ADR-155 D3): a
 * conversation of yours, and one message in it when `msgId` names one.
 */
export interface MessageRef {
  channelId: string;
  msgId?: string | null;
}

/**
 * A note on one message that only you see (runtime ADR-155 D1): written
 * by one of your pekos or by you, kept on this computer, never sent to
 * the other people in the conversation.
 */
export interface Annotation {
  id: string;
  /** The `msg_id` of the message it is on. */
  on: string;
  /** A few words saying what it is ("English"), if any. */
  label?: string | null;
  text: string;
  /** Who wrote it: a peko (`principal:local:<id>`) or you (`user:local:local`). */
  by: string;
  byName?: string | null;
  /** When it was written (ISO). */
  at: string;
}

/** A conversation's notes, oldest first, and their revision. */
export interface Annotations {
  rev: number;
  annotations: Annotation[];
}

/** What a write or a removal did, and the revision after it. */
export interface Annotated {
  rev: number;
  annotation?: Annotation | null;
  removed?: Annotation | null;
}

/** The notes on a conversation's messages. */
export async function channelAnnotations(channelId: string): Promise<Annotations> {
  return invoke<Annotations>("channel_annotations", { channelId });
}

/**
 * Write a note of your own on the message `on`. Your note with the same
 * label on the same message is replaced.
 */
export async function channelAnnotate(
  channelId: string,
  on: string,
  text: string,
  label: string | null = null,
): Promise<Annotated> {
  return invoke<Annotated>("channel_annotate", { channelId, on, label, text, remove: false, id: null });
}

/** Remove a note by its id, whoever wrote it. */
export async function channelAnnotationRemove(channelId: string, id: string): Promise<Annotated> {
  return invoke<Annotated>("channel_annotate", {
    channelId,
    on: null,
    label: null,
    text: null,
    remove: true,
    id,
  });
}

/** When a peko sitting in reads: what other people write, or your messages too. */
export type SitInOn = "others" | "all";

/**
 * A peko of yours sitting in on a conversation (runtime ADR-155 D4): it
 * reads the messages as they arrive and writes notes only you see. It is
 * not a member and posts nothing there.
 */
export interface SitIn {
  /** The peko sitting in; absent when no one does. */
  peko?: { localId: string; name: string } | null;
  /** `off` when no one sits in. */
  on: SitInOn | "off";
  /** Your words for what it does here; empty with none. */
  brief: string;
}

/** Who sits in on a conversation, and your words for it. */
export async function channelSitIn(channelId: string): Promise<SitIn> {
  return invoke<SitIn>("channel_sit_in", { channelId });
}

/**
 * Have a peko sit in (`on`: `others` or `all`), change how it does, or
 * end it (`off`). Without `principal` it is the peko already sitting in;
 * without `brief` your stored words are kept. Rejects with the engine's
 * reason, as a sentence.
 */
export async function channelSitInSet(
  channelId: string,
  change: { principal?: string | null; on: SitInOn | "off"; brief?: string | null },
): Promise<SitIn> {
  return invoke<SitIn>("channel_sit_in_set", {
    channelId,
    principal: change.principal ?? null,
    on: change.on,
    brief: change.brief ?? null,
  });
}

/** A local peko's usage this cycle (tokens, requests, spend) and limits. */
/**
 * Rename a local peko (runtime ADR-142). Rejects with the runtime's reason:
 * `[busy] …` while it works, `[conflict] …` when the name is taken.
 */
export async function principalRename(name: string, newName: string): Promise<unknown> {
  return invoke("principal_rename", { name, newName });
}

/**
 * Change a local peko's access matrix (runtime ADR-134): `changes` as the
 * `Access` tool takes them. A change that carries a risk is applied only
 * with `confirm`; otherwise the answer says it needs confirming.
 */
export async function accessSet(
  name: string,
  changes: AccessChange[],
  confirm = false,
): Promise<AccessSetResult> {
  return invoke<AccessSetResult>("peko_access_set", { name, changes, confirm });
}

/** This computer's usage record summed for `query` (runtime ADR-141). */
export async function usageReport(query: UsageQuery): Promise<UsageReport> {
  return invoke<UsageReport>("usage_report", {
    from: query.from,
    to: query.to,
    tz: query.tz ?? null,
    by: query.by,
    peko: query.peko ?? null,
    model: query.model ?? null,
  });
}

export async function principalUsage(name: string, runtimeId = "local"): Promise<PekoUsage> {
  return invoke<PekoUsage>("principal_usage", {
    name,
    runtimeId: runtimeId === "local" ? null : runtimeId,
  });
}

/** Replace a local peko's limits; resolves to the usage now in force. */
export async function principalSetLimits(name: string, config: UsageLimits): Promise<PekoUsage> {
  return invoke<PekoUsage>("principal_set_limits", { name, config });
}

/** What a local peko's visitors reach (ADR-113). Owner only. */
export async function principalAccess(name: string): Promise<PekoAccess> {
  return invoke<PekoAccess>("principal_access", { name });
}

/**
 * Replace what a local peko's visitors reach: `visitors` for everyone,
 * `people` as the whole set of per-person rules. Resolves to the rules
 * now in force; rejects with the runtime's reason when refused.
 */
export async function principalSetAccess(
  name: string,
  visitors: AccessRule,
  people: AccessPerson[],
): Promise<PekoAccess> {
  return invoke<PekoAccess>("principal_set_access", {
    name,
    visitors,
    people: people.map(({ address, rule }) => ({ address, rule })),
  });
}

/**
 * Ask for a file or folder to share; resolves to its path relative to
 * `workspace` (a folder ends in `/`), `null` if cancelled, or
 * `"outside"` when it is not inside the peko's folder.
 */
export async function pickSharedPath(
  workspace: string,
  directory: boolean,
): Promise<string | null | "outside"> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({ multiple: false, directory, defaultPath: workspace });
  if (!picked || Array.isArray(picked)) return null;
  return relativeTo(workspace, picked, directory);
}

/** `path` relative to `root`, `"outside"` when it is not inside it. */
export function relativeTo(root: string, path: string, directory: boolean): string | "outside" {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const base = norm(root);
  const full = norm(path);
  if (!full.startsWith(`${base}/`)) return "outside";
  const rel = full.slice(base.length + 1);
  return directory ? `${rel}/` : rel;
}

/** The request as the engine sends it (snake_case). */
interface WireApproval {
  id: string;
  actor: string;
  actor_name?: string | null;
  trust: string;
  summary: string;
  reason: string;
  created_at: string;
  expires_at: string;
  kind?: string | null;
  group?: string | null;
}

/**
 * The approval requests waiting for a peko's owner, oldest first. A peko on
 * another of your computers (`runtimeId = hub:…`) is asked through its host.
 */
export async function principalApprovals(
  name: string,
  runtimeId = "local",
): Promise<ApprovalRequest[]> {
  const wire = await invoke<WireApproval[]>("principal_approvals", {
    name,
    runtimeId: runtimeId === "local" ? null : runtimeId,
  });
  return wire.map((a) => ({
    id: a.id,
    actor: a.actor,
    actorName: a.actor_name ?? null,
    trust: a.trust,
    summary: a.summary,
    reason: a.reason,
    createdAt: a.created_at,
    expiresAt: a.expires_at,
    kind: a.kind ?? null,
    group: a.group ?? null,
  }));
}

/** Approve (`always`: and remember it) or deny; resolves to what happened. */
export async function principalDecideApproval(params: {
  name: string;
  id: string;
  approve: boolean;
  always?: boolean;
  /** The peko's runtime; a peko elsewhere is decided on its host. */
  runtimeId?: string;
}): Promise<string> {
  const runtimeId = params.runtimeId ?? "local";
  return invoke<string>("principal_decide_approval", {
    name: params.name,
    id: params.id,
    approve: params.approve,
    always: params.always ?? false,
    runtimeId: runtimeId === "local" ? null : runtimeId,
  });
}

/** A turn's changes as the engine sends them (snake_case). */
interface WireTurnChanges {
  turn: string;
  updated_at: string;
  files: { path: string; change: string }[];
  shell: boolean;
  undone_at?: string | null;
}

/**
 * Recent turns in your DM with a peko on this computer that changed files
 * (runtime ADR-117), newest first. A peko elsewhere lists none.
 */
export async function principalTurnChanges(name: string, runtimeId = "local"): Promise<TurnChanges[]> {
  const wire = await invoke<WireTurnChanges[]>("principal_turn_changes", {
    name,
    runtimeId: runtimeId === "local" ? null : runtimeId,
  });
  return wire.map((t) => ({
    turn: t.turn,
    updatedAt: t.updated_at,
    files: t.files.map((f) => ({ path: f.path, change: f.change as TurnChanges["files"][number]["change"] })),
    shell: t.shell,
    undoneAt: t.undone_at ?? null,
  }));
}

/** Undo one turn's file changes; resolves to what was put back and what was left. */
export async function principalUndoTurn(params: { name: string; turn: string }): Promise<UndoResult> {
  return invoke<UndoResult>("principal_undo_turn", { name: params.name, turn: params.turn });
}

/** A secret request as the engine sends it (snake_case). */
interface WireSecretRequest {
  id: string;
  secret: string;
  kind: string;
  why: string;
  created_at: string;
  expires_at: string;
}

/**
 * The secrets a peko on this computer asked you for (runtime ADR-116),
 * oldest first. A peko on another computer lists none: a secret is given
 * only on the computer that runs it.
 */
export async function principalSecretRequests(
  name: string,
  runtimeId = "local",
): Promise<SecretRequest[]> {
  const wire = await invoke<WireSecretRequest[]>("principal_secret_requests", {
    name,
    runtimeId: runtimeId === "local" ? null : runtimeId,
  });
  return wire.map((r) => ({
    id: r.id,
    secret: r.secret,
    kind: r.kind,
    why: r.why,
    createdAt: r.created_at,
    expiresAt: r.expires_at,
  }));
}

/**
 * One thing you ask of your peko's browser (runtime ADR-119): `state`,
 * `frame`, `control`, `input`, `open`. A peko on another of your
 * computers is asked through its host.
 */
export async function principalBrowser(
  name: string,
  runtimeId: string,
  verb: string,
  args: Record<string, unknown> = {},
): Promise<unknown> {
  return invoke<unknown>("principal_browser", {
    name,
    runtimeId: runtimeId === "local" ? null : runtimeId,
    verb,
    args,
  });
}

/** Save the value for a secret request, or decline it; resolves to what happened. */
export async function principalAnswerSecret(params: {
  name: string;
  id: string;
  value?: string;
  decline?: boolean;
}): Promise<string> {
  return invoke<string>("principal_answer_secret", {
    name: params.name,
    id: params.id,
    value: params.value ?? null,
    decline: params.decline ?? false,
  });
}

/** Ask for files to attach; resolves to their paths (none if cancelled). */
export async function pickAttachments(): Promise<string[]> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({ multiple: true, directory: false, title: t("common.attachFiles") });
  if (!picked) return [];
  return Array.isArray(picked) ? picked : [picked];
}

/**
 * Save a pasted file (it has no path on disk) so it can be attached;
 * resolves to the saved file's path.
 */
export async function attachmentStage(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  const extension = file.type.split("/")[1]?.replace("jpeg", "jpg") ?? "bin";
  const name = file.name && file.name !== "image.png" ? file.name : `pasted.${extension}`;
  return invoke<string>("attachment_stage", { name, data: btoa(binary) });
}

/** An attached image as a `data:` URL, for its thumbnail. */
export async function attachmentPreview(path: string): Promise<string> {
  return invoke<string>("attachment_preview", { path });
}

/** A thumbnail, as a `data:` URL, for an image chosen for the next message. */
export async function attachmentPendingPreview(path: string): Promise<string> {
  return invoke<string>("attachment_pending_preview", { path });
}

/**
 * Save messages picked in a chat as one file (issue #817): the system's
 * save dialog asks where. With no `files` the messages are written there
 * as one JSON file; with files, a zip of the transcript, the same JSON
 * and the files. Resolves to the path written, or `null` when the dialog
 * was cancelled.
 */
export async function messagesExport(
  suggestedName: string,
  content: {
    transcript: string;
    data: string;
    /** Each file's name in the export and the engine's copy of it. */
    files: { name: string; path: string }[];
  },
): Promise<string | null> {
  return invoke<string | null>("messages_export", { suggestedName, ...content });
}

/** Open an attached file with the system's default app. */
export async function attachmentOpen(path: string): Promise<void> {
  await invoke("attachment_open", { path });
}

/** Where the page wants the Mac's video player, in CSS pixels. */
export interface VideoPlace {
  x: number;
  y: number;
  width: number;
  height: number;
  pageWidth: number;
  pageHeight: number;
}

/** A copy of an attached sound that the window can play (Mac only). */
export async function soundConvert(path: string): Promise<string> {
  return invoke("sound_convert", { path });
}

/** Play an attached video in the Mac's own player, over the window. */
export async function videoOpen(id: number, path: string, place: VideoPlace): Promise<void> {
  await invoke("video_open", { id, path, place });
}

export async function videoPlace(id: number, place: VideoPlace): Promise<void> {
  await invoke("video_place", { id, place });
}

export async function videoClose(id: number): Promise<void> {
  await invoke("video_close", { id });
}

/**
 * Follow the caller's thread with `name` live. `onMessage` receives
 * each new DM row (raw `principal_log` message shape). Returns a
 * function that stops the watch.
 */
export async function principalLogWatch(
  name: string,
  peer: string | undefined,
  sinceCursor: string | null,
  onMessage: (message: unknown) => void,
  runtimeId?: RuntimeId,
): Promise<() => void> {
  const channel = new Channel<unknown>();
  channel.onmessage = onMessage;
  // A remote peko (`hub:…`) is followed through the DM this computer's
  // runtime holds with it (runtime ADR-090).
  const watchId = await invoke<number>("principal_log_watch_start", {
    name,
    peer: peer ?? null,
    sinceCursor,
    onMessage: channel,
    runtimeId: runtimeId ?? null,
  });
  return () => {
    void invoke("principal_log_watch_stop", { watchId });
  };
}

type WireSubject =
  | string
  | { kind?: string; id?: string; did?: string; value?: string };

/** Normalize runtime Subject values to the tagged strings used by the UI. */
function subjectToString(subject: WireSubject): string {
  if (typeof subject === "string") return subject;
  const kind = subject.kind ?? "subject";
  const id = subject.id ?? subject.did ?? subject.value ?? "";
  return id ? `${kind}:${id}` : kind;
}

/** The page envelope as the engine sends it (snake_case). */
type WireLogPage = ChatLogPage & {
  next_cursor?: string | null;
  has_more?: boolean;
  run_failure?: { at: string; kind: string; message: string; next_attempt_at?: string | null };
};

function normalizePrincipalLog(response: ChatLogPage): ChatLogPage {
  // The engine names the paging fields `next_cursor` / `has_more`; read
  // as camelCase they were always undefined, so older pages were
  // unreachable.
  const wire = response as WireLogPage;
  return {
    ...response,
    nextCursor: wire.nextCursor ?? wire.next_cursor ?? null,
    hasMore: wire.hasMore ?? wire.has_more ?? false,
    runFailure: wire.run_failure
      ? {
          at: wire.run_failure.at,
          kind: wire.run_failure.kind,
          message: wire.run_failure.message,
          nextAttemptAt: wire.run_failure.next_attempt_at ?? null,
        }
      : null,
    peer: subjectToString(response.peer as WireSubject),
    messages: response.messages.map((message) => ({
      ...message,
      sender: subjectToString(message.sender as WireSubject),
    })),
  };
}

/**
 * Read a peer's conversation thread with a Principal (ADR-042).
 *
 * `peer` is the Subject string (`user:alice`, `principal:<did>`). Pass
 * `undefined` to read the principal's owner-root view. The runtime
 * enforces the privacy contract — see
 * `peko-runtime/docs/architecture/adr/ADR-042-no-external-session-concept.md`.
 *
 * Pass `cursor` (returned as `nextCursor` on a prior call) to walk
 * older messages; combine with `limit` for paging. The runtime
 * caps `limit` at 1000; the desktop reads one page at a time so
 * the chat UI can reconcile streamed replies with persisted history.
 */
export async function principalLog(params: {
  name: string;
  peer?: string;
  limit?: number;
  sinceSecs?: number;
  cursor?: string | null;
  runtimeId?: RuntimeId;
}): Promise<ChatLogPage> {
  return normalizePrincipalLog(
    await invoke<ChatLogPage>("principal_log", {
      name: params.name,
      peer: params.peer ?? null,
      limit: params.limit ?? null,
      since_secs: params.sinceSecs ?? null,
      cursor: params.cursor ?? null,
      runtimeId: params.runtimeId ?? null,
    }),
  );
}

// ─── PR #3: new status / exposure / permission commands ──────────────────────
//
// These mirror the Rust `principal_set_status` / `principal_register`
// / `principal_grant_permission` / `principal_revoke_permission` /
// `principal_permissions` commands. They are local-only — passing a
// remote runtime_id returns an error from the Rust side.

export async function principalSetStatus(
  args: { name: string; status: string; runtimeId?: RuntimeId },
): Promise<unknown> {
  return invoke("principal_set_status", {
    name: args.name,
    status: args.status,
    runtimeId: args.runtimeId ?? null,
  });
}

/**
 * Set a local peko's PekoHub registration (ADR-081). Rejects with an
 * `[exposure_conflict]`-prefixed message when the hub already has this
 * peko registered from another runtime.
 */
export async function principalRegister(args: {
  name: string;
  registration: PekoRegistration;
  runtimeId?: RuntimeId;
}): Promise<unknown> {
  return invoke("principal_register", {
    name: args.name,
    exposure: args.registration,
    runtimeId: args.runtimeId ?? null,
  });
}

/** A permission a peko's owner can grant (runtime `Permission`). */
export type PekoPermission = "chat" | "view_settings" | "manage_settings" | "trusted";

/**
 * Runtime `PermissionGrant`, passed through unchanged (snake_case);
 * actors are `{kind, id}` ActorRefs.
 */
export interface PermissionGrant {
  subject: { kind: string; id?: string };
  permission: PekoPermission;
  granted_at: string;
  granted_by: { kind: string; id?: string };
}

// ─── PR #11: invite-token mint / revoke ──────────────────────────
//
// Owners mint a signed invite link and share it with one friend.
// The runtime caps the TTL at 30 days; passing larger values
// rounds down on the daemon side. The returned `jti` is also
// returned in the response so the desktop can later revoke the
// token without needing to parse the URL.

export interface InviteClaims {
  principalDid: string;
  principalName: string;
  ownerSubject: string;
  scope: string[];
  exp: number; // unix seconds (UTC)
  jti: string;
}

export interface MintedInvite {
  token: string;
  url: string;
  claims: InviteClaims;
}

export async function principalMintInvite(args: {
  name: string;
  scope?: string[];
  ttlSecs?: number;
  runtimeId?: RuntimeId;
}): Promise<MintedInvite> {
  return invoke<MintedInvite>("principal_mint_invite", {
    name: args.name,
    scope: args.scope ?? ["chat"],
    ttlSecs: args.ttlSecs ?? 7 * 24 * 60 * 60,
    runtimeId: args.runtimeId ?? null,
  });
}

export async function principalRevokeInvite(args: {
  name: string;
  jti: string;
  runtimeId?: RuntimeId;
}): Promise<{ jti: string }> {
  return invoke<{ jti: string }>("principal_revoke_invite", {
    name: args.name,
    jti: args.jti,
    runtimeId: args.runtimeId ?? null,
  });
}

// ─── Remote principals (PR #4) ──────────────────────────────────
//
// Shared-link flow: a user pastes `${hubUrl}/peko/${owner}/${name}`
// (with optional `?token=...`; the legacy `${hubUrl}/p/...` form is
// still accepted on input) and the desktop resolves the principal
// via pekohub's anonymous `/v1/public/pekos/:owner/:pekoName`
// endpoint, then persists the verified record to
// `~/.peko/remote-principals.json`. The sidebar renders the table as
// a "Remote" section (PR #3).

export interface RemotePrincipalSummary {
  hubUrl: string;
  owner: string;
  principalName: string;
  displayName: string;
  description?: string | null;
  exposure: PrincipalExposure;
  status: string;
  runtimeId: string;
  addedAtUnixMs: number;
  hasInviteToken: boolean;
  /** Its PekoHub ID: one of your own pekos, or a peko you have a DM with. */
  hubId?: string | null;
  avatar?: string | null;
  localId?: string | null;
  /**
   * One of your own pekos on another computer, saved from your account's
   * list: it follows the account and isn't removed by hand.
   */
  fromAccount?: boolean;
  /** The computer it runs on, as that computer names itself on PekoHub. */
  runtimeName?: string | null;
}

export interface RemotePrincipalResolveResult {
  hubUrl: string;
  owner: string;
  principalName: string;
  displayName: string;
  description?: string | null;
  exposure: PrincipalExposure;
  status: string;
  inviteToken?: string | null;
}

/** A remote peko's live public face, from its hub record. */
export interface RemotePekoProfile {
  status: string;
  avatar: string | null;
  description: string | null;
  localId: string | null;
  /** The name it shows (runtime ADR-142 D7), when it has one. */
  displayName?: string | null;
}

/**
 * Read a saved remote peko's hub record. Goes through the backend: the
 * webview's content security policy allows no outside hosts. `null`
 * when the hub no longer has the peko.
 */
export async function remotePrincipalProfile(
  hubUrl: string,
  owner: string,
  principalName: string,
): Promise<RemotePekoProfile | null> {
  return invoke<RemotePekoProfile | null>("remote_principal_profile", {
    hubUrl,
    owner,
    principalName,
  });
}

export async function remotePrincipalList(): Promise<RemotePrincipalSummary[]> {
  return invoke<RemotePrincipalSummary[]>("remote_principal_list");
}

export async function remotePrincipalResolve(
  shareUrl: string,
): Promise<RemotePrincipalResolveResult> {
  return invoke<RemotePrincipalResolveResult>("remote_principal_resolve", {
    shareUrl,
  });
}

export async function remotePrincipalAdd(
  shareUrl: string,
): Promise<RemotePrincipalSummary> {
  return invoke<RemotePrincipalSummary>("remote_principal_add", {
    req: { shareUrl },
  });
}

/**
 * Save one of your own pekos on another computer, as your account lists
 * it, so it sits in Chats like a peko of this computer. Its DM opens by
 * its Hub ID; nothing is looked up.
 */
export async function remotePrincipalAdopt(
  hubUrl: string,
  peko: AccessiblePrincipal,
): Promise<RemotePrincipalSummary> {
  return invoke<RemotePrincipalSummary>("remote_principal_adopt", {
    req: {
      hubUrl,
      owner: peko.owner,
      principalName: peko.principalName,
      hubId: peko.hubId,
      exposure: peko.exposure,
      status: peko.status,
      avatar: peko.avatar,
      localId: peko.localId,
      description: peko.description,
      fromAccount: true,
      runtimeName: peko.runtimeName ?? null,
      displayName: peko.displayName ?? null,
    },
  });
}

/**
 * Save the pekos you have DMs with on other computers — including DMs
 * that followed you from your other computers — so each sits in Chats
 * like a peko of this computer. Returns how many were added.
 */
export async function remotePrincipalAdoptDms(hubUrl: string): Promise<number> {
  return invoke<number>("remote_principal_adopt_dms", { hubUrl });
}

export async function remotePrincipalRemove(args: {
  hubUrl: string;
  owner: string;
  principalName: string;
}): Promise<boolean> {
  return invoke<boolean>("remote_principal_remove", {
    hubUrl: args.hubUrl,
    owner: args.owner,
    principalName: args.principalName,
  });
}

// ─── Models (model-first migration) ──────────────────────────────

/**
 * List configured models from the runtime's `ModelCatalog`. The
 * runtime reloads `models.toml` + vault before returning so the
 * desktop always sees the same on-disk reality as the CLI.
 */
export async function modelList(): Promise<ModelSummary[]> {
  return invoke<ModelSummary[]>("model_list");
}

/**
 * Add a configured model from its endpoint: base URL, API format, wire
 * model id, and a key or stored credential (ADR-068; no presets).
 */
export async function modelAdd(args: ModelAddArgs): Promise<ModelSummary> {
  return invoke<ModelSummary>("model_add", { args });
}

/**
 * The chat models an endpoint offers, read from the endpoint with `key`
 * (absent for keyless endpoints), with what its list says about each
 * and what models.dev suggests. Nothing is stored.
 */
export async function modelDiscover(
  baseUrl: string,
  apiFormat: string,
  key?: string,
): Promise<DiscoveredModel[]> {
  return invoke<DiscoveredModel[]>("model_discover", { baseUrl, apiFormat, key: key ?? null });
}

/**
 * The providers the runtime names (ADR-132): where each is and how it is
 * paid for, so the endpoint is picked rather than copied from docs.
 * With `search`, matching providers from models.dev follow the bundled
 * ones. An older runtime answers with none.
 */
export async function providerList(search?: string): Promise<ProviderInfo[]> {
  return invoke<ProviderInfo[]>("provider_list", { search: search?.trim() || null });
}

/**
 * What is left on a configured model's account: the provider's balance
 * where it has one to ask, and the rate limits its last reply reported.
 */
export async function modelBalance(id: string): Promise<ModelLeft> {
  return invoke<ModelLeft>("model_balance", { id });
}

/** Update an existing configured model. */
export async function modelUpdate(args: ModelUpdateArgs): Promise<ModelSummary> {
  return invoke<ModelSummary>("model_update", { args });
}

/** Remove a configured model by id. */
export async function modelRemove(id: string): Promise<boolean> {
  return invoke<boolean>("model_remove", { id });
}

/** Test connectivity for a configured model. */
export async function modelTest(id: string): Promise<ModelTestResult> {
  return invoke<ModelTestResult>("model_test", { id });
}

/**
 * Start signing in with ChatGPT so OpenAI models bill a ChatGPT plan
 * (runtime ADR-115). The engine runs the sign-in; open `url` in the
 * browser, then follow it with {@link chatgptSignInStatus}.
 */
export async function chatgptSignInStart(): Promise<PlanSignInStarted> {
  return invoke<PlanSignInStarted>("chatgpt_sign_in_start");
}

/**
 * How a ChatGPT sign-in is going. `pastedUrl` hands it the address a
 * browser on another computer ended on.
 */
export async function chatgptSignInStatus(
  flowId: string,
  pastedUrl?: string,
): Promise<PlanSignInState> {
  return invoke<PlanSignInState>("chatgpt_sign_in_status", { flowId, pastedUrl: pastedUrl ?? null });
}

/** Stop waiting for a ChatGPT sign-in. */
export async function chatgptSignInCancel(flowId: string): Promise<void> {
  await invoke("chatgpt_sign_in_cancel", { flowId });
}

/**
 * Reload the runtime's model catalog and vault from disk. Returns
 * the counts of configured models and vault credentials.
 */
export async function modelReload(): Promise<{ modelsCount: number; keysCount: number }> {
  return invoke<{ modelsCount: number; keysCount: number }>("model_reload");
}

// ─── System status ───────────────────────────────────────────────

// ─── App updates ────────────────────────────────────────────────

/** What the app knows about a newer version of itself. */
export interface UpdateStatus {
  /** The version running now. */
  current: string;
  /** The newer version on offer, or null when this is the newest. */
  available: string | null;
  /** False where the app can't replace itself (a Linux package install). */
  canInstall: boolean;
}

/** Where a person gets Peko Chat by hand. */
export const DOWNLOAD_PAGE_URL = "https://pekohub.ai/download";

/** Ask whether a newer Peko Chat exists. Rejects when that can't be read. */
export function updateCheck(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("update_check");
}

/**
 * Download the newer version, install it and start it. On success the
 * app restarts and this never resolves; it rejects when the update
 * didn't go through. Progress arrives as `update-progress` events.
 */
export function updateInstall(): Promise<void> {
  return invoke<void>("update_install");
}

// ─── Settings ───────────────────────────────────────────────────

export async function settingsSet(key: string, value: string): Promise<void> {
  return invoke("settings_set", { key, value });
}

// ─── A peko using this computer (runtime ADR-123) ──────────────────

/** Whether a peko uses the screen, and on macOS the grants. */
export async function computerStatus(): Promise<unknown> {
  return invoke<unknown>("computer_status");
}

/** **Let it continue**: a peko your hand paused goes on. */
export async function computerResume(): Promise<unknown> {
  return invoke<unknown>("computer_resume");
}

/** **Stop**: the peko using the screen stops. */
export async function computerStop(): Promise<unknown> {
  return invoke<unknown>("computer_stop");
}

/** Ask macOS for Screen Recording and Accessibility. */
export async function computerSetup(): Promise<unknown> {
  return invoke<unknown>("computer_setup");
}

/** The global shortcut that stops every peko using the screen. */
export async function computerStopShortcut(): Promise<string> {
  return invoke<string>("computer_stop_shortcut");
}

/** Relabel the tray menu, so it follows the app's language. */
export async function traySetLabels(labels: {
  open: string;
  quit: string;
}): Promise<void> {
  await invoke("tray_set_labels", { labels });
}

/** The folder the engine keeps pekos, models, and keys in. */
export async function pekoHomeDir(): Promise<string> {
  return invoke<string>("peko_home_dir");
}

// ─── First-run setup: where Peko keeps things ─────────────────────

/** Whether the setup wizard shows, and why (`src-tauri/src/home.rs`). */
export interface AppSetupStatus {
  needed: boolean;
  /** `fresh`: no Peko folder yet. `missing`: the chosen one is not there. */
  /** `signIn`: nobody is logged in (runtime ADR-151 §7 A3). */
  reason: "fresh" | "missing" | "signIn" | null;
  /** The folder Peko uses now, or the missing one. */
  home: string;
  /** `~/.peko`. */
  defaultHome: string;
  platform: "macos" | "windows" | "linux";
  /**
   * Runtime ADR-151 §9: why the person was signed out when it was not
   * their doing: `not_on_list`, `forgotten`, `off_list`.
   */
  because?: string | null;
}

/** What choosing a folder would do. */
export interface FolderCheck {
  /** Where Peko would live: the folder, or a `Peko` folder inside it. */
  home: string;
  kind: "new" | "empty" | "peko" | "default";
  pekos: number | null;
  freeBytes: number | null;
  warnings: ("synced" | "removable" | "protected")[];
  problem:
    | "notAbsolute"
    | "notFolder"
    | "notWritable"
    | "tooLong"
    | "system"
    | "insideApp"
    | null;
}

export async function appSetupStatus(): Promise<AppSetupStatus> {
  return invoke("setup_status");
}

export async function appSetupCheckFolder(path: string): Promise<FolderCheck> {
  return invoke("setup_check_folder", { path });
}

/** Make the folder and remember it; `null` is `~/.peko`. Resolves to the folder. */
export async function appSetupUseFolder(path: string | null): Promise<string> {
  return invoke("setup_use_folder", { path });
}

/** Setup is done: start the engine. */
export async function appSetupFinish(): Promise<void> {
  await invoke("setup_finish");
}

/** Ask for a folder; `null` if cancelled. */
export async function pickFolder(defaultPath?: string): Promise<string | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({ multiple: false, directory: true, defaultPath });
  return !picked || Array.isArray(picked) ? null : picked;
}

export async function settingsList(): Promise<Setting[]> {
  return invoke("settings_list");
}

// ─── Generic vault credentials ───────────────────────────────────

export async function credentialGetMaterial(
  id: string,
  reason: string,
): Promise<string> {
  return invoke<string>("credential_get_material", { id, reason });
}

export async function credentialSetGeneric(payload: {
  namespace: string;
  name: string;
  kind: import("../types").CredentialKind;
  material: string;
  metadata?: Record<string, unknown>;
}): Promise<string> {
  return invoke<string>("credential_set_generic", payload);
}

export async function credentialDeleteById(id: string): Promise<void> {
  return invoke("credential_delete_by_id", { id });
}

export async function credentialListGeneric(
  namespace?: string,
  kind?: string,
): Promise<CredentialDetail[]> {
  return invoke<CredentialDetail[]>("credential_list_generic", {
    namespace: namespace ?? null,
    kind: kind ?? null,
  });
}

/**
 * Store an arbitrary raw secret in the vault under a namespace/name key.
 * Used by OAuth flows that manage their own serialization format.
 */
export async function credentialSetRaw(
  namespace: string,
  material: string,
  name = "default",
): Promise<string> {
  void name;
  // The backend keys raw secrets by provider (`provider:<namespace>/default`).
  await invoke<void>("credential_set_raw", { provider: namespace, rawValue: material });
  return namespace;
}

/**
 * Retrieve a raw secret from the vault by namespace/name.
 * Returns an empty string when no credential is present.
 */
export async function credentialGetRaw(
  namespace: string,
  name = "default",
): Promise<string | null> {
  void name;
  return invoke<string | null>("credential_get_raw", { provider: namespace });
}

/**
 * Forget the PekoHub OAuth bundle.
 *
 * Deletes the `provider:pekohub/default` credential from the OS
 * keychain. Idempotent — returns Ok if no credential is stored.
 * The SPA is responsible for clearing locally-cached
 * `RuntimeConnection` rows with `connectionType === "pekohub"`.
 */
export async function pekohubLogout(): Promise<void> {
  return invoke<void>("pekohub_logout");
}

/** Revoke a refresh token at the hub (sign-out), through the backend. */
export async function hubOAuthRevoke(baseUrl: string, token: string): Promise<void> {
  await invoke("hub_oauth_revoke", { baseUrl, token });
}

/** This computer's runtime DID, as its engine states it. */
export async function runtimeDid(): Promise<string> {
  return invoke<string>("runtime_did");
}

/** What disconnecting this computer from PekoHub came to. */
export interface HubDisconnect {
  /** The runtime is no longer registered. */
  done: boolean;
  /** Messages to pekos on other computers not delivered yet; nothing changed. */
  unsent: number | null;
  /** Pekos that went local-only on the way. */
  localOnly: string[];
}

/**
 * Remove this computer from your account, in one action (runtime ADR-152
 * D3, D8): off your devices and PekoHub, its pekos local-only, and your
 * copies of chats with pekos on other computers deleted (their hosts keep
 * them). It works when PekoHub already forgot the computer. With messages
 * still undelivered nothing changes and `unsent` says how many, unless
 * `discardUnsent`.
 */
export async function computerRemove(hub: string, discardUnsent: boolean): Promise<HubDisconnect> {
  return invoke<HubDisconnect>("computer_remove", { hub, discardUnsent });
}

/**
 * The PekoHub account this computer's person is linked to (runtime
 * ADR-081 D3). Signing in registers the runtime, which links the local
 * user to the account: it stays one person, also addressed as
 * `user:hub:<id>`. `null` when the runtime isn't registered.
 */
export interface LocalUserAccount {
  id: string;
  /** The account's name as PekoHub gave it at registration. */
  name: string | null;
  /**
   * Its person signed out here: their pekos are paused until they sign in
   * again (runtime ADR-151 D7). Absent from older backends.
   */
  signedOut?: boolean;
}

/** Where a sign-in stands (runtime ADR-151 D2). */
export interface SignInState {
  /**
   * `signedIn`: done. `needsCode`: this computer waits for a code from a
   * device already on the account's list. `needsDecision`: this folder has
   * pekos, and you decide first whether they come along.
   */
  state: "signedIn" | "needsCode" | "needsDecision" | "needsApproval" | "startingOver";
  /** The account signing in, its UUID. */
  account?: string | null;
  /** Its handle. */
  handle?: string | null;
  /** `needsDecision`: how many pekos this folder has. */
  pekos?: number | null;
  /**
   * Runtime ADR-153 `needsApproval`: the number to enter on a device already
   * on the account, the devices that can approve, or why the ask ended.
   */
  number?: string | null;
  devices?: { name: string; kind: string }[];
  ended?: string | null;
  /** Runtime ADR-151 §8 `startingOver`: when this computer becomes the first device. */
  dueAt?: string | null;
}

/**
 * Runtime ADR-151 §8 R2: none of the account's devices is left; start them over
 * with this computer as the first, a week from now unless one of them stops it.
 */
export function accountSignInStartOver(): Promise<SignInState> {
  return invoke<SignInState>("account_sign_in_start_over");
}

/** Stop the account's reset; on the computer that asked, its sign-in is undone too. */
export function deviceResetStop(): Promise<void> {
  return invoke<void>("device_reset_stop");
}

/**
 * Wait for a device already on the account to approve this computer
 * (runtime ADR-153): answers within about twenty seconds. `again` asks anew,
 * with a new number.
 */
export function accountSignInWait(again = false): Promise<SignInState> {
  return invoke<SignInState>("account_sign_in_wait", { again });
}

/** A new device asking to join your account (runtime ADR-153 D3). */
export interface JoinAsk {
  request: string;
  /** How it names itself: its word, not checked. */
  name: string;
  kind: "computer" | "phone" | string;
  askedAt: string;
}

/** The asks waiting here, and how long they are paused after wrong numbers. */
export interface JoinAsks {
  requests: JoinAsk[];
  pausedSecs: number | null;
}

export function deviceJoinRequests(): Promise<JoinAsks> {
  return invoke<JoinAsks>("device_join_requests");
}

/**
 * Answer a device asking to join: the number it shows, or `null` for *Not me*
 * (runtime ADR-153 D2). The name of the device that joined.
 */
export function deviceJoinAnswer(request: string, number: string | null): Promise<string | null> {
  return invoke<string | null>("device_join_answer", { request, number });
}

/**
 * Sign this Peko folder in as the account `token` belongs to, adding this
 * computer to the account's devices (runtime ADR-151 D2). `bundle` is the
 * sign-in as JSON; the engine keeps it once signed in. `bring` answers
 * whether this folder's pekos come along.
 */
export function accountSignIn(
  hub: string,
  token: string,
  bundle: string,
  bring: boolean,
): Promise<SignInState> {
  return invoke<SignInState>("account_sign_in", { hub, token, bundle, bring });
}

/** Finish a sign-in that waits, with a code from one of your devices. */
export function accountSignInCode(code: string): Promise<SignInState> {
  return invoke<SignInState>("account_sign_in_code", { code });
}

/** Finish a sign-in that waits with your recovery key instead of a code. */
export function accountSignInRecovery(key: string): Promise<SignInState> {
  return invoke<SignInState>("account_sign_in_recovery", { key });
}

/**
 * Make your account's recovery key, replacing the one you had (runtime
 * ADR-151 D3). It is shown once and kept nowhere.
 */
export function recoveryKeyMake(): Promise<string> {
  return invoke<string>("recovery_key_make");
}

/** Stop a sign-in that waits for a code; a local folder stays local. */
export function accountSignInCancel(): Promise<void> {
  return invoke<void>("account_sign_in_cancel");
}

/**
 * The place opened for an account that signs in (runtime ADR-151 §7 A2):
 * every person who uses Peko on this computer has one in the Peko folder.
 */
export interface PlaceOpened {
  home: string;
  /** The engine started anew there: what was read before was another place's. */
  switched: boolean;
  handle: string | null;
  /** The place open before, when the engine switched: a stopped sign-in goes back to it. */
  before?: PlaceBefore | null;
  /** A place made for this sign-in; it goes if the sign-in stops while it is empty. */
  created?: string | null;
}

/** The place open before a sign-in switched to another. */
export interface PlaceBefore {
  name: string;
  /** Its person was logged out: going back shows the sign-in screen. */
  loggedOut: boolean;
}

/**
 * Runtime ADR-151 §7 A2: a sign-in that stopped goes back to the place open
 * before it, as it was; places made for it go while they are still empty.
 */
export function personPlaceBack(before: PlaceBefore, created: string[]): Promise<void> {
  return invoke<void>("person_place_back", { before, created });
}

/** Open the place of the account `token` signs in as (its own, else the no-account one, else a new one). */
export function personPlaceFor(hub: string, token: string): Promise<PlaceOpened> {
  return invoke<PlaceOpened>("person_place_for", { hub, token });
}

/** D5's *Keep them here*: the account gets a new place of its own, opened. */
export function personPlaceNew(hub: string, token: string): Promise<PlaceOpened> {
  return invoke<PlaceOpened>("person_place_new", { hub, token });
}

/** *Use without an account*: open the no-account person's place (A3). */
export function personUseLocal(): Promise<string> {
  return invoke<string>("person_use_local");
}

/** *Log out*: the engine stops and the app shows the sign-in screen (A3). */
export function personLogOut(): Promise<void> {
  return invoke<void>("person_log_out");
}

/** Sign out here: your pekos pause until you sign in again (ADR-151 D7). */
export function accountSignOut(): Promise<void> {
  return invoke<void>("account_sign_out");
}

export async function localUserAccount(): Promise<LocalUserAccount | null> {
  return invoke<LocalUserAccount | null>("local_user_account");
}

/** This computer's person (runtime ADR-124). */
export interface LocalPerson {
  /**
   * Their PekoHub name once signed in, else the name they chose here,
   * else their login name. `null` from a runtime too old to say.
   */
  name: string | null;
  /** Their PekoHub handle, while signed in. */
  handle: string | null;
  /**
   * Their picture here: a garden preset, or `img:<hash>` of their own
   * (served by `avatarGet`). Absent from older runtimes.
   */
  avatar?: string | null;
  /** Whether they chose it, not the preset picked for them at random. */
  avatarChosen?: boolean;
  /** The bio they wrote here (a few lines). */
  bio?: string | null;
}

export async function localPerson(): Promise<LocalPerson> {
  return invoke<LocalPerson>("local_person");
}

/**
 * Set what this computer's person is called. Signed in, PekoHub takes
 * it first and may refuse it (the error says why).
 */
export async function setPersonName(name: string): Promise<void> {
  await invoke("person_name_set", { name });
}

/**
 * Set the bio and picture of your profile on this computer (signed in,
 * your PekoHub profile is edited instead). `bio` `""` clears it; `avatar`
 * is a garden preset, your own picture kept here (`img:<hash>`), or `""`
 * for the preset picked for you. An absent field is left as it is.
 */
export async function setPersonProfile(profile: { bio?: string; avatar?: string }): Promise<void> {
  await invoke("person_profile_set", { bio: profile.bio ?? null, avatar: profile.avatar ?? null });
}

/** Make `image` (standard base64 of the cropped picture) your own picture on this computer. */
export async function setPersonPicture(image: string): Promise<void> {
  await invoke("person_avatar_set", { image });
}

/**
 * Wait for an OAuth callback redirect on `127.0.0.1:<port>`.
 *
 * D6: the Tauri command spawns a localhost HTTP server and resolves
 * with `{code, state}` once PekoHub's browser redirect lands, or
 * rejects after the 2-minute timeout baked into the Rust side. The
 * SPA calls this in parallel with the `startOAuthConnect` redirect
 * so the user never has to copy-paste the authorization code.
 */
export interface OAuthCallbackPayload {
  code: string;
  state: string;
}
export async function startOAuthCallbackListener(
  port: number,
  path?: string,
): Promise<OAuthCallbackPayload> {
  return invoke<OAuthCallbackPayload>("start_oauth_callback_listener", {
    port,
    path: path ?? null,
  });
}

// ─── OAuth / PekoHub (frontend-side) ────────────────────────────

export interface OAuthTokenResponse {
  access_token: string;
  refresh_token?: string;
  token_type?: string;
  expires_in?: number;
}

/** Stored token bundle in the OS keychain (JSON-serialized). */
export interface StoredTokenBundle {
  access_token: string;
  refresh_token?: string;
  /** ISO 8601 expiry timestamp */
  expires_at?: string;
  /**
   * The API base of the hub that issued the tokens. The backend sends
   * them to that hub only (a share link may name another).
   */
  hub?: string;
}

export interface PekohubRuntime {
  id: string;
  name: string;
  url?: string;
}

/**
 * The hub API the app uses until the user picks another (`pekohub.base_url`).
 * PekoHub's API lives on `api.pekohub.ai`; `pekohub.ai` is its website.
 */
export const DEFAULT_HUB_URL = "https://api.pekohub.ai";

/** Official website hosts whose API lives on `api.pekohub.ai`. */
const OFFICIAL_WEB_HOSTS = new Set(["pekohub.ai", "www.pekohub.ai", "pekohub.org"]);

/**
 * The hub API base for an address the user configured or a link carried:
 * the official website hosts map to `api.pekohub.ai`, any other hub is
 * taken at its origin (self-hosted hubs serve both from one origin).
 */
export function hubApiBase(url?: string | null): string {
  const raw = url?.trim() || DEFAULT_HUB_URL;
  try {
    const parsed = new URL(raw);
    if (OFFICIAL_WEB_HOSTS.has(parsed.hostname)) return `${parsed.protocol}//api.pekohub.ai`;
    return parsed.origin;
  } catch {
    return raw.replace(/\/+$/, "");
  }
}

/** The website for a hub's API base: links people open name it, not the API. */
export function hubWebOrigin(url?: string | null): string {
  const api = hubApiBase(url);
  return api === "https://api.pekohub.ai" ? "https://pekohub.ai" : api;
}

/** The hub the app's settings name (`pekohub.base_url`), as an API base. */
export function configuredHubUrl(settings?: { key: string; value: string }[] | null): string {
  return hubApiBase(settings?.find((s) => s.key === "pekohub.base_url")?.value);
}

/** The hub resources the backend reads for the frontend (`hub_http.rs`). */
export type HubResource = "runtimes" | "accessible_pekos" | "search" | "seeds" | "posts";

interface HubAnswer {
  status: number;
  body: string;
}

/** Statuses a `Response` may not carry a body with. */
const NULL_BODY_STATUSES = new Set([101, 204, 205, 304]);

/**
 * The backend's answer as a `Response`, so callers keep their status
 * handling. A failure to reach the hub rejects with an `Error`.
 */
async function hubAnswer(call: Promise<HubAnswer>): Promise<Response> {
  let answer: HubAnswer;
  try {
    answer = await call;
  } catch (e) {
    throw e instanceof Error ? e : new Error(String(e));
  }
  const body = NULL_BODY_STATUSES.has(answer.status) ? null : answer.body;
  return new Response(body, { status: answer.status });
}

/**
 * A hub answer's JSON body. A body that isn't JSON — a web page, when
 * the address serves a site but no hub API — gets an error that says
 * so, not the engine's "string did not match the expected pattern".
 */
export async function hubJson(resp: Response, baseUrl: string): Promise<any> {
  const text = await resp.text();
  try {
    return JSON.parse(text);
  } catch {
    let host = baseUrl;
    try {
      host = new URL(baseUrl).host;
    } catch {
      // keep the address as given
    }
    throw new Error(`${host} didn't answer as a PekoHub: no hub API at this address`);
  }
}

/**
 * `GET` a hub resource. Hub calls go through the backend: the
 * webview's content security policy allows no outside hosts, so a
 * `fetch()` from here fails in a built app.
 */
export function hubGet(
  baseUrl: string,
  resource: HubResource,
  opts: { accessToken?: string; query?: Record<string, string> } = {},
): Promise<Response> {
  return hubAnswer(
    invoke<HubAnswer>("hub_get", {
      baseUrl,
      resource,
      accessToken: opts.accessToken ?? null,
      query: opts.query ? Object.entries(opts.query) : null,
    }),
  );
}

/** Bring a peko into a community (`enabled`) or take it out (ADR-159 D2a). */
export type HostingChange = { pekoId: string; enabled: boolean; invite?: string };

export function communityHosting(hub: string, community: string, change?: HostingChange) {
  return invoke<{
    reachable: boolean;
    pekos: { peko_id: string; name: string; enabled: boolean; member: boolean }[];
    access?: "public" | "invite_only";
    pekos_allowed?: boolean;
  }>("community_hosting", { hub, community, change });
}

/** Hosted community traffic never passes through a local conversation. */
export async function hubCommunity<T extends CommunityOperation>(
  hub: string,
  operation: T,
): Promise<CommunityResults[T["kind"]]> {
  const response = await hubAnswer(invoke<HubAnswer>("hub_community", { hub, operation }));
  if (!response.ok) throw Object.assign(await hubError(response), { status: response.status });
  if (response.status === 204) return undefined as CommunityResults[T["kind"]];
  return hubJson(response, hub);
}

/**
 * The newest text of the seed `owner/name` on a hub, through the backend
 * (see `hubGet`). Seeds are public, so no token is sent.
 */
export function hubSeed(baseUrl: string, owner: string, name: string): Promise<Response> {
  return hubAnswer(invoke<HubAnswer>("hub_seed", { baseUrl, owner, name }));
}

/**
 * A public peko's share link (`<website>/@<owner's handle>/<name>`), from
 * the hub this runtime is registered with. `null` when the peko isn't
 * public or the runtime isn't registered.
 */
export function pekoShareLink(name: string): Promise<string | null> {
  return invoke<string | null>("peko_share_link", { name });
}

/** The signed-in PekoHub account; `avatar` is a `data:` URL when it has a picture. */
export interface HubAccount {
  /** The account's ID; absent from an older app backend. */
  id?: string | null;
  handle: string;
  displayName: string | null;
  avatar: string | null;
  /** The picture is one they uploaded, not their sign-in picture (runtime ADR-137 D7). */
  avatarUploaded?: boolean;
  /** The garden preset that is their picture (`garden:aloe`), if it is one. */
  preset?: string | null;
  /** Their bio on PekoHub (a few lines). */
  bio?: string | null;
}

/** The signed-in PekoHub account at `hub`, or `null` when not signed in. */
export function hubAccount(hub: string): Promise<HubAccount | null> {
  return invoke<HubAccount | null>("hub_account", { hub });
}

/** The error PekoHub gave, else a generic one. */
async function hubError(resp: Response): Promise<Error> {
  const text = await resp.text().catch(() => "");
  try {
    const parsed = JSON.parse(text) as { error?: unknown };
    if (typeof parsed.error === "string" && parsed.error) return new Error(parsed.error);
  } catch {
    // Not JSON: use the status.
  }
  return new Error(t("errors.hubStatus", { status: resp.status }));
}

/** Upload `image` (standard base64 of the cropped picture) as your own picture. */
export async function hubAccountAvatarSet(hub: string, image: string): Promise<void> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_account_avatar_set", { hub, image }));
  if (!resp.ok) throw await hubError(resp);
}

/** Use your sign-in picture again. */
export async function hubAccountAvatarReset(hub: string): Promise<void> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_account_avatar_reset", { hub }));
  if (!resp.ok) throw await hubError(resp);
}

/** Make the garden preset `preset` (`garden:aloe`) your picture on PekoHub. */
export async function hubAccountAvatarPreset(hub: string, preset: string): Promise<void> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_account_avatar_preset", { hub, preset }));
  if (!resp.ok) throw await hubError(resp);
}

/** Set (or, with `""`, clear) your bio on PekoHub. */
export async function hubAccountBioSet(hub: string, bio: string): Promise<void> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_account_bio_set", { hub, bio }));
  if (!resp.ok) throw await hubError(resp);
}

/** A person's face (and, from `hubPerson`, bio) as PekoHub has it. */
export interface HubPersonFace {
  /** Their PekoHub account ID. */
  id: string;
  handle: string;
  displayName: string | null;
  /** `garden:<id>` when their picture is a preset. */
  preset: string | null;
  /** Their uploaded or sign-in picture as a `data:` URL. */
  picture: string | null;
  bio: string | null;
}

/** The faces of PekoHub accounts `ids`; empty while not signed in. */
export function hubPeople(hub: string, ids: string[]): Promise<HubPersonFace[]> {
  return invoke<HubPersonFace[]>("hub_people", { hub, ids });
}

/** A person's public PekoHub profile by handle, or `null` when no one has it. */
export function hubPerson(hub: string, handle: string): Promise<HubPersonFace | null> {
  return invoke<HubPersonFace | null>("hub_person", { hub, handle });
}

/** Why a picture is reported (PekoHub's report reasons). */
export const PICTURE_REPORT_REASONS = [
  "harassment",
  "illegal",
  "impersonation",
  "spam",
  "other",
] as const;
export type PictureReportReason = (typeof PICTURE_REPORT_REASONS)[number];

/** Report the picture named `hash`; the picture shown here goes with it. */
export async function hubReportPicture(
  hub: string,
  hash: string,
  reason: PictureReportReason,
  note?: string,
): Promise<void> {
  const resp = await hubAnswer(
    invoke<HubAnswer>("hub_report_picture", { hub, hash, reason, note: note ?? null }),
  );
  if (!resp.ok) throw await hubError(resp);
}

/** Something the PekoHub account should hear about (the Hub sends no email). */
export interface HubNotification {
  id: string;
  kind: string;
  text: string;
  /** The website page that acts on it. */
  path: string | null;
  url: string | null;
  createdAt: string;
  readAt: string | null;
}

export interface HubNotificationList {
  unread: number;
  notifications: HubNotification[];
}

/** The signed-in account's PekoHub notifications, newest first. */
export async function hubNotifications(hub: string): Promise<HubNotificationList> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_notifications", { hub }));
  if (!resp.ok) throw new Error(t("errors.hubNotifications", { status: resp.status }));
  return hubJson(resp, hub);
}

/** Mark PekoHub notifications read: `ids`, or all of them. */
export async function markHubNotificationsRead(hub: string, ids?: string[]): Promise<void> {
  const resp = await hubAnswer(invoke<HubAnswer>("hub_notifications_read", { hub, ids: ids ?? null }));
  if (!resp.ok) throw new Error(t("errors.hubNotifications", { status: resp.status }));
}

/** `POST /oauth/token` on a hub, through the backend (see `hubGet`). */
function hubOAuthToken(baseUrl: string, params: Record<string, string>): Promise<Response> {
  return hubAnswer(invoke<HubAnswer>("hub_oauth_token", { baseUrl, params }));
}

/**
 * Exchange an OAuth authorization code for tokens at the hub's token
 * endpoint.
 */
export async function oauthTokenExchange(params: {
  baseUrl: string;
  clientId: string;
  code: string;
  redirectUri: string;
  codeVerifier: string;
}): Promise<OAuthTokenResponse> {
  const resp = await hubOAuthToken(params.baseUrl, {
    grant_type: "authorization_code",
    client_id: params.clientId,
    code: params.code,
    redirect_uri: params.redirectUri,
    code_verifier: params.codeVerifier,
  });
  if (!resp.ok) {
    const text = await resp.text().catch(() => t("errors.unknown"));
    throw new Error(t("errors.tokenExchangeFailed", { status: resp.status, text }));
  }
  return hubJson(resp, params.baseUrl);
}

/**
 * Refresh an OAuth access token using a refresh token.
 */
export async function oauthTokenRefresh(params: {
  baseUrl: string;
  clientId: string;
  refreshToken: string;
}): Promise<OAuthTokenResponse> {
  const resp = await hubOAuthToken(params.baseUrl, {
    grant_type: "refresh_token",
    client_id: params.clientId,
    refresh_token: params.refreshToken,
  });
  if (!resp.ok) {
    const text = await resp.text().catch(() => t("errors.unknown"));
    throw new Error(t("errors.tokenRefreshFailed", { status: resp.status, text }));
  }
  return hubJson(resp, params.baseUrl);
}

/**
 * List runtimes registered to the authenticated user on PekoHub.
 */
export async function pekohubListRuntimes(
  baseUrl: string,
  accessToken: string,
): Promise<PekohubRuntime[]> {
  const resp = await hubGet(baseUrl, "runtimes", { accessToken });
  if (!resp.ok) {
    const text = await resp.text().catch(() => t("errors.unknown"));
    throw new Error(t("errors.hubRequestFailed", { status: resp.status, text }));
  }
  const data = await hubJson(resp, baseUrl);
  // The endpoint may return { runtimes: [...] } or just [...]
  const arr = Array.isArray(data) ? data : data.runtimes;
  if (!Array.isArray(arr)) {
    throw new Error(t("errors.hubUnexpectedResponse"));
  }
  return arr.map((r: Record<string, unknown>) => ({
    id: String(r.id ?? r.runtime_id ?? ""),
    name: String(r.name ?? r.display_name ?? r.id ?? ""),
    url: r.url ? String(r.url) : undefined,
  }));
}

/**
 * List the pekos the authenticated user can reach on PekoHub —
 * owner-only plus `private`-exposure entries (pekohub ADR-005; this
 * endpoint replaced `/v1/me/accessible-principals`, which is 404).
 *
 * Wire shape: `{ pekos: [{ id, ownerName, pekoName, publicName,
 * status }] }`. The internal type keeps the "principal" machine
 * identifier — `pekoName` is mapped to `principalName` here, at the
 * wire boundary, so the rest of the desktop never sees the rename.
 */
export interface AccessiblePrincipal {
  id: string;
  /** Its PekoHub ID; empty from hubs that predate sending it. */
  hubId: string;
  /** The owner's handle (`alice`), for the peko's page and records. */
  owner: string;
  ownerName: string;
  /** Mapped from the wire's `pekoName` field. */
  principalName: string;
  /** The name it shows (runtime ADR-142 D7), when it has one. */
  displayName?: string | null;
  publicName: string;
  status: string;
  avatar: string | null;
  /** Its id on its own runtime: the app keys a peko's accent on it. */
  localId: string | null;
  description: string | null;
  exposure: string;
  /** The computer it runs on, as that computer names itself on PekoHub. */
  runtimeName?: string | null;
  /**
   * That computer's runtime DID; absent from hubs that predate sending it.
   * One of this computer's (see `runtimeDid`) is here or gone, never a
   * peko on another computer.
   */
  runtimeId?: string | null;
  /** When that computer last connected to PekoHub (ISO); null if never. */
  lastSeenAt?: string | null;
}

interface AccessiblePekoWire {
  id?: unknown;
  hubId?: unknown;
  owner?: unknown;
  ownerName?: unknown;
  pekoName?: unknown;
  publicName?: unknown;
  displayName?: unknown;
  status?: unknown;
  avatar?: unknown;
  localId?: unknown;
  description?: unknown;
  exposure?: unknown;
  runtimeName?: unknown;
  runtimeId?: unknown;
  lastSeenAt?: unknown;
}

const textOrNull = (v: unknown): string | null =>
  typeof v === "string" && v.trim() !== "" ? v : null;

export async function pekohubListAccessiblePekos(
  baseUrl: string,
  accessToken: string,
): Promise<AccessiblePrincipal[]> {
  const resp = await hubGet(baseUrl, "accessible_pekos", { accessToken });
  if (!resp.ok) {
    const text = await resp.text().catch(() => t("errors.unknown"));
    throw new Error(t("errors.listAccessiblePekosFailed", { status: resp.status, text }));
  }
  const data = await hubJson(resp, baseUrl);
  // The endpoint returns { pekos: [...] }; tolerate a bare array.
  const arr = Array.isArray(data) ? data : data?.pekos;
  if (!Array.isArray(arr)) {
    throw new Error(t("errors.hubUnexpectedResponse"));
  }
  return arr.map((w: AccessiblePekoWire) => ({
    id: String(w.id ?? ""),
    hubId: String(w.hubId ?? ""),
    owner: String(w.owner ?? w.ownerName ?? "").toLowerCase(),
    ownerName: String(w.ownerName ?? ""),
    principalName: String(w.pekoName ?? ""),
    publicName: String(w.publicName ?? w.pekoName ?? ""),
    displayName: textOrNull(w.displayName),
    status: String(w.status ?? "offline"),
    avatar: textOrNull(w.avatar),
    localId: textOrNull(w.localId),
    description: textOrNull(w.description),
    exposure: String(w.exposure ?? "private"),
    runtimeName: textOrNull(w.runtimeName),
    runtimeId: textOrNull(w.runtimeId),
    lastSeenAt: textOrNull(w.lastSeenAt),
  }));
}

// ---------------------------------------------------------------------------
// Channels (peko-channel cross-runtime desktop)
//
// PR-1 shipped the read-only surface (list / get / events / members).
// PR-2a adds `channelPost`. Create / invite / leave land in PR-3.
// All wrappers thread `runtimeId` for cross-runtime routing
// (`hub:<url>` style ids route through `HubRemoteClient` in PR #5;
// `null`/`undefined` resolve to the local IPC client).
//
// Types are re-exported here so hook files can `import { ChannelSummary,
// ... } from "../lib/api"` alongside the IPC wrappers, matching the
// convention used by the principal hooks (`usePrincipals.ts`).
// ---------------------------------------------------------------------------

export type {
  ChannelSummary,
  ChannelDetail,
  ChannelEvent,
  ChannelMembers,
  ChannelInviteResult,
  ChannelLeaveResult,
};

/**
 * List channels `principalName` is a member of. The desktop's
 * `useChannels` hook iterates local principals and dedupes by
 * `channelId` to render a unified sidebar.
 */
export async function channelList(
  principalName: string,
  runtimeId?: RuntimeId,
): Promise<ChannelSummary[]> {
  return invoke<ChannelSummary[]>("channel_list", {
    principalName,
    runtimeId: runtimeId ?? null,
  });
}

/** A group on another computer inviting you (runtime ADR-092 D2). */
export interface GroupInvitation {
  channelId: string;
  name: string;
  inviter: string;
  members: number;
}

/** A group you joined from another computer (runtime ADR-092 D2). */
export interface PersonGroup {
  channelId: string;
  name: string;
  home: string | null;
}

/** Groups on other computers inviting you; empty when not signed in. */
export async function groupInvitations(): Promise<GroupInvitation[]> {
  return invoke<GroupInvitation[]>("group_invitations");
}

/** Accept or decline a group's invitation. */
export async function groupInvitationAnswer(channelId: string, accept: boolean): Promise<void> {
  return invoke<void>("group_invitation_answer", { channelId, accept });
}

/**
 * One older page of a group you joined from another computer, read from
 * its home and not stored here (runtime ADR-092 D3).
 */
export async function groupHistoryOlder(
  channelId: string,
  before: string,
): Promise<{ events: ChannelEvent[]; hasMore: boolean }> {
  return invoke("group_history_older", { channelId, before });
}

/**
 * Your posts in a conversation that have not reached the other computers
 * yet, by message id: in a chat with a person, their computer is asleep
 * or off.
 */
export async function channelUndelivered(channelId: string): Promise<string[]> {
  return invoke<string[]>("channel_undelivered", { channelId });
}

/** What joining by invite link requested (runtime ADR-092 D5). */
export interface GroupJoinRequested {
  channelId: string;
  name: string;
}

/** A group's PekoHub registration (runtime ADR-092 D5). */
export interface GroupRegistration {
  id: string;
  page: string;
  visibility: "invite_only";
}

/** A new invite link, or how many links `revoke` stopped. */
export interface GroupLink {
  link: string | null;
  expires: string | null;
  revoked: number | null;
}

/** Join a group by its invite link. */
export async function groupJoin(link: string): Promise<GroupJoinRequested> {
  return invoke<GroupJoinRequested>("group_join", { link });
}

/** Register an invite-only group on PekoHub. */
export async function groupRegister(
  channelId: string,
  visibility: "invite_only",
): Promise<GroupRegistration> {
  return invoke<GroupRegistration>("group_register", { channelId, visibility });
}

/** Make an invite link to a registered group, or stop them all. */
export async function groupLink(
  channelId: string,
  options: { days?: number; revoke?: boolean } = {},
): Promise<GroupLink> {
  return invoke<GroupLink>("group_link", {
    channelId,
    days: options.days ?? null,
    revoke: options.revoke ?? false,
  });
}

/**
 * Remove a member as the group's owner (runtime ADR-133 D11).
 * Their copy keeps what it already had.
 */
export async function groupRemoveMember(channelId: string, member: string): Promise<void> {
  return invoke<void>("group_remove_member", { channelId, member });
}


/**
 * Hand a group to another of its members, who becomes its owner (runtime
 * ADR-150 D10). Only its owner can, and they cannot take it back.
 */
export async function groupTransfer(channelId: string, to: string): Promise<void> {
  return invoke<void>("group_transfer", { channelId, to });
}

/** Rename a group (runtime ADR-150 D2): its owner. */
export async function groupRename(channelId: string, name: string): Promise<void> {
  return invoke<void>("group_rename", { channelId, name });
}

/** Groups you joined from other computers; empty when not signed in. */
export async function personGroups(): Promise<PersonGroup[]> {
  return invoke<PersonGroup[]>("person_groups");
}

/** One of your DMs with another person (runtime ADR-095 D6). */
export interface PersonDm {
  channelId: string;
  /** `user:hub:<account>`. */
  peer: string;
  /** Their PekoHub account ID. */
  account: string;
  name: string | null;
  /** They haven't accepted yet: nothing you wrote has reached them. */
  waiting: boolean;
}

/**
 * A person asking to DM you (runtime ADR-095 D6). It names only who asks;
 * what they wrote arrives once you accept.
 */
export interface DmRequest {
  channelId: string;
  /** `user:hub:<account>`. */
  from: string;
  account: string;
  name: string | null;
  receivedAt: string;
}

/** Your DMs with other people; empty when not signed in. */
export async function personDms(): Promise<PersonDm[]> {
  return invoke<PersonDm[]>("person_dms");
}

/**
 * Open (or find) a DM with a person by their PekoHub account ID. They get
 * a message request; returns the DM's channel id.
 */
export async function personDmOpen(account: string, name?: string): Promise<string> {
  return invoke<string>("person_dm_open", { account, name: name ?? null });
}

/** People asking to DM you; empty when not signed in. */
export async function dmRequests(): Promise<DmRequest[]> {
  return invoke<DmRequest[]>("dm_requests");
}

/** Accept, decline, or block a message request. Accepting returns the DM's channel id. */
export async function dmRequestAnswer(
  channelId: string,
  answer: "accept" | "decline" | "block",
): Promise<string | null> {
  return invoke<string | null>("dm_request_answer", { channelId, answer });
}

/** A person you blocked: their PekoHub account ID, and their name when known. */
export interface BlockedPerson {
  account: string;
  name: string | null;
}

/** The people you blocked. */
export async function blockedPeople(): Promise<BlockedPerson[]> {
  return invoke<BlockedPerson[]>("blocked_people");
}

/** Block or unblock a person by account ID; returns everyone blocked now. */
export async function setPersonBlocked(account: string, blocked: boolean): Promise<BlockedPerson[]> {
  return invoke<BlockedPerson[]>("set_person_blocked", { account, blocked });
}

/** Where you have read up to in one conversation (runtime ADR-108 D5). */
export interface ReadState {
  channel: string;
  kind: "dm" | "group" | string;
  /** A DM's other member: `principal` (a peko), `user` or `visitor`. */
  peerKind?: string | null;
  /** A peko on this computer, by its local id. */
  peerLocalId?: string | null;
  /** A peko or person on PekoHub, by their ID there. */
  peerHubId?: string | null;
  /** Posts after your read mark that you did not write. */
  unread: number;
  /** Whether you have a read mark here at all. */
  marked: boolean;
  /** When the newest message here was written (ISO); absent with none yet. */
  lastAt?: string | null;
  /**
   * Goes up whenever a note on one of this conversation's messages is
   * written or removed (runtime ADR-155); 0 or absent with none yet.
   */
  annotationsRev?: number | null;
  /** The peko of yours sitting in here, if one does. */
  sitIn?: SitInMark | null;
}

/** A peko sitting in on a conversation, as the read state names it. */
export interface SitInMark {
  localId: string;
  name: string;
  on: SitInOn;
}

/** A peko answering in one of your conversations (runtime ADR-140 D4). */
export interface Answering {
  channel: string;
  /** The peko's address, as the conversation's posts name it. */
  actor: string;
  /** `thinking`, `working` or `writing`. */
  phase: string;
  /** When its turn began (ISO). */
  since: string;
}

/** Who is answering in your conversations right now. */
export async function answering(): Promise<Answering[]> {
  return invoke<Answering[]>("answering");
}

/** Someone typing in one of your conversations (runtime ADR-161 D3). */
export interface Typing {
  channel: string;
  /** The person or peko, as the conversation's posts name them. */
  actor: string;
  /** When they started typing (ISO). */
  started: string;
}

/**
 * Who is answering and who is typing in your conversations. `typing` is
 * null when the engine does not say (older than this app).
 */
export interface Activity {
  answering: Answering[];
  typing: Typing[] | null;
}

/** Who is answering and typing in your conversations right now. */
export async function activity(): Promise<Activity> {
  return invoke<Activity>("activity");
}

/**
 * This window says you are typing in `channel`, or stopped. False when
 * the engine dropped it: you turned typing off, or it is older than this
 * app.
 */
export async function channelTyping(
  channel: string,
  source: string,
  seq: number,
  typing: boolean,
): Promise<boolean> {
  return invoke<boolean>("channel_typing", { channel, source, seq, typing });
}

/** *Show when I'm typing* on this computer, and the account it is for. */
export interface TypingSettings {
  /** `user:hub:<id>`, or null when this computer is used without one. */
  account: string | null;
  enabled: boolean;
}

/** Read *Show when I'm typing*, or change it. */
export async function typingSettings(enabled?: boolean): Promise<TypingSettings> {
  return invoke<TypingSettings>("typing_settings", { enabled: enabled ?? null });
}

/** Where you have read up to in each of your conversations. */
export async function readState(): Promise<ReadState[]> {
  return invoke<ReadState[]>("read_state");
}

/**
 * You have seen `channel` up to `at` (ISO). Your phone and your other
 * computers are told. Resolves to whether the mark moved.
 */
export async function markRead(channel: string, at: string): Promise<boolean> {
  return invoke<boolean>("mark_read", { channel, at });
}

/** A device on your account's list (runtime ADR-111). */
export interface AccountDevice {
  /** Its key as a `did:key` (a computer's runtime id). */
  id: string;
  /** `recovery`: your recovery key (runtime ADR-151 D3), no device. */
  kind: "computer" | "phone" | "recovery";
  name?: string | null;
  /** A phone's id at PekoHub. */
  hubDeviceId?: string | null;
  /** ISO time. */
  addedAt: string;
  /** The device that added it. */
  addedBy: string;
  /** Whether it is this computer. */
  this: boolean;
  /** ISO time: when a phone last asked this computer for something. */
  lastSeen?: string | null;
  /**
   * Runtime ADR-125: how another computer is reached now. Absent for
   * phones, this computer, and from older engines.
   */
  path?: NetworkPath | null;
}

/** Something about your account that waits for you (runtime ADR-111 D6). */
export interface SecurityItem {
  id: string;
  kind: "owner_change" | "key_change" | "devices_reset" | string;
  summary: string;
  reason: string;
  /** The peko an owner change is about. */
  peko?: string | null;
  createdAt: string;
  /** Runtime ADR-112: the code of what it asks you to trust. */
  code?: string | null;
  /** Runtime ADR-112: a key change's code for the key trusted until now. */
  pinnedCode?: string | null;
}

/** Your account's devices, as this computer holds them. */
export interface AccountDevices {
  /** `user:hub:<id>`; absent when this computer is not signed in. */
  account?: string | null;
  runtime: string;
  /** Whether this computer is on the list. */
  onList: boolean;
  devices: AccountDevice[];
  security: SecurityItem[];
  /** Runtime ADR-112: your account's code, once this computer holds its list. */
  code?: string | null;
  /**
   * Runtime ADR-152 D8: PekoHub no longer knows this computer. `forgotten`:
   * removed on PekoHub's website (signing in again needs only the browser);
   * `off_list`: another device removed it (signing in again needs a code).
   */
  removed?: { how: "forgotten" | "off_list"; at: string } | null;
  /**
   * Runtime ADR-151 §8: the account's devices start over on `dueAt`, from the
   * device that asked (`mine`: this computer), unless one of them stops it.
   */
  reset?: { name?: string | null; requestedAt: string; dueAt: string; mine: boolean } | null;
}

/** An identity's code (runtime ADR-112), as this computer holds it. */
export interface IdentityCode {
  of: string;
  name?: string | null;
  /** Absent when this computer has not met it. */
  code?: string | null;
}

/**
 * The code of `of`: `account`, `peko:hub:<id>`, `user:hub:<id>`, or one of
 * your pekos by name. Two owners read their codes to each other to check
 * that PekoHub put them in touch with each other.
 */
export async function identityCode(of: string): Promise<IdentityCode> {
  return invoke<IdentityCode>("identity_code", { of });
}

/** A code that adds a device: to type, and as an SVG picture to scan. */
export interface JoinCodeShown {
  code: string;
  svg: string;
  expiresAt: string;
}

/** Your account's devices, and what waits about it. */
/** How frames to a computer travel now (runtime ADR-125 D9). */
export type NetworkPath = "direct" | "relay" | "waiting" | "offline";

/** How this computer connects (runtime ADR-125 D2). */
export type NetworkConnection = "pekohub" | "automatic" | "direct";

/** One computer this one links with, or could. */
export interface NetworkPeer {
  runtimeId: string;
  account?: string | null;
  name?: string | null;
  path: NetworkPath;
  address?: string | null;
  since?: string | null;
  lastError?: string | null;
}

/** How this computer connects, and how each computer is reached. */
export interface NetworkStatus {
  connection: NetworkConnection;
  directWith: "mine" | "people";
  /** Where the engine listens, while it does. */
  listening?: string | null;
  /** What it tells other computers to dial. */
  told: string[];
  /** Why it does not listen, when it could not. */
  listenError?: string | null;
  peers: NetworkPeer[];
  /** The settings as written (Advanced); absent `directListen` is the default. */
  directListen?: string | null;
  directAddresses: string[];
  directPeers: string[];
}

/** A change to how this computer connects; absent fields stay. */
export interface NetworkChange {
  connection?: NetworkConnection;
  directWith?: "mine" | "people";
  /** An empty string goes back to the default (0.0.0.0:11438). */
  directListen?: string;
  directAddresses?: string[];
  directPeers?: string[];
}

// ─── Lending tools to pekos on other computers (runtime ADR-145) ──

/** A peko this computer lends tools to. */
export interface LentEntry {
  peko: string;
  name: string;
  host: string;
  tools: string[];
  roots: string[];
  ask: string[];
}

/** A lent call waiting for the person here. */
export interface WaitingLentCall {
  call_id: string;
  peko: string;
  host: string;
  tool: string;
  params: unknown;
  since: string;
}

/** A call run here for a peko elsewhere. */
export interface RecentLentCall {
  call_id: string;
  peko: string;
  host: string;
  tool: string;
  at: string;
  state: string;
}

/** What another computer lends a peko hosted here. */
export interface LentToMine {
  computer: string;
  computer_id: string;
  system: string;
  online: boolean;
  peko: string;
  peko_key: string;
  tools: string[];
  roots: string[];
  ask: string[];
}

/** One of the account's pekos on another computer. */
export interface AccountPeko {
  peko: string;
  name: string;
  host: string;
  host_name: string;
}

export interface Lending {
  computer: string;
  id: string;
  lent: LentEntry[];
  waiting: WaitingLentCall[];
  recent: RecentLentCall[];
  lent_to_mine: LentToMine[];
  pekos: AccountPeko[];
}

/** The tools a computer may lend, in the order shown. */
export const LENDABLE_TOOLS = ["Read", "Glob", "Grep", "Write", "Edit", "Bash", "Computer"] as const;

export async function lendingList(): Promise<Lending> {
  return invoke<Lending>("lending_list", { log: null });
}

/** Lend tools on this computer to one of your pekos on another computer. */
export async function lendingSet(args: {
  peko: string;
  on?: string;
  tools: string[];
  roots: string[];
  ask: string[];
}): Promise<Lending> {
  return invoke<Lending>("lending_set", {
    peko: args.peko,
    on: args.on ?? null,
    tools: args.tools,
    roots: args.roots,
    askTools: args.ask,
  });
}

/** Take lending back: here, or on `computer` (another of yours). */
export async function lendingWithdraw(args: { computer?: string; peko?: string }): Promise<Lending> {
  return invoke<Lending>("lending_withdraw", {
    computer: args.computer ?? null,
    peko: args.peko ?? null,
  });
}

/** Allow or refuse a lent call waiting for you here. */
export async function lendingDecide(callId: string, allow: boolean): Promise<Lending> {
  return invoke<Lending>("lending_decide", { callId, allow });
}

/** How this computer connects to your other computers (runtime ADR-125). */
export async function networkStatus(): Promise<NetworkStatus> {
  return invoke<NetworkStatus>("network_status");
}

/** Change how this computer connects; the engine applies it at once. */
export async function networkSettingsSet(change: NetworkChange): Promise<NetworkStatus> {
  return invoke<NetworkStatus>("network_settings_set", { change });
}

export async function accountDevices(): Promise<AccountDevices> {
  return invoke<AccountDevices>("account_devices");
}

/**
 * Show a code that adds a device. It works once, for ten minutes.
 * Rejects with `not_signed_in` when this computer is not signed in to
 * PekoHub.
 */
export async function deviceAdd(): Promise<JoinCodeShown> {
  return invoke<JoinCodeShown>("device_add");
}

/** Join this computer to your account with a code from another device. */
export async function deviceJoin(code: string): Promise<AccountDevices> {
  return invoke<AccountDevices>("device_join", { code });
}

/** Remove a device from your account; returns the devices left. */
export async function deviceRemove(deviceId: string): Promise<AccountDevices> {
  return invoke<AccountDevices>("device_remove", { deviceId });
}

/** Decide something about your account; resolves to what happened. */
export async function securityDecide(id: string, approve: boolean): Promise<string> {
  return invoke<string>("security_decide", { id, approve });
}

/**
 * Look up a single channel's metadata + member count. Returns
 * `null` when the channel doesn't exist on the runtime.
 */
export async function channelGet(
  channelId: string,
  runtimeId?: RuntimeId,
): Promise<ChannelDetail | null> {
  return invoke<ChannelDetail | null>("channel_get", {
    channelId,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * List events on `channelId` since `since` (None = from the start).
 * Returns an empty array if the channel doesn't exist.
 */
export async function channelEvents(
  channelId: string,
  since?: string | null,
  runtimeId?: RuntimeId,
): Promise<ChannelEvent[]> {
  return invoke<ChannelEvent[]>("channel_events", {
    channelId,
    since: since ?? null,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * Search a conversation on this computer: its newest posts whose text
 * holds `query`, whatever the letters' case (`channel_peek` search mode).
 * At most `limit` of them.
 */
export async function channelSearch(
  channelId: string,
  query: string,
  runtimeId?: RuntimeId,
  limit = 50,
): Promise<ChannelEvent[]> {
  return invoke<ChannelEvent[]>("channel_events", {
    channelId,
    since: null,
    tail: limit,
    before: null,
    query,
    author: null,
    runtimeId: runtimeId ?? null,
  });
}

/** One page of a conversation, oldest first. */
export interface ChannelEventsPage {
  events: ChannelEvent[];
  /** The log line each of `events` is on, in step with it. */
  ids: string[];
  /** The line the page starts at: `before` for the page before it. */
  firstId: string | null;
  /** The conversation holds events older than this page. */
  hasMore: boolean;
}

/**
 * Read a conversation a page at a time: its newest `tail` events, or the
 * `tail` events before line `before` (a page's `firstId`).
 */
export async function channelEventsPage(
  channelId: string,
  tail: number,
  before?: string | null,
): Promise<ChannelEventsPage> {
  return invoke<ChannelEventsPage>("channel_events_page", {
    channelId,
    tail,
    before: before ?? null,
  });
}

/**
 * List the principal DIDs currently in `channelId`. Delegates to
 * the runtime's `ChannelMembers` IPC variant, which derives the
 * authoritative membership from the `Member*` event log.
 */
export async function channelMembers(
  channelId: string,
  runtimeId?: RuntimeId,
): Promise<ChannelMembers> {
  return invoke<ChannelMembers>("channel_members", {
    channelId,
    runtimeId: runtimeId ?? null,
  });
}

/** What starts a turn for a peko in a channel (ADR-082). */
export type WakePolicy = "human" | "mention" | "off";

/** A channel's kind, members, and how each member peko hosted here wakes. */
export interface ChannelInfo {
  channelId: string;
  kind: "dm" | "group";
  name: string;
  /** Actors in `kind:id` form, e.g. `user:local`, `principal:prin_…`. */
  members: string[];
  pekos: { name: string; localId: string; wake: WakePolicy }[];
  /** A group's owner and PekoHub registration (runtime ADR-092 D1/D5). */
  group?: {
    /** The owner manages the group from this computer. */
    homeHere: boolean;
    owner: string;
    hubId: string | null;
    page: string | null;
    visibility: "invite_only" | null;
    /**
     * The group has a signed member list (runtime ADR-150): it can be
     * renamed and handed over.
     */
    signed?: boolean;
  } | null;
  /**
   * Everyone in it once, with names — those on other computers too
   * (runtime ChannelInfo `people`). Empty from older runtimes.
   */
  people?: ChannelPerson[];
  /** When the group began: its home's time, not this copy's. */
  createdAt?: string | null;
}

/** One member of a channel, as people read it. */
export interface ChannelPerson {
  /** Canonical address, e.g. `principal:hub:<id>`, `user:local:local`. */
  address: string;
  /** Other forms they appear as here (a remote peko's `did:key`, a Hub address). */
  aliases: string[];
  /** `principal` (a peko) or `user` (a person). */
  kind: string;
  name: string | null;
  /** A person's PekoHub handle (runtime ADR-124): unique, where names repeat. */
  handle?: string | null;
  /** A peko's display name (runtime ADR-142 D7); its handle is `name`. */
  displayName?: string | null;
  /** This computer's person. */
  you: boolean;
  /** Hosted on this computer. */
  here: boolean;
}

/** Read a channel's kind, members, and pekos' wake policies (members only). */
export async function channelInfo(channelId: string): Promise<ChannelInfo> {
  return invoke<ChannelInfo>("channel_info", { channelId });
}

/**
 * Your messages to a peko on another computer that haven't reached it
 * yet (its computer has been asleep or off since), by message id. They
 * go out when it is back. Empty for a peko on this computer.
 */
export async function remotePekoUndelivered(name: string, runtimeId: string): Promise<string[]> {
  return invoke<string[]>("remote_peko_undelivered", { name, runtimeId });
}

/**
 * Runtime ADR-101: a group's board, changed with `op` first when given.
 * The change is posted as you (or as `senderName`, one of your pekos);
 * the runtime refuses what you may not do, with a reason.
 */
export async function channelBoard(
  channelId: string,
  op?: BoardOp,
  senderName?: string,
): Promise<BoardItem[]> {
  return invoke<BoardItem[]>("channel_board", {
    channelId,
    op: op ?? null,
    senderName: senderName ?? null,
  });
}

/**
 * Set how `principalName` wakes in a group. Only the peko's owner; a
 * DM always wakes on human posts and is refused. Resolves with the
 * policy now stored.
 */
export async function channelSetWake(
  channelId: string,
  principalName: string,
  wake: WakePolicy,
): Promise<WakePolicy> {
  return invoke<WakePolicy>("channel_set_wake", { channelId, principalName, wake });
}

/**
 * How often other pekos may wake one of your pekos in a group, and what
 * waits past that (runtime ADR-128).
 */
export interface ChannelWakes {
  /** A number as text, or `none`. */
  perHour: string;
  perDay: string;
  spentHour: number;
  spentDay: number;
  /** Posts to the peko that wait for the limit to have room. */
  held: number;
  /** When the limit next has room (RFC3339), when it holds posts now. */
  freeAt: string | null;
}

/**
 * Read how often other pekos may wake `principalName` in a group; with
 * `change`, set the limits (a number as text, or `none`) or let the peko
 * continue at once (`reset`) first. Only the peko's owner, groups only.
 */
export async function channelWakes(
  channelId: string,
  principalName: string,
  change: { perHour?: string; perDay?: string; reset?: boolean } = {},
): Promise<ChannelWakes> {
  return invoke<ChannelWakes>("channel_wakes", {
    channelId,
    principalName,
    perHour: change.perHour ?? null,
    perDay: change.perDay ?? null,
    reset: change.reset ?? false,
  });
}

/**
 * PR-2a: post a message to `channelId` from `senderName`. `parent`
 * is the optional task id of the message being replied to. Returns
 * the runtime-minted `task_id` (a UUID-shaped string) so the frontend
 * can correlate an inbound peko-stream event back to its outbound
 * post when PR-2b lights up the live stream.
 */
export async function channelPost(
  channelId: string,
  /** A peko to post as; `null` posts as you. */
  senderName: string | null,
  text: string,
  parent?: string | null,
  runtimeId?: RuntimeId,
  /** Absolute paths on this computer (runtime ADR-094). */
  attachments?: string[],
  /** Answers to a post's questions (runtime ADR-114); a root post only. */
  answers?: Answers,
  /** Reply to this message, by `msg_id` (runtime ADR-126). */
  replyTo?: string | null,
): Promise<string> {
  return invoke<string>("channel_post", {
    channelId,
    senderName,
    text,
    parent: parent ?? null,
    runtimeId: runtimeId ?? null,
    attachments: attachments ?? null,
    answers: answers ?? null,
    replyTo: replyTo ?? null,
  });
}

/**
 * PR-3: create a new channel owned by `creatorName`. The runtime
 * mints a fresh `ChannelId` (the `chan_<8 base36>` form), persists
 * the channel directory + initial `Created` event, and returns the
 * new id. Cross-runtime fan-out (TunnelChannelInvite) is a side
 * effect — the IPC response only acknowledges the local channel.
 */
export async function channelCreate(
  /** The peko that starts the group; `null` when you start it yourself. */
  creatorName: string | null,
  name: string,
  runtimeId?: RuntimeId,
): Promise<string> {
  return invoke<string>("channel_create", {
    creatorName,
    name,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * PR-3: add `inviteeName` to `channelId` (invited by `inviterName`).
 * The runtime adds the invitee to the channel's membership log
 * (local + remote members), and for any peer runtime that hosts the
 * invitee it emits a signed `TunnelChannelInvite` envelope to
 * bootstrap the receiver's local mirror. Returns the joined channel
 * + invitee ids.
 */
export async function channelInvite(
  channelId: string,
  /** The peko that invites; `null` when you do, as the group's owner. */
  inviterName: string | null,
  inviteeName: string,
  runtimeId?: RuntimeId,
): Promise<ChannelInviteResult> {
  return invoke<ChannelInviteResult>("channel_invite", {
    channelId,
    inviterName,
    inviteeName,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * PR-3: remove `principalName` from `channelId`. The runtime appends
 * a `MemberLeft` event to the log. Returns the channel + principal
 * ids. The local channel directory is NOT auto-removed when the
 * last local member leaves — the local mirror persists until the
 * creator explicitly deletes it.
 */
export async function channelLeave(
  channelId: string,
  /** A peko to remove; `null` leaves the group yourself. */
  principalName: string | null,
  runtimeId?: RuntimeId,
): Promise<ChannelLeaveResult> {
  return invoke<ChannelLeaveResult>("channel_leave", {
    channelId,
    principalName,
    runtimeId: runtimeId ?? null,
  });
}

/**
 * PR-2b: subscribe to live events for `channelId`. The runtime
 * replays events from `since` (None = from start) then forwards
 * live events until the connection closes. Each event is emitted on
 * Tauri's `peko-stream` channel as `StreamEvent::ChannelEvent` —
 * the `useChannelStreamInvalidator` hook subscribes to those.
 *
 * This call resolves only when the runtime closes the stream
 * (`Done`) or fails with a runtime-side error (the Tauri command
 * surfaces it as a `String` error). A long-lived watcher can be
 * restarted by re-invoking this function after a disconnect.
 */
export async function channelEventsWatch(
  channelId: string,
  since?: string,
  runtimeId?: RuntimeId,
): Promise<void> {
  return invoke<void>("channel_events_watch", {
    channelId,
    since: since ?? null,
    runtimeId: runtimeId ?? null,
  });
}

// ─── Privacy choices and crash reports (pekohub ADR-014) ─────────

/** The owner's two privacy switches, and whether they have seen them. */
export interface PrivacyChoices {
  acknowledged: boolean;
  crashReports: boolean;
  usageEvents: boolean;
}

export async function privacyGet(): Promise<PrivacyChoices> {
  return invoke("privacy_get");
}

export async function privacySet(choices: PrivacyChoices): Promise<PrivacyChoices> {
  return invoke("privacy_set", { choices });
}

// ─── Scheduled messages ──────────────────────────────────────────
//
// A message you wrote now, which the engine sends later exactly as if
// you had sent it then. The engine keeps it (with its own copy of the
// files), so it is sent late if the engine was off at its time. This
// computer's engine only.

/** Where a scheduled message goes: your chat with a peko, or a group. */
export type ScheduledTarget =
  | { kind: "peko"; name: string }
  | { kind: "channel"; channel: string };

/** A message waiting to be sent. */
export interface ScheduledMessage {
  id: string;
  target: ScheduledTarget;
  text: string;
  /** The engine's copies of the files, as paths on this computer. */
  attachments: string[];
  model: string | null;
  reply_to: string | null;
  /** RFC 3339. */
  deliver_at: string;
  created_at: string;
  /** Why it could not be sent when its time came. */
  error: string | null;
}

export interface ScheduledAddArgs {
  target: ScheduledTarget;
  text: string;
  deliverAt: Date;
  attachments?: string[];
  model?: string | null;
  replyTo?: string | null;
}

export async function scheduledAdd(args: ScheduledAddArgs): Promise<ScheduledMessage> {
  return invoke<ScheduledMessage>("scheduled_add", {
    target: args.target,
    text: args.text,
    deliverAt: args.deliverAt.toISOString(),
    attachments: args.attachments ?? [],
    model: args.model ?? null,
    replyTo: args.replyTo ?? null,
  });
}

/** Every message waiting to be sent, soonest first. */
export async function scheduledList(): Promise<ScheduledMessage[]> {
  return invoke<ScheduledMessage[]>("scheduled_list");
}

/** Change what a waiting message says, when it is sent, or both. */
export async function scheduledUpdate(
  id: string,
  change: { text?: string; deliverAt?: Date },
): Promise<ScheduledMessage> {
  return invoke<ScheduledMessage>("scheduled_update", {
    id,
    text: change.text ?? null,
    deliverAt: change.deliverAt?.toISOString() ?? null,
  });
}

export async function scheduledCancel(id: string): Promise<void> {
  await invoke("scheduled_cancel", { id });
}

/** Send a waiting message now, whether or not it could be sent before. */
export async function scheduledSendNow(id: string): Promise<void> {
  await invoke("scheduled_send_now", { id });
}
