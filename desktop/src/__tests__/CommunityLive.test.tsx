import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useLiveRail } from "../hooks/useCommunityLive";
import { useCommunityFeed } from "../hooks/useCommunity";

const hub = "https://example.org";
const first = {
  id: "a",
  sequence: 1,
  revision: 1,
  text: "first",
  author: "me",
  createdAt: "",
};
const rail = Array.from({ length: 53 }, (_, i) => ({
  id: String(i),
  slug: String(i),
  name: String(i),
}));

afterEach(() => {
  cleanup();
  clearMocks();
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

function open() {
  vi.stubEnv("VITE_COMMUNITY_LIVE", "1");
  const client = new QueryClient();
  const sessions: { emit: (event: object) => void; end: () => void }[] = [];
  const commands: object[] = [];
  const polls: number[] = [];
  mockIPC((cmd, args) => {
    if (cmd === "community_live") {
      const { events } = args as {
        events: { onmessage: (event: object) => void };
      };
      return new Promise<void>((end) => sessions.push({ emit: (event) => events.onmessage(event), end }));
    }
    if (cmd === "community_live_send") {
      commands.push((args as { frame: object }).frame);
      return;
    }
    if (cmd !== "hub_community") throw Error(cmd);
    const { operation } = args as { operation: { after: number } };
    polls.push(operation.after);
    const page = operation.after
      ? { messages: [], revision: operation.after }
      : { messages: [first], revision: 1 };
    return { status: 200, body: JSON.stringify({ ...page, more: false }) };
  });
  const feed = renderHook(
    (person: string) => {
      useLiveRail(hub, person, true, rail);
      return useCommunityFeed(hub, "52", "channel", true, person);
    },
    {
      initialProps: "one",
      wrapper: ({ children }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
    },
  );
  return { client, feed, sessions, commands, polls };
}

it("prioritizes the open watch, applies replay and resumes HTTP from the last page on disconnect", async () => {
  const { feed, sessions, commands, polls, client } = open();
  await waitFor(() => expect(feed.result.current.messages).toEqual([first]));
  const ws = sessions[0];
  const target = { community: "52", channel: "channel" };
  await act(async () => ws.emit({ type: "ready", account: "one" }));
  expect(commands).toContainEqual({ type: "watch", ...target, after: 1 });
  expect(commands).toContainEqual({ type: "follow", community: "52" });
  const follows = new Set();
  for (const frame of commands as { type: string; community: string }[]) {
    if (frame.type === "follow") follows.add(frame.community);
    if (frame.type === "unfollow") follows.delete(frame.community);
    expect(follows.size).toBeLessThanOrEqual(49);
  }
  const removed = { ...first, revision: 2, text: null };
  await act(async () =>
    ws.emit({
      type: "page",
      ...target,
      after: 1,
      revision: 2,
      messages: [removed],
      more: true,
    }),
  );
  expect(feed.result.current.messages).toEqual([removed]);
  expect(commands).toContainEqual({
    type: "next",
    channel: "channel",
    after: 2,
  });
  const key = ["community-reads", hub, "one", "52"];
  client.setQueryData(key, {
    channels: [{ channelId: "channel", sequence: 3, latest: 4 }],
  });
  ws.emit({ type: "read", ...target, sequence: 2 });
  ws.emit({ type: "latest", ...target, latest: 1 });
  expect(client.getQueryData(key)).toEqual({
    channels: [{ channelId: "channel", sequence: 3, latest: 1 }],
  });
  await act(async () => ws.end());
  expect(polls).toEqual([undefined, 2]);
});

it("ignores a previous account's channel and clears history on denial", async () => {
  const { feed, sessions } = open();
  await waitFor(() => expect(feed.result.current.messages).toEqual([first]));
  await act(async () => sessions[0].emit({ type: "ready", account: "one" }));
  feed.rerender("two");
  await act(async () => sessions[1].emit({ type: "ready", account: "two" }));
  const denied = { type: "denied", community: "52", channel: "channel" };
  await act(async () => sessions[0].emit(denied));
  expect(feed.result.current.messages).toEqual([first]);
  await act(async () => sessions[1].emit(denied));
  expect(feed.result.current.status).toBe("gone");
  expect(feed.result.current.messages).toEqual([]);
});
