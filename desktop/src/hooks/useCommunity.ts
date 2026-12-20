import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { configuredHubUrl, hubCommunity } from "../lib/api";
import { mergeMessages, type CommunityMessage } from "../lib/communities";
import { usePekohubBundle } from "./useRuntimes";
import { safetyRefresh, useCommunityLive, useLiveRail } from "./useCommunityLive";
import { useSettings } from "./useSettings";
import { useHubAccount } from "./useYourProfile";

export function useCommunityAccount() {
  const settings = useSettings();
  const hub = configuredHubUrl(settings.data);
  const bundle = usePekohubBundle();
  const signedIn = !!bundle.data;
  const account = useHubAccount(hub, signedIn).data;
  const person = signedIn && account ? (account.id ?? account.handle) : null;
  return { hub, person, ready: !settings.isPending && !bundle.isPending };
}

export function useJoinedCommunities() {
  const { hub, person, ready } = useCommunityAccount();
  const live = useCommunityLive(hub, person);
  const query = useQuery({
    queryKey: ["joined-communities", hub, person],
    enabled: ready && !!person,
    queryFn: async () => (await hubCommunity(hub, { kind: "joined" })).communities,
    retry: false,
    refetchInterval: (q) => (live && (q.state.data?.length ?? 0) <= 48 ? safetyRefresh : 60_000),
  });
  useLiveRail(hub, person, ready, query.data);
  return query;
}

// Mount once per Hub and channel. Only the open channel needs a live
// request. A late native response after navigation must not restart it.
export function useCommunityFeed(
  hub: string,
  community: string,
  channel: string,
  signed = false,
  person: string | null = null,
) {
  const live = useCommunityLive(hub, person);
  const cursor = useRef<number | undefined>(undefined);
  const generation = useRef(0);
  const [rows, setRows] = useState<CommunityMessage[]>([]);
  const [before, setBefore] = useState<number>();
  const [status, setStatus] = useState<"loading" | "live" | "retrying" | "gone">("loading");
  const [older, setOlder] = useState<"idle" | "loading" | "error">("idle");
  useEffect(() => {
    cursor.current = undefined;
    generation.current++;
    setRows([]);
    setBefore(undefined);
    setOlder("idle");
    setStatus("loading");
  }, [hub, person, community, channel, signed]);
  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    let unwatch: (() => void) | undefined;
    function clear() {
      generation.current++;
      cursor.current = undefined;
      setRows([]);
      setBefore(undefined);
      setOlder("idle");
    }
    function watch(after: number) {
      if (!live) return;
      // Repair a missed last wake even if the channel stays quiet.
      const refresh = setInterval(() => {
        if (cursor.current !== undefined) {
          live.send({ type: "watch", community, channel, after: cursor.current });
        }
      }, safetyRefresh);
      const stop = live.watch(community, channel, after, (frame) => {
        if (!active || !("channel" in frame) || frame.channel !== channel || frame.community !== community)
          return;
        if (frame.type === "reset" || frame.type === "denied") {
          unwatch?.();
          clear();
          if (frame.type === "denied") setStatus("gone");
          else void poll();
        } else if (frame.type === "page") {
          if (frame.after !== cursor.current) {
            live.send({
              type: "watch",
              community,
              channel,
              after: cursor.current,
            });
            return;
          }
          setRows((current) => mergeMessages(current, frame.messages));
          cursor.current = frame.revision;
          setStatus("live");
          if (frame.more) live.send({ type: "next", channel, after: frame.revision });
        }
      });
      unwatch = () => {
        clearInterval(refresh);
        stop();
      };
    }
    async function poll() {
      try {
        const after = cursor.current;
        const page = await hubCommunity(hub, {
          kind: "messages",
          community,
          channel,
          after,
          signed,
        });
        if (!active) return;
        const initial = after === undefined;
        if (initial && page.more) setBefore(page.messages[0]?.sequence);
        cursor.current = page.revision;
        setRows((current) => mergeMessages(current, page.messages));
        setStatus("live");
        if (live) return watch(page.revision);
        timer = setTimeout(poll, initial || !page.messages.length ? 1000 : 2000);
      } catch (error) {
        if (!active) return;
        if ([403, 404].includes((error as { status: number }).status)) {
          clear();
          setStatus("gone");
          return;
        }
        setStatus("retrying");
        timer = setTimeout(poll, 3000);
      }
    }
    if (live && cursor.current !== undefined) watch(cursor.current);
    else void poll();
    return () => {
      active = false;
      clearTimeout(timer);
      unwatch?.();
    };
  }, [hub, person, community, channel, signed, live]);

  async function loadOlder() {
    if (!before || older === "loading") return;
    const request = generation.current;
    setOlder("loading");
    try {
      const page = await hubCommunity(hub, {
        kind: "messages",
        community,
        channel,
        before,
        signed,
      });
      if (request !== generation.current) return;
      setRows((current) => mergeMessages(current, page.messages));
      setBefore(page.more ? page.messages[0]?.sequence : undefined);
      setOlder("idle");
    } catch {
      if (request === generation.current) setOlder("error");
    }
  }
  // Keep removals for earlier pages until those pages are actually loaded.
  const messages = before ? rows.filter((row) => row.sequence >= before) : rows;
  return { messages, status, older, loadOlder, hasOlder: !!before };
}
