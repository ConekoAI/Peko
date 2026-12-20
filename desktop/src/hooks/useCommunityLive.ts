// ADR-160. The rail owns the native connection. A channel can come and go
// without reconnecting or losing account events from other devices.
import { Channel, invoke } from "@tauri-apps/api/core";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useEffect, useSyncExternalStore } from "react";
import type { Community, CommunityResults, FeedPage } from "../lib/communities";

type Frame =
  | { type: "ready"; account: string | null }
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

export class Stream {
  private follows = new Set<string>();
  private rail: string[] = [];
  private open?: string;
  private callbacks = new Set<(event: Frame) => void>();
  private pending = Promise.resolve();

  constructor(
    readonly hub: string,
    readonly person: string | null,
    private client: QueryClient,
    private id: string,
  ) {}

  send(frame: object | null) {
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
    this.send({ type: "watch", community, channel, after });
    return () => {
      this.callbacks.delete(receive);
      this.send({ type: "unwatch" });
      this.open = undefined;
      this.sync();
    };
  }

  receive(frame: Frame) {
    const { hub, person, client } = this;
    const rail = ["joined-communities", hub, person];
    const refresh = (queryKey: unknown[]) => void client.invalidateQueries({ queryKey });
    if (frame.type === "ready") {
      refresh(rail);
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
}
