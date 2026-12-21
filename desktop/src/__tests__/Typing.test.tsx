import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import { nextTypingSeq, TYPING_REFRESH_MS, TypingSender, typingLine } from "../lib/typing";
import { useCommunityLive, useCommunityTyping, useLiveRail } from "../hooks/useCommunityLive";
import { useCommunityFeed } from "../hooks/useCommunity";

afterEach(() => {
  cleanup();
  clearMocks();
  vi.unstubAllEnvs();
});

describe("the typing line (runtime ADR-161 D2)", () => {
  it("names up to three, then the first two and how many others", () => {
    expect(typingLine([])).toBeNull();
    expect(typingLine(["ada"])).toBe("ada is typing…");
    expect(typingLine(["ada", "maya"])).toBe("ada and maya are typing…");
    expect(typingLine(["ada", "maya", "otto"])).toBe("ada, maya and otto are typing…");
    expect(typingLine(["ada", "maya", "otto", "kit"])).toBe("ada, maya and 2 others are typing…");
    // PekoHub sends two names and a count for a busy channel.
    expect(typingLine(["ada", "maya"], 5)).toBe("ada, maya and 5 others are typing…");
  });
});

describe("when a window says you are typing (runtime ADR-161 D3)", () => {
  it("starts on the first edit, refreshes every five seconds, stops once", () => {
    let now = 1000;
    const said: boolean[] = [];
    const sender = new TypingSender((typing) => said.push(typing), () => now);
    sender.edit("   ");
    expect(said).toEqual([]);
    sender.edit("h");
    sender.edit("he");
    expect(said).toEqual([true]);
    now += TYPING_REFRESH_MS - 1;
    sender.edit("hel");
    expect(said).toEqual([true]);
    now += 1;
    sender.edit("hell");
    expect(said).toEqual([true, true]);
    sender.edit("");
    sender.stop();
    expect(said).toEqual([true, true, false]);
  });

  it("orders a window's words, across a restart too", () => {
    const first = nextTypingSeq();
    expect(nextTypingSeq()).toBeGreaterThan(first);
    expect(first).toBeGreaterThanOrEqual(Date.now() - 1000);
  });
});

describe("typing in a community (runtime ADR-161 D5)", () => {
  const hub = "https://example.org";

  function open(settings: { account: string | null; enabled: boolean }) {
    vi.stubEnv("VITE_COMMUNITY_LIVE", "1");
    const client = new QueryClient();
    const sessions: { emit: (event: object) => void }[] = [];
    const commands: Record<string, unknown>[] = [];
    mockIPC((cmd, args) => {
      if (cmd === "community_live") {
        const { events } = args as { events: { onmessage: (event: object) => void } };
        return new Promise<void>(() => sessions.push({ emit: (event) => events.onmessage(event) }));
      }
      if (cmd === "community_live_send") {
        commands.push((args as { frame: Record<string, unknown> }).frame);
        return;
      }
      if (cmd === "typing_settings") return settings;
      if (cmd !== "hub_community") throw Error(cmd);
      return { status: 200, body: JSON.stringify({ messages: [], revision: 1, more: false }) };
    });
    const view = renderHook(
      () => {
        useLiveRail(hub, "one", true, []);
        const feed = useCommunityFeed(hub, "52", "general", true, "one");
        return {
          feed,
          live: useCommunityLive(hub, "one"),
          typing: useCommunityTyping(hub, "one", "52", "general"),
        };
      },
      { wrapper: ({ children }) => <QueryClientProvider client={client}>{children}</QueryClientProvider> },
    );
    return { client, view, sessions, commands };
  }

  it("asks for typing only from a PekoHub that sends it, and shows only this watch's", async () => {
    const { view, sessions, commands, client } = open({ account: "user:hub:one", enabled: true });
    await waitFor(() => expect(view.result.current.feed.status).toBe("live"));
    await act(async () => sessions[0].emit({ type: "ready", account: "one", typing: true }));
    const watch = await waitFor(() => {
      const found = commands.find((c) => c.type === "watch" && c.typing === true);
      expect(found).toBeTruthy();
      return found as { watchId: string };
    });
    const refresh = vi.spyOn(client, "invalidateQueries");
    const who = [{ kind: "person", id: "u2", handle: "maya", name: "Maya", since: "2026-12-20T10:00:00Z" }];
    await act(async () =>
      sessions[0].emit({ type: "typing", community: "52", channel: "general", watchId: "old", who, more: 0 }),
    );
    expect(view.result.current.typing).toBeNull();
    await act(async () =>
      sessions[0].emit({
        type: "typing",
        community: "52",
        channel: "general",
        watchId: watch.watchId,
        who,
        more: 0,
      }),
    );
    expect(view.result.current.typing?.who.map((w) => w.handle)).toEqual(["maya"]);
    // Typing is not a reason to read anything again.
    expect(refresh).not.toHaveBeenCalled();
    // Your own typing goes on this watch once the engine says to show it.
    await waitFor(() => {
      view.result.current.live?.sendTyping(true);
      expect(commands).toContainEqual({ type: "typing", community: "52", channel: "general" });
    });
    view.result.current.live?.sendTyping(false);
    await waitFor(() =>
      expect(commands).toContainEqual({ type: "typing_stop", community: "52", channel: "general" }),
    );
  });

  it("asks an older PekoHub for no typing and sends it none", async () => {
    const { view, sessions, commands } = open({ account: "user:hub:one", enabled: true });
    await waitFor(() => expect(view.result.current.feed.status).toBe("live"));
    await act(async () => sessions[0].emit({ type: "ready", account: "one" }));
    await waitFor(() => expect(commands.some((c) => c.type === "watch")).toBe(true));
    view.result.current.live?.sendTyping(true);
    view.result.current.live?.sendTyping(false);
    await new Promise((r) => setTimeout(r, 20));
    expect(commands.some((c) => "typing" in c || c.type === "typing" || c.type === "typing_stop")).toBe(false);
  });

  it("says no start while you chose not to show typing, but still says a stop", async () => {
    const { view, sessions, commands } = open({ account: "user:hub:one", enabled: false });
    await waitFor(() => expect(view.result.current.feed.status).toBe("live"));
    await act(async () => sessions[0].emit({ type: "ready", account: "one", typing: true }));
    await waitFor(() => expect(commands.some((c) => c.type === "watch" && c.typing === true)).toBe(true));
    await new Promise((r) => setTimeout(r, 20));
    view.result.current.live?.sendTyping(true);
    view.result.current.live?.sendTyping(false);
    await waitFor(() =>
      expect(commands).toContainEqual({ type: "typing_stop", community: "52", channel: "general" }),
    );
    expect(commands.some((c) => c.type === "typing")).toBe(false);
  });
});
