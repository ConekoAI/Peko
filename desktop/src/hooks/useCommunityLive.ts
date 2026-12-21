// ADR-160. The rail owns the native connection. A channel can come and go
// without reconnecting or losing account events from other devices.
import { Channel, invoke } from "@tauri-apps/api/core";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useEffect, useSyncExternalStore } from "react";
import { typingSettings } from "../lib/api";
import { useTypingSettings } from "./useTypingSettings";
import type { Community, CommunityResults, FeedPage } from "../lib/communities";

/** Someone typing in the open channel (runtime ADR-161 D5). */
export interface CommunityTypist {
  kind: "person" | "peko";
  id: string;
  handle: string;
  name: string | null;
  since: string;
}

/** Who is typing in the channel this window watches; you are never among them. */
export interface CommunityTyping {
  community: string;
  channel: string;
  who: CommunityTypist[];
  more: number;
}

type Frame =
  | { type: "ready"; account: string | null; typing?: boolean }
  | ({ type: "typing"; watchId: string } & CommunityTyping)
  | { type: "following" | "joined" | "summary" | "count"; community: string }
  | { type: "read"; community: string; channel: string; sequence: number }
  | { type: "latest"; community: string; channel: string; latest: number }
  | { type: "denied" | "reset"; community: string; channel?: string }
  | ({
      type: "page";
      community: string;
      channel: string;
      after: number;
    } & FeedPage);

export const safetyRefresh = 600_000;
const listeners = new Set<() => void>();
let active: Stream | undefined;
function publish(stream?: Stream) {
  active = stream;
  listeners.forEach((listener) => listener());
}
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useCommunityLive(hub: string, person: string | null) {
  return useSyncExternalStore(subscribe, () =>
    active?.hub === hub && active.person === person ? active : undefined,
  );
}

/**
 * Commands a connection may send in a minute (ADR-160 D6), less a margin
 * kept for the feed: typing starts stop short of it (ADR-161 D5).
 */
const COMMANDS_PER_MINUTE = 120;
const TYPING_STARTS_BELOW = 100;

export class Stream {
  private follows = new Set<string>();
  private rail: string[] = [];
  private open?: string;
  private callbacks = new Set<(event: Frame) => void>();
  private pending = Promise.resolve();
  /** ADR-161 D5: this Hub sends typing, and you chose to show yours. */
  private typingOn = false;
  private sharing = false;
  /** The watch that negotiated typing, and what it watches. */
  private watchId?: string;
  private watching?: { community: string; channel: string };
  /** Who is typing there, for the watch that is open. */
  typing: CommunityTyping | null = null;
  private typingListeners = new Set<() => void>();
  private sent: number[] = [];

  constructor(
    readonly hub: string,
    readonly person: string | null,
    private client: QueryClient,
    private id: string,
  ) {}

  send(frame: object | null) {
    if (frame) this.sent.push(Date.now());
    // Preserve unwatch/watch and acknowledgement order across async IPC.
    this.pending = this.pending
      .then(async () => {
        if (frame === null || active === this) {
          await invoke("community_live_send", { id: this.id, frame });
        }
      })
      .catch(() => {
        if (active === this)
          void invoke("community_live_send", {
            id: this.id,
            frame: null,
          }).catch(() => {});
      });
  }

  setRail(rail: Community[]) {
    this.rail = rail.map((space) => space.id);
    this.sync();
  }

  private sync() {
    const ids = this.open ? [this.open, ...this.rail] : this.rail;
    const next = new Set([...new Set(ids)].slice(0, 49));
    for (const community of this.follows) {
      if (!next.has(community)) this.send({ type: "unfollow", community });
    }
    for (const community of next) {
      if (!this.follows.has(community)) this.send({ type: "follow", community });
    }
    this.follows = next;
  }

  watch(community: string, channel: string, after: number, receive: (frame: Frame) => void) {
    this.open = community;
    this.sync();
    this.callbacks.add(receive);
    this.rewatch(community, channel, after);
    return () => {
      this.callbacks.delete(receive);
      this.send({ type: "unwatch" });
      this.watchId = undefined;
      this.watching = undefined;
      this.setTyping(null);
      this.open = undefined;
      this.sync();
    };
  }

  /**
   * Watch from `after` again. A Hub that sends typing gets it asked for,
   * under a new watch id, so nothing said for an older watch is shown.
   */
  rewatch(community: string, channel: string, after: number) {
    this.watching = { community, channel };
    if (this.typingOn) {
      this.watchId = crypto.randomUUID();
      this.send({ type: "watch", community, channel, after, typing: true, watchId: this.watchId });
    } else {
      this.watchId = undefined;
      this.send({ type: "watch", community, channel, after });
    }
  }

  /** Whether you show the Hub that you are typing: the engine's word on it, for this account. */
  setSharing(sharing: boolean) {
    this.sharing = sharing;
  }

  /**
   * Say that you are typing in the watched channel, or stopped. Starts
   * go only while you show typing and the minute's commands have room;
   * a stop goes whenever a start could have.
   */
  sendTyping(typing: boolean) {
    if (!this.typingOn || !this.watchId || !this.watching) return;
    const now = Date.now();
    this.sent = this.sent.filter((at) => now - at < 60_000);
    const room = typing ? TYPING_STARTS_BELOW : COMMANDS_PER_MINUTE - 5;
    if ((typing && !this.sharing) || this.sent.length >= room) return;
    this.send({ type: typing ? "typing" : "typing_stop", ...this.watching });
  }

