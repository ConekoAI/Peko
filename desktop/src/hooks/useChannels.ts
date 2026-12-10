import { track } from "../lib/usage";
import { useMemo } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { isChannelForbidden } from "../lib/channelErrors";

import type { BoardItem, BoardOp } from "../types";
import {
  groupRemoveMember,
  groupRename,
  groupSetAdmin,
  groupTransfer,
  channelBoard,
  channelCreate,
  channelGet,
  channelInfo,
  channelSetWake,
  channelWakes,
  type ChannelWakes,
  channelInvite,
  channelLeave,
  channelList,
  channelMembers,
  type ChannelDetail,
  type ChannelInviteResult,
  type ChannelLeaveResult,
  type ChannelMembers,
  type ChannelSummary,
  type RuntimeId,
  type ChannelInfo,
  type WakePolicy,
} from "../lib/api";
import { rethrowAsChannelError, type ChannelError } from "../lib/channelErrors";

const DEFAULT_RUNTIME_ID = "local";

function effectiveRuntimeId(runtimeId?: RuntimeId): string {
  return runtimeId ?? DEFAULT_RUNTIME_ID;
}

// ─── Channel list ─────────────────────────────────────────────────
//
// The runtime's `channel_list` IPC is per-principal: it returns the
// channels where the named principal is a member. For the desktop
// sidebar we want a unified list across all local principals. So
// `useChannels` fans out: it issues one query per principal, then
// dedupes by `channelId` in the render. The query key includes the
// runtimeId so cross-runtime principals route correctly (PR #5).
//
// `channel_list` / `channel_members` are membership-gated
// runtime-side (ADR-058): rejections are classified into typed
// `ChannelError`s (`kind === "forbidden"` when the gate refused the
// read) so the UI can render a membership gate instead of a generic
// failure.

export interface ChannelRow extends ChannelSummary {
  /**
   * The principals (on this runtime) that are members of this channel.
   * Useful for the sidebar's "active members" hint — derived from
   * the fan-out query, not a separate IPC.
   */
  memberPrincipals: string[];
}

/**
 * True for a peko's direct-message channel (`dm_<64 hex>`, ADR-082):
 * the one continuous thread the Chat view shows. Groups are
 * `chan_<8 base36>`. `channel_list` returns both kinds.
 */
export function isDirectChannel(channelId: string): boolean {
  return channelId.startsWith("dm_");
}

/**
 * The group channels the given pekos belong to, merged across pekos.
 * DM channels are left out — each is a peko's chat, shown in Chat.
 */
export function useChannels(
  principalNames: string[],
  runtimeId?: RuntimeId,
) {
  const rid = effectiveRuntimeId(runtimeId);

  // Per-principal sub-queries. `useQueries` would be cleaner but
  // TanStack Query v5's `useQueries` typing for heterogeneous
  // filters is awkward; N small queries + merge is fine for the
  // fan-out counts a desktop session has (≤ a few dozen principals).
  const subQueries = useMemo(
    () =>
      principalNames.map((name) => ({
        queryKey: ["channels", rid, name] as const,
        queryFn: () => channelList(name, rid).catch(rethrowAsChannelError),
        staleTime: 30_000,
      })),
    [principalNames.join("|"), rid],
  );

  const merged = useQuery<ChannelRow[], ChannelError>({
    queryKey: ["channels", rid, principalNames.join("|")] as const,
    enabled: principalNames.length > 0,
    queryFn: async () => {
      const results = await Promise.all(
        subQueries.map((q) => q.queryFn()),
      );
      const dedupe = new Map<string, ChannelRow>();
      for (let i = 0; i < results.length; i++) {
        const name = principalNames[i];
        for (const row of results[i]) {
          if (isDirectChannel(row.channelId)) continue;
          const existing = dedupe.get(row.channelId);
          if (existing) {
            existing.memberPrincipals.push(name);
          } else {
            dedupe.set(row.channelId, {
              ...row,
              memberPrincipals: [name],
            });
          }
        }
      }
      return Array.from(dedupe.values()).sort((a, b) =>
        a.channelId.localeCompare(b.channelId),
      );
    },
    staleTime: 30_000,
  });

  return merged;
}

