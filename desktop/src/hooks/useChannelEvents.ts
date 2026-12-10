import { useCallback, useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import {
  channelEvents,
  channelEventsPage,
  channelEventsWatch,
  type ChannelEvent,
  type ChannelEventsPage,
  type RuntimeId,
} from "../lib/api";
import { rethrowAsChannelError, type ChannelError } from "../lib/channelErrors";
import type { StreamEvent } from "../types";

const DEFAULT_RUNTIME_ID = "local";

function effectiveRuntimeId(runtimeId?: RuntimeId): string {
  return runtimeId ?? DEFAULT_RUNTIME_ID;
}

/**
 * Fetch the full event log for one channel. `since` is the cursor
 * returned by the prior fetch — None / null means "from the start".
 *
 * PR-1 ships read-only with a 10s refetchInterval fallback so the
 * UI auto-refreshes even if the daemon hasn't emitted a `peko-stream`
 * event yet. PR-2 wires the actual event subscription and bumps
 * `staleTime` so the interval becomes a safety net, not the primary
 * mechanism.
 *
 * Reads are membership-gated runtime-side (ADR-058): when the local
 * principal is not a member of the channel, the query rejects with a
 * `ChannelError` whose `kind === "forbidden"` so the UI can render a
 * membership gate instead of a generic failure.
 */
export function useChannelEvents(
  channelId: string | undefined,
  since?: string | null,
  runtimeId?: RuntimeId,
) {
  const rid = effectiveRuntimeId(runtimeId);
  return useQuery<ChannelEvent[], ChannelError>({
    queryKey: ["channel-events", rid, channelId, since ?? null] as const,
    enabled: !!channelId,
    queryFn: () => channelEvents(channelId!, since, rid).catch(rethrowAsChannelError),
    staleTime: 5_000,
    refetchInterval: 10_000,
  });
}

/** How many events a chat opens on, and each earlier page holds. */
export const CHANNEL_PAGE = 100;

/**
 * What is loaded of a conversation: one unbroken run of its log, oldest
 * first, from `firstId` to its newest event.
 */
export type ChannelLog = ChannelEventsPage;

function line(id: string | undefined): number | null {
  if (id === undefined || !/^\d+$/.test(id)) return null;
  return Number(id);
}

/**
 * Join the newest page onto what is already loaded. The log only grows,
 * and a line never changes, so the lines `held` has from before `page`
 * starts stay, and `page` replaces the rest. When `page` starts after
 * `held` ends (more arrived between two reads than a page holds), or
 * either has no line numbers, `page` stands alone: a run with a hole in
 * it would show a conversation missing its middle.
 */
export function joinNewest(held: ChannelLog | undefined, page: ChannelEventsPage): ChannelLog {
  const pageStart = line(page.ids[0]);
  if (!held || pageStart === null || page.ids.length !== page.events.length) return page;
  if (held.ids.length !== held.events.length || held.ids.length === 0) return page;
  const heldStart = line(held.ids[0]);
  const heldEnd = line(held.ids[held.ids.length - 1]);
  if (heldStart === null || heldEnd === null || pageStart > heldEnd + 1) return page;
  // Nothing held is older than the page: the page is the whole of it.
  if (pageStart <= heldStart) return page;
  const keep = held.ids.findIndex((id) => (line(id) ?? Infinity) >= pageStart);
  const cut = keep === -1 ? held.ids.length : keep;
  return {
    events: [...held.events.slice(0, cut), ...page.events],
    ids: [...held.ids.slice(0, cut), ...page.ids],
    firstId: held.firstId,
    hasMore: held.hasMore,
  };
}

/** Put an earlier page in front of what is loaded. */
export function joinEarlier(held: ChannelLog, page: ChannelEventsPage): ChannelLog {
  const heldStart = line(held.ids[0]);
  // Only what is older than the loaded run: a page read twice adds nothing.
  const older = page.ids
    .map((id, i) => ({ id, event: page.events[i] }))
    .filter(({ id }) => heldStart === null || (line(id) ?? Infinity) < heldStart);
  return {
    events: [...older.map((o) => o.event), ...held.events],
    ids: [...older.map((o) => o.id), ...held.ids],
    firstId: page.firstId ?? held.firstId,
    // An empty page means there was nothing before, whatever was said.
    hasMore: page.hasMore && page.firstId !== null,
  };
}

/**
 * A conversation as a chat shows it: its newest page when it opens, kept
 * up to date as posts arrive, and earlier pages as the reader asks for
 * them (`loadEarlier`, while `hasEarlier`). Chats with a person and
 * groups page the way a chat with a peko does.
 *
 * What is loaded lives in the query cache as one run of the log, so a
 * refresh joins onto it and never drops the earlier pages.
 */
export function useChannelLog(channelId: string | undefined, runtimeId?: RuntimeId) {
  const qc = useQueryClient();
  const rid = effectiveRuntimeId(runtimeId);
  const queryKey = ["channel-events", rid, channelId, "log"] as const;
  const query = useQuery<ChannelLog, ChannelError>({
    queryKey,
    enabled: !!channelId,
    queryFn: async () => {
      const page = await channelEventsPage(channelId!, CHANNEL_PAGE).catch(rethrowAsChannelError);
      // Read after the await: an earlier page may have been added meanwhile.
      return joinNewest(qc.getQueryData<ChannelLog>(queryKey), page);
    },
    staleTime: 5_000,
    refetchInterval: 10_000,
  });
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const [earlierError, setEarlierError] = useState<string | null>(null);
  useEffect(() => {
    setLoadingEarlier(false);
    setEarlierError(null);
  }, [channelId, rid]);

  const log = query.data;
  const hasEarlier = !!log && log.hasMore && log.firstId !== null;
  const loadEarlier = useCallback(
    async (beforeJoin?: () => void): Promise<boolean> => {
      const key = ["channel-events", rid, channelId, "log"] as const;
      const held = qc.getQueryData<ChannelLog>(key);
      if (!channelId || !held || !held.hasMore || held.firstId === null) return false;
      setLoadingEarlier(true);
      setEarlierError(null);
      try {
        const page = await channelEventsPage(channelId, CHANNEL_PAGE, held.firstId);
        beforeJoin?.();
        qc.setQueryData<ChannelLog>(key, (now) => (now ? joinEarlier(now, page) : now));
        return true;
      } catch (err) {
        setEarlierError(err instanceof Error ? err.message : String(err));
        return false;
      } finally {
        setLoadingEarlier(false);
      }
    },
    [qc, rid, channelId],
  );

  return {
    events: log?.events,
    /** The log line of each event, in step with `events`. */
    ids: log?.ids,
    isLoading: query.isLoading,
    error: query.error,
    refetch: query.refetch,
    hasEarlier,
    loadingEarlier,
    earlierError,
    loadEarlier,
  };
}

/**
 * PR-2 hook skeleton: subscribe to `peko-stream` and invalidate
 * `["channel-events", channelId]` when a `channel_event` message
 * arrives for this channel. PR-1 already includes the listener
 * skeleton so the hook surface is stable across PRs; the actual
 * `peko-stream` emit on the daemon side lands in PR-2's runtime
 * commit.
 *
 * The `onInviteReceived` callback (PR-3) is also wired here so the
 * toast surface doesn't have to subscribe separately.
 *
 * Wire shape (PR-2b + audit-fix): the Rust `StreamEvent` enum has
 * `#[serde(tag = "type", rename_all = "camelCase")]` so the daemon
 * emits `{type: "channel_event", channelId: "...", payload: {...},
 * timestamp: "..."}`. We filter on `type === "channel_event"` and
 * `channelId === channelId` — the camelCase field name matches the
 * chat-side `useIpcStream` convention (which reads `payload.type` +
 * `payload.content`).
 */
export function useChannelStreamInvalidator(
  channelId: string | undefined,
  runtimeId?: RuntimeId,
  onInviteReceived?: (channelId: string) => void,
) {
  const qc = useQueryClient();
  const rid = effectiveRuntimeId(runtimeId);

  useEffect(() => {
    if (!channelId) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void (async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        const handle = await listen<StreamEvent>("peko-stream", (event) => {
          if (cancelled) return;
          const payload = event.payload;
          // `type` is the enum tag from `StreamEvent` (serde tag = "type",
          // variant renamed to "channel_event"). Filter on `channelId`
          // (camelCase) which the runtime-side rename_all produces.
          if (
            payload.type !== "channel_event" ||
            payload.channelId !== channelId
          ) {
            return;
          }
          // Inbound event for the channel we're viewing: refresh
          // both the event log + the channel detail.
          void qc.invalidateQueries({
            queryKey: ["channel-events", rid, channelId],
          });
          void qc.invalidateQueries({
            queryKey: ["channel", rid, channelId],
          });
          // Someone may have joined or left: the roster and the header's
          // count come from these.
          void qc.invalidateQueries({
            queryKey: ["channel-members", rid, channelId],
          });
          void qc.invalidateQueries({ queryKey: ["channel-info", channelId] });
          // A post may carry a board change (runtime ADR-101).
          void qc.invalidateQueries({ queryKey: ["channel-board", channelId] });
          // The runtime's synthetic Created event for an inbound
          // invite carries `payload.kind === "channel_invite_received"`
          // (mirrors `peko_protocol::channel::ChannelEvent`'s
          // `kind` tag). Surface it as a toast + refresh the
          // channel list so the sidebar picks up the new entry.
          const inner = payload.payload;
          const innerKind =
            inner && typeof inner === "object" && "kind" in inner
              ? (inner as { kind?: string }).kind
              : undefined;
          if (innerKind === "channel_invite_received") {
            void qc.invalidateQueries({ queryKey: ["channels", rid] });
            onInviteReceived?.(channelId);
          }
        });
        if (cancelled) {
          handle();
          return;
        }
        unlisten = handle;
      } catch (e) {
        // Tauri event API unavailable (dev / non-desktop). Falls back
        // to the `refetchInterval` polling path above.
        if (!cancelled) {
          console.warn("[peko-desktop] peko-stream subscribe failed:", e);
        }
      }
    })();

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [channelId, rid, qc, onInviteReceived]);
}

