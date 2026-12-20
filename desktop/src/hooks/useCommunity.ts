import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { configuredHubUrl, hubCommunity } from "../lib/api";
import { mergeMessages, type CommunityMessage } from "../lib/communities";
import { usePekohubBundle } from "./useRuntimes";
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
  return useQuery({
    queryKey: ["joined-communities", hub, person],
    enabled: ready && !!person,
    queryFn: async () => (await hubCommunity(hub, { kind: "joined" })).communities,
    retry: false,
    refetchInterval: 60_000,
  });
}

// Mount once per Hub and channel. Only the open channel needs a live
// request. A late native response after navigation must not restart it.
export function useCommunityFeed(hub: string, community: string, channel: string, signed = false) {
  const [rows, setRows] = useState<CommunityMessage[]>([]);
  const [before, setBefore] = useState<number>();
  const [status, setStatus] = useState<"loading" | "live" | "retrying" | "gone">("loading");
  const [older, setOlder] = useState<"idle" | "loading" | "error">("idle");
  useEffect(() => {
    let active = true;
    let after: number | undefined;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const page = await hubCommunity(hub, { kind: "messages", community, channel, after, signed });
        if (!active) return;
        const initial = after === undefined;
        if (initial && page.more) setBefore(page.messages[0]?.sequence);
        after = page.revision;
        setRows((current) => mergeMessages(current, page.messages));
        setStatus("live");
        // Coalesce bursts within the Hub's request limit.
        timer = setTimeout(poll, initial || !page.messages.length ? 1000 : 2000);
      } catch (error) {
        if (!active) return;
        if ((error as { status?: number }).status === 404) {
          setStatus("gone");
          setRows([]);
          return;
        }
        setStatus("retrying");
        timer = setTimeout(poll, 3000);
      }
    }
    void poll();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [hub, community, channel]);

  async function loadOlder() {
    if (!before || older === "loading") return;
    setOlder("loading");
    try {
      const page = await hubCommunity(hub, { kind: "messages", community, channel, before, signed });
      setRows((current) => mergeMessages(current, page.messages));
      setBefore(page.more ? page.messages[0]?.sequence : undefined);
      setOlder("idle");
    } catch {
      setOlder("error");
    }
  }
  // Keep removals for earlier pages until those pages are actually loaded.
  const messages = before ? rows.filter((row) => row.sequence >= before) : rows;
  return { messages, status, older, loadOlder, hasOlder: !!before };
}
