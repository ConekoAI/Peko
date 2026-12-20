import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
} from "@tanstack/react-router";
import { useCommunityFeed, useJoinedCommunities } from "../hooks/useCommunity";
import { mergeMessages, type CommunityOperation } from "../lib/communities";
import Communities from "../pages/Communities";

const space = { id: "pilot", slug: "peko", name: "Peko Community" };
const general = { id: "one", slug: "general", name: "General", announcementOnly: false };
const news = { id: "two", slug: "news", name: "News", announcementOnly: true };
const message = {
  id: "first",
  sequence: 1,
  revision: 1,
  author: "rin",
  badges: ["Guide", "#Docs"],
  text: "Welcome",
  createdAt: "2026-12-19T00:00:00Z",
};
const answer = (data: unknown, status = 200) => ({ status, body: JSON.stringify(data) });

function open(signedIn: boolean, offline = false) {
  let joined = false;
  let enabled = offline;
  const hosting: unknown[] = [];
  const operations: CommunityOperation[] = [];
  mockIPC((cmd, args) => {
    if (cmd === "settings_list") return [];
    if (cmd === "credential_get_raw") return signedIn ? JSON.stringify({ access_token: "mock" }) : null;
    if (cmd === "hub_account") return { handle: "mira", id: "person" };
    if (cmd === "community_hosting") {
      const { change } = args as { change?: { enabled: boolean } };
      hosting.push(change);
      if (change) enabled = change.enabled;
      return {
        reachable: !offline,
        pekos: [{ peko_id: "ada-id", name: "Ada", enabled, invited: !offline }],
      };
    }
    if (cmd !== "hub_community") throw new Error(cmd);
    const { operation } = args as { operation: CommunityOperation };
    operations.push(operation);
    switch (operation.kind) {
      case "directory":
        return answer({ communities: [space] });
      case "joined":
        return answer({ communities: joined ? [space] : [] });
      case "detail":
        return answer({ ...space, channels: [general, news] });
      case "membership":
        return answer({ role: joined ? "member" : "visitor" });
      case "join":
      case "leave":
        joined = operation.kind === "join";
        return answer(null, 204);
      case "messages":
        return answer({
          more: false,
          revision: 1,
          messages: operation.after
            ? []
            : [{ ...message, text: operation.channel === news.id ? "Release" : message.text }],
        });
      case "post":
        return operations.filter((op) => op.kind === "post").length === 1
          ? answer({ error: "Lost response" }, 503)
          : answer({ duplicate: true });
      case "reads":
        return answer({ channels: [{ channelId: "one", latest: 1, sequence: 0 }] });
      case "markRead":
      case "report":
        return answer(null, 204);
    }
  });
  const root = createRootRoute();
  const route = createRoute({
    getParentRoute: () => root,
    path: "/c/{-$community}/{-$channel}",
    component: function Page() {
      const { community, channel } = route.useParams();
      const joined = useJoinedCommunities();
      return (
        <>
          <output>{joined.data?.length}</output>
          <Communities slug={community} selected={channel} />
        </>
      );
    },
  });
  const router = createRouter({
    routeTree: root.addChildren([route]),
    history: createMemoryHistory({ initialEntries: ["/c"] }),
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { operations, router, hosting };
}

afterEach(() => {
  cleanup();
  clearMocks();
  localStorage.clear();
  vi.useRealTimers();
});

describe("Hosted community channels", () => {
  it("lets signed-out visitors browse without making account requests", async () => {
    const { operations } = open(false);
    fireEvent.click(await screen.findByRole("link", { name: /Peko Community/ }));
    expect(await screen.findByText("Welcome")).toBeVisible();
    expect(screen.getByText("Guide")).toBeVisible();
    expect(screen.getByText("#Docs")).toBeVisible();
    expect(screen.getByTestId("sign-in-offer")).toBeVisible();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(operations.map((op) => op.kind)).toEqual(["directory", "detail", "messages"]);
  });

  it("requires an explicit decision per local peko and can stop it again", async () => {
    const { hosting } = open(true);
    fireEvent.click(await screen.findByRole("link", { name: /Peko Community/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Join" }));
    expect(hosting).toEqual([]);
    fireEvent.click(await screen.findByRole("button", { name: "Your pekos" }));
    const enable = await screen.findByRole("button", { name: "Enable Ada" });
    expect(hosting).toEqual([undefined]);
    expect(screen.getByText(/your model budget/)).toBeVisible();
    fireEvent.click(enable);
    fireEvent.click(await screen.findByRole("button", { name: "Stop Ada" }));
    expect(await screen.findByRole("button", { name: "Enable Ada" })).toBeVisible();
    expect(hosting.filter(Boolean)).toEqual([
      { pekoId: "ada-id", enabled: true },
      { pekoId: "ada-id", enabled: false },
    ]);
  });

  it("can revoke local permission while invitation checks are offline", async () => {
    const { hosting } = open(true, true);
    fireEvent.click(await screen.findByRole("link", { name: /Peko Community/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Your pekos" }));
    fireEvent.click(await screen.findByRole("button", { name: "Stop Ada" }));
    expect(await screen.findByRole("button", { name: "Enable Ada" })).toBeDisabled();
    expect(hosting.filter(Boolean)).toEqual([{ pekoId: "ada-id", enabled: false }]);
  });

  it("joins, retries safely, reports, remembers the last channel and leaves", async () => {
    const { operations, router } = open(true);
    fireEvent.click(await screen.findByRole("link", { name: /Peko Community/ }));
    // Only members report: a visitor reads without the button.
    expect(await screen.findByText("Welcome")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Report message" })).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Join" }));
    const input = await screen.findByRole("textbox", { name: "Write a public message" });
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("1"));
    await waitFor(() =>
      expect(operations).toContainEqual({
        kind: "markRead",
        community: "pilot",
        channel: "one",
        sequence: 1,
      }),
    );
    fireEvent.change(input, { target: { value: "Testing" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(await screen.findByText("Lost response")).toBeVisible();
    expect(input).toHaveValue("Testing");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(input).toHaveValue(""));
    const sent = operations.filter((op) => op.kind === "post");
    expect(sent[0]).toEqual({
      kind: "post",
      clientId: expect.any(String),
      text: "Testing",
      community: "pilot",
      channel: "one",
    });
    expect(sent[1]).toEqual(sent[0]);
    fireEvent.click(screen.getByRole("button", { name: "Report message" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Reason for reporting" }), {
      target: { value: "spam" },
    });
    fireEvent.click(screen.getByText("Send"));
    expect(await screen.findByText("Report sent")).toBeVisible();
    fireEvent.click(screen.getByRole("link", { name: "News" }));
    expect(await screen.findByText("Release")).toBeVisible();
    expect(screen.queryByText("Welcome")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    await act(async () => {
      await router.navigate({
        to: "/c/{-$community}/{-$channel}",
        params: { community: "peko", channel: undefined },
      });
    });
    expect(await screen.findByText("Release")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Leave community" }));
    expect(await screen.findByRole("button", { name: "Join" })).toBeVisible();
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("0"));
  });

  it("resumes from the last revision, preserves removals and stops polling after navigation", async () => {
    vi.useFakeTimers();
    const hidden = { ...message, text: null, revision: 2 };
    const after: number[] = [];
    mockIPC((_, args) => {
      after.push((args as { operation: { after: number } }).operation.after);
      if (after.length === 2) throw new Error("offline");
      const row = after.length === 1 ? message : hidden;
      return answer({ messages: [row], more: false, revision: row.revision });
    });
    const feed = renderHook(() => useCommunityFeed("https://example.org", "pilot", "one"));
    const tick = (ms: number) =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    await tick(1000);
    expect(feed.result.current.status).toBe("retrying");
    await tick(3000);
    expect(feed.result.current.messages).toEqual([hidden]);
    expect(mergeMessages(feed.result.current.messages, [message])).toEqual([hidden]);
    feed.unmount();
    await tick(10000);
    expect(after).toEqual([undefined, 1, 1]);
  });
});