/**
 * PR-2b: kick off the long-lived `ChannelEventsWatch` subscription
 * for `channelId`. The runtime replays events from `since` then
 * forwards live events via the `peko-stream` Tauri event channel —
 * `useChannelStreamInvalidator` (above) is the listener half and
 * invalidates the matching query keys. This hook is the producer
 * half: the Tauri command blocks until the runtime closes the
 * stream, so we run it in a fire-and-forget task and surface
 * failures as `console.warn` rather than blocking the UI.
 *
 * Lifecycle: the subscription survives route changes because the
 * Tauri backend holds the connection, but is torn down on
 * component unmount via `since` cursor swap (the next mount restarts
 * with a fresh `since`). For now this is best-effort — a future
 * PR can hoist it to a top-level provider if multi-page navigation
 * proves flaky.
 */
export function useChannelEventsWatch(
  channelId: string | undefined,
  since?: string | null,
  runtimeId?: RuntimeId,
) {
  useEffect(() => {
    if (!channelId) return;
    let cancelled = false;
    void (async () => {
      try {
        await channelEventsWatch(channelId, since ?? undefined, runtimeId);
      } catch (e) {
        if (!cancelled) {
          console.warn("[peko-desktop] channel_events_watch failed:", e);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [channelId, since, runtimeId]);
}