/**
 * List channels for a single principal — used by the per-principal
 * sidebar variant when only one principal is in scope. Thin wrapper
 * over `channelList` so the call site doesn't import the API module
 * directly.
 */
export function useChannelsForPrincipal(
  principalName: string | undefined,
  runtimeId?: RuntimeId,
) {
  const rid = effectiveRuntimeId(runtimeId);
  return useQuery<ChannelSummary[], ChannelError>({
    queryKey: ["channels", rid, principalName] as const,
    enabled: !!principalName,
    queryFn: () =>
      channelList(principalName!, rid).catch(rethrowAsChannelError),
    staleTime: 30_000,
  });
}

// ─── Single channel detail + members ──────────────────────────────

export function useChannel(
  channelId: string | undefined,
  runtimeId?: RuntimeId,
) {
  const rid = effectiveRuntimeId(runtimeId);
  return useQuery<ChannelDetail | null, ChannelError>({
    queryKey: ["channel", rid, channelId] as const,
    enabled: !!channelId,
    queryFn: () => channelGet(channelId!, rid).catch(rethrowAsChannelError),
    staleTime: 5_000,
  });
}

export function useChannelMembers(
  channelId: string | undefined,
  runtimeId?: RuntimeId,
) {
  const rid = effectiveRuntimeId(runtimeId);
  return useQuery<ChannelMembers, ChannelError>({
    queryKey: ["channel-members", rid, channelId] as const,
    enabled: !!channelId,
    queryFn: () =>
      channelMembers(channelId!, rid).catch(rethrowAsChannelError),
    staleTime: 5_000,
  });
}

// ─── Mutations (PR-3) ────────────────────────────────────────────────
//
// Each mutation invalidates the channel list + the affected
// channel-detail / members queries so the sidebar + view update
// without a manual refresh. Cross-runtime fan-out (TunnelChannelInvite)
// is a runtime-side side-effect; the IPC response only acknowledges
// the local channel.

/**
 * PR-3: create a new channel. Resolves with the runtime-minted
 * `channelId` so the caller can navigate to `/channels/<id>`
 * without a follow-up list refresh. Invalidates the channel list so
 * the sidebar shows the new row.
 */
/** The desktop's own actor: the terminal is always the local user (ADR-081). */
/** You, as the engine names you in rosters. */
export const LOCAL_USER = "user:local";

/**
 * Create a group with `creatorName` as its first member, then have
 * that peko invite the local user — a group created over IPC holds
 * only its creator, and the user could otherwise neither read nor
 * post in it.
 */
export function useChannelCreate(runtimeId?: RuntimeId) {
  const qc = useQueryClient();
  const rid = effectiveRuntimeId(runtimeId);
  return useMutation<string, ChannelError, { creatorName: string | null; name: string }>({
    mutationFn: async (vars) => {
      try {
        const channelId = await channelCreate(vars.creatorName, vars.name, rid);
        // A group one of your pekos starts has you in it too. One you
        // start yourself already does (runtime ADR-150 D1).
        if (vars.creatorName) await channelInvite(channelId, vars.creatorName, LOCAL_USER, rid);
        return channelId;
      } catch (e) {
        return rethrowAsChannelError(e);
      }
    },
    onSuccess: () => {
      track("group_created");
      qc.invalidateQueries({ queryKey: ["channels", rid] });
    },
  });
}

/**
 * PR-3: add a principal to an existing channel. Invalidates the
 * channel list + the affected channel-detail / members queries so
 * the React side picks up the new member row without a manual
 * refresh. Cross-runtime fan-out (TunnelChannelInvite) happens on
 * the runtime side; the IPC response only acknowledges the local
 * invite.
 */