  private setTyping(typing: CommunityTyping | null) {
    if (this.typing === typing) return;
    this.typing = typing;
    this.typingListeners.forEach((listener) => listener());
  }

  subscribeTyping = (listener: () => void) => {
    this.typingListeners.add(listener);
    return () => {
      this.typingListeners.delete(listener);
    };
  };

  receive(frame: Frame) {
    const { hub, person, client } = this;
    const rail = ["joined-communities", hub, person];
    const refresh = (queryKey: unknown[]) => void client.invalidateQueries({ queryKey });
    if (frame.type === "ready") {
      this.typingOn = frame.typing === true;
      refresh(rail);
      return;
    }
    // ADR-161 D5: typing refreshes nothing and moves no cursor.
    if (frame.type === "typing") {
      if (frame.watchId === this.watchId) {
        const { community: c, channel, who, more } = frame;
        this.setTyping(who.length || more ? { community: c, channel, who, more } : null);
      }
      return;
    }
    const community = frame.community;
    const reads = ["community-reads", hub, person, community];
    if (frame.type === "read" || frame.type === "latest") {
      client.setQueryData<CommunityResults["reads"]>(
        reads,
        (old) =>
          old && {
            channels: old.channels.map((r) => {
              if (r.channelId !== frame.channel) return r;
              return frame.type === "read"
                ? { ...r, sequence: Math.max(r.sequence, frame.sequence) }
                : { ...r, latest: frame.latest };
            }),
          },
      );
      // A slower HTTP snapshot must not overwrite this update.
      if (client.isFetching({ queryKey: reads })) refresh(reads);
      return;
    }
    if (frame.type === "denied" && !frame.channel) this.follows.delete(community);
    if (frame.type !== "page" && frame.type !== "reset") {
      if (frame.type !== "following") refresh(rail);
      if (this.open === community || frame.type === "joined" || frame.type === "denied") {
        refresh(["community", hub]);
        refresh(["community-role", hub, person, community]);
        refresh(reads);
      }
    }
    this.callbacks.forEach((receive) => receive(frame));
  }
}

/** Who is typing in `channel` of `community`, while this window watches it. */
export function useCommunityTyping(
  hub: string,
  person: string | null,
  community: string,
  channel: string,
): CommunityTyping | null {
  const stream = useCommunityLive(hub, person);
  const typing = useSyncExternalStore(
    (listener) => stream?.subscribeTyping(listener) ?? (() => {}),
    () => stream?.typing ?? null,
  );
  return typing && typing.community === community && typing.channel === channel ? typing : null;
}

/**
 * Whether the engine says to show your typing for `person` on this Hub:
 * its choice for that same account, and nothing while it is unknown.
 */
async function sharesTyping(person: string | null): Promise<boolean> {
  if (!person) return false;
  try {
    const settings = await typingSettings();
    return (
      settings.enabled &&
      (settings.account === person || settings.account === `user:hub:${person}`)
    );
  } catch {
    return false;
  }
}

export function useLiveRail(hub: string, person: string | null, ready: boolean, rail?: Community[]) {
  const client = useQueryClient();
  const stream = useCommunityLive(hub, person);
  useEffect(() => {
    // D9 rollout gate. Older Hubs and disconnected sockets use the HTTP path.
    if (!ready || import.meta.env.VITE_COMMUNITY_LIVE !== "1") return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    let current: Stream;
    let backoff = 1000;
    async function connect() {
      const id = crypto.randomUUID();
      const events = new Channel<Frame>();
      const session = new Stream(hub, person, client, id);
      current = session;
      let since = 0;
      events.onmessage = (frame) => {
        if (stopped || current !== session) return;
        if (frame.type === "ready" && frame.account === person) {
          since = Date.now();
          publish(session);
          if (frame.typing) {
            void sharesTyping(person).then((sharing) => {
              if (current === session) session.setSharing(sharing);
            });
          }
        }
        if (active === session) session.receive(frame);
      };
      try {
        await invoke("community_live", { hub, account: person, id, events });
      } catch {
        // A build without the command still has HTTP.
      } finally {
        events.onmessage = () => {};
        if (active === session) publish();
        if (!stopped) {
          if (since && Date.now() - since > 30_000) backoff = 1000;
          timer = setTimeout(connect, backoff * (0.75 + Math.random() * 0.25));
          backoff = Math.min(30_000, backoff * 2);
        }
      }
    }
    void connect();
    return () => {
      stopped = true;
      clearTimeout(timer);
      if (active === current) publish();
      current.send(null);
    };
  }, [hub, person, ready, client]);
  useEffect(() => {
    stream?.setRail(rail ?? []);
  }, [stream, rail]);
  // ADR-161 D3: a change of the setting reaches the open connection.
  const settings = useTypingSettings();
  useEffect(() => {
    if (!stream || !settings) return;
    stream.setSharing(
      !!person &&
        settings.enabled &&
        (settings.account === person || settings.account === `user:hub:${person}`),
    );
  }, [stream, settings, person]);
}