export function useChannelInvite(channelId: string | undefined, runtimeId?: RuntimeId) {
  const qc = useQueryClient();
  const rid = effectiveRuntimeId(runtimeId);
  return useMutation<ChannelInviteResult, ChannelError, { inviterName: string | null; inviteeName: string }>({
    mutationFn: (vars) => {
      if (!channelId) {
        return Promise.reject(new Error("channelId is required for invite"));
      }
      return channelInvite(channelId, vars.inviterName, vars.inviteeName, rid).catch(
        rethrowAsChannelError,
      );
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["channels", rid] });
      qc.invalidateQueries({ queryKey: ["channel", rid, channelId] });
      qc.invalidateQueries({ queryKey: ["channel-members", rid, channelId] });
      qc.invalidateQueries({ queryKey: ["channel-events", rid, channelId] });
      // The header counts members from the group's info.
      qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
    },
  });
}

/**
 * PR-3: remove a principal from an existing channel. Same
 * invalidation contract as `useChannelInvite`. Callers should
 * navigate away from the channel route when the leaver was the
 * last local member.
 */
export function useChannelLeave(channelId: string | undefined, runtimeId?: RuntimeId) {
  const qc = useQueryClient();
  const rid = effectiveRuntimeId(runtimeId);
  return useMutation<ChannelLeaveResult, ChannelError, { principalName: string | null }>({
    mutationFn: (vars) => {
      if (!channelId) {
        return Promise.reject(new Error("channelId is required for leave"));
      }
      return channelLeave(channelId, vars.principalName, rid).catch(rethrowAsChannelError);
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["channels", rid] });
      qc.invalidateQueries({ queryKey: ["channel", rid, channelId] });
      qc.invalidateQueries({ queryKey: ["channel-members", rid, channelId] });
      qc.invalidateQueries({ queryKey: ["channel-events", rid, channelId] });
      // The group list hides groups whose info no longer lists you.
      qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
    },
  });
}
// ─── Kind and wake policy (ADR-082) ───────────────────────────────

/**
 * A channel's kind (`dm` / `group`), members, and how each of its pekos
 * on this runtime wakes. Members only; local runtime only.
 */
export function useChannelInfo(channelId: string | undefined) {
  return useQuery<ChannelInfo, ChannelError>(channelInfoQuery(channelId));
}

/** The query `useChannelInfo` runs, for `useQueries` over many groups. */
export function channelInfoQuery(channelId: string | undefined) {
  return {
    queryKey: ["channel-info", channelId] as const,
    enabled: !!channelId,
    queryFn: () => channelInfo(channelId!).catch(rethrowAsChannelError),
    staleTime: 10_000,
    // A new admin, owner or name made on another computer leaves no
    // message to wake this on: look again now and then.
    refetchInterval: 30_000,
    // Not a member is an answer, not a hiccup: don't retry it.
    retry: (count: number, error: ChannelError) => !isChannelForbidden(error) && count < 3,
  };
}

/**
 * Whether you have left a group: the engine refuses its info to
 * non-members, or its roster lacks you.
 */
export function hasLeftGroup(info: ChannelInfo | undefined, error: unknown): boolean {
  return (!!error && isChannelForbidden(error)) || (!!info?.members && !info.members.includes(LOCAL_USER));
}

// ─── Board (runtime ADR-101) ─────────────────────────────────────

/** A group's board: what is open, being worked, blocked, and lately done. */
export function useChannelBoard(channelId: string | undefined, enabled = true) {
  return useQuery<BoardItem[], ChannelError>({
    queryKey: ["channel-board", channelId],
    enabled: !!channelId && enabled,
    queryFn: () => channelBoard(channelId!).catch(rethrowAsChannelError),
    staleTime: 10_000,
    retry: (count, error) => !isChannelForbidden(error) && count < 3,
  });
}

/** Change a group's board as you; the reply is the board as it now stands. */
export function useChangeBoard(channelId: string | undefined) {
  const qc = useQueryClient();
  return useMutation<BoardItem[], ChannelError, BoardOp>({
    mutationFn: (op) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return channelBoard(channelId, op).catch(rethrowAsChannelError);
    },
    onSuccess: (items) => {
      qc.setQueryData(["channel-board", channelId], items);
    },
  });
}

/**
 * Set what starts a turn for one of your pekos in a group: every human
 * message (`human`), messages that @mention it (`mention`, the default),
 * or nothing (`off`). Refreshes the channel's info on success.
 */
export function useSetChannelWake(channelId: string | undefined) {
  const qc = useQueryClient();
  return useMutation<WakePolicy, ChannelError, { pekoName: string; wake: WakePolicy }>({
    mutationFn: (vars) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return channelSetWake(channelId, vars.pekoName, vars.wake).catch(rethrowAsChannelError);
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
    },
  });
}

/** Take a member out of a group managed here (runtime ADR-133 D11). */
export function useRemoveGroupMember(channelId: string | undefined) {
  const qc = useQueryClient();
  return useMutation<void, ChannelError, { member: string }>({
    mutationFn: (vars) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return groupRemoveMember(channelId, vars.member).catch(rethrowAsChannelError);
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
      void qc.invalidateQueries({ queryKey: ["channel-members"] });
    },
  });
}

// ─── Who runs a group (runtime ADR-150) ──────────────────────────

/** Read a group again everywhere it is shown, after its roster changed. */
function useGroupChanged(channelId: string | undefined) {
  const qc = useQueryClient();
  return () => {
    void qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
    void qc.invalidateQueries({ queryKey: ["channel-members"] });
    void qc.invalidateQueries({ queryKey: ["channels"] });
    void qc.invalidateQueries({ queryKey: ["channel"] });
    void qc.invalidateQueries({ queryKey: ["person-groups"] });
  };
}

/** Make a member an admin of a group, or (`remove`) stop them being one. */
export function useSetGroupAdmin(channelId: string | undefined) {
  const changed = useGroupChanged(channelId);
  return useMutation<void, ChannelError, { member: string; remove: boolean }>({
    mutationFn: (vars) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return groupSetAdmin(channelId, vars.member, vars.remove).catch(rethrowAsChannelError);
    },
    onSuccess: changed,
  });
}

/** Hand a group to another of its members, who becomes its owner. */
export function useTransferGroup(channelId: string | undefined) {
  const changed = useGroupChanged(channelId);
  return useMutation<void, ChannelError, { to: string }>({
    mutationFn: (vars) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return groupTransfer(channelId, vars.to).catch(rethrowAsChannelError);
    },
    onSuccess: changed,
  });
}

/** Rename a group. */
export function useRenameGroup(channelId: string | undefined) {
  const changed = useGroupChanged(channelId);
  return useMutation<void, ChannelError, { name: string }>({
    mutationFn: (vars) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return groupRename(channelId, vars.name).catch(rethrowAsChannelError);
    },
    onSuccess: changed,
  });
}

// ─── Wakes by other pekos (runtime ADR-128) ──────────────────────

/**
 * How often other pekos may wake one of your pekos in a group, what is
 * spent and what waits. Read again every 15 s while shown, so posts that
 * start to wait appear without a reload. An engine that predates the
 * request answers with an error, and the caller shows nothing.
 */
export function useChannelWakes(channelId: string | undefined, pekoName: string | undefined) {
  return useQuery<ChannelWakes, ChannelError>({
    queryKey: ["channel-wakes", channelId, pekoName],
    enabled: !!channelId && !!pekoName,
    queryFn: () => channelWakes(channelId!, pekoName!).catch(rethrowAsChannelError),
    refetchInterval: 15_000,
    retry: false,
  });
}

/** Set a peko's wake limits in a group, or let it continue at once. */
export function useChangeChannelWakes(channelId: string | undefined) {
  const qc = useQueryClient();
  return useMutation<
    ChannelWakes,
    ChannelError,
    { pekoName: string; perHour?: string; perDay?: string; reset?: boolean }
  >({
    mutationFn: ({ pekoName, ...change }) => {
      if (!channelId) return Promise.reject(new Error("channel id required"));
      return channelWakes(channelId, pekoName, change).catch(rethrowAsChannelError);
    },
    onSuccess: (wakes, vars) => {
      qc.setQueryData(["channel-wakes", channelId, vars.pekoName], wakes);
      // A held request leaves the peko's approvals once it continues.
      void qc.invalidateQueries({ queryKey: ["approvals"] });
    },
  });
}
