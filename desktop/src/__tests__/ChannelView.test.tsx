// src/__tests__/ChannelView.test.tsx
//
// PR-1 / feature/desktop-channels: read-only channel view. Validates:
//   • loading spinner while events are in-flight
//   • chronological event list (posted / created / member_joined / member_left)
//   • empty-state copy
//   • the stream invalidator subscription (PR-2 surface) is wired even
//     when the daemon-side `peko-stream` emit isn't present
//
// PR-3 adds the channel_members + principals mocks that the
// ChannelView now needs for the Invite / Leave action gating.
//
// The Tauri event API is stubbed so `useChannelStreamInvalidator` doesn't
// try to load the real `@tauri-apps/api/event` module under jsdom.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const channelEventsMock = vi.fn();
const channelEventsWatchMock = vi.fn();
const channelGetMock = vi.fn();
const channelMembersMock = vi.fn();
const channelLeaveMock = vi.fn();
const personGroupsMock = vi.fn();
const groupHistoryOlderMock = vi.fn();
const channelUndeliveredMock = vi.fn(async (_channel: string): Promise<string[]> => []);
const personDmsMock = vi.fn();
const messagesExportMock = vi.fn();

const markReadMock = vi.fn(async (_channel: string, _at: string) => true);
// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({
  PersonFaceButton: () => null,
  PersonFace: () => null,
  PersonProfileModal: () => null,
  accountOf: () => null,
  usePersonFace: () => null,
}));

// Who is answering (runtime ADR-140), as the engine would tell it.
const answeringState: { list: { channel: string; actor: string; phase: string; since: string }[] } = {
  list: [],
};
vi.mock("../hooks/useAnswering", () => {
  const word: Record<string, string> = { thinking: "Thinking", working: "Working", writing: "Writing" };
  const inChannel = (channel?: string | null) => answeringState.list.filter((a) => a.channel === channel);
  return {
    useAnswering: () => answeringState.list,
    useAnsweringIn: inChannel,
    useAnsweringLine: (channel?: string | null) => {
      const first = inChannel(channel)[0];
      return first ? word[first.phase] : null;
    },
  };
});

// Your peko's column has tests of its own (PekoPanel.test.tsx).
vi.mock("../components/chat/PekoPanel", () => ({
  default: () => <aside data-testid="peko-panel" />,
}));
// Scheduled messages have tests of their own (composerExtras.test.tsx).
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
vi.mock("../lib/api", () => ({
  markRead: (channel: string, at: string) => markReadMock(channel, at),
  channelEvents: (...args: unknown[]) => channelEventsMock(...args),
  // The view reads a page at a time. Tests that say only what the
  // conversation holds (an array) get it as one page that reaches its start.
  channelEventsPage: async (...args: unknown[]) => {
    const answer = await channelEventsMock(...args);
    return Array.isArray(answer)
      ? { events: answer, ids: answer.map((_, i) => String(i)), firstId: answer.length ? "0" : null, hasMore: false }
      : answer;
  },
  channelEventsWatch: (...args: unknown[]) => channelEventsWatchMock(...args),
  channelGet: (...args: unknown[]) => channelGetMock(...args),
  channelMembers: (...args: unknown[]) => channelMembersMock(...args),
  channelLeave: (...args: unknown[]) => channelLeaveMock(...args),
  personGroups: () => personGroupsMock(),
  personDms: () => personDmsMock(),
  channelUndelivered: (channel: string) => channelUndeliveredMock(channel),
  groupHistoryOlder: (...args: unknown[]) => groupHistoryOlderMock(...args),
  messagesExport: (name: string, content: unknown) => messagesExportMock(name, content),
}));
vi.mock("../hooks/useRemotePrincipals", () => ({ useRemotePrincipals: () => ({ data: [] }) }));

// Stub the Tauri event API so the stream invalidator's `listen()` doesn't
// error under jsdom. The hook treats a thrown listen() as "no live path",
// falling back to refetchInterval polling (which we won't exercise here).
const listenMock = vi.fn().mockRejectedValue(new Error("no tauri in test"));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useParams: () => ({
    channelId: "chan_alpha",
  }),
  useSearch: () => ({
    runtimeId: "local",
    sender: "alice",
  }),
  useNavigate: () => navigateMock,
}));

const usePrincipalsMock = vi.fn();
const youState: { name: string; handle: string | null } = { name: "maya", handle: null };
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => youState,
  usePrincipals: (...args: unknown[]) => usePrincipalsMock(...args),
}));

import ChannelView from "../pages/ChannelView";

function renderView() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ChannelView />
    </QueryClientProvider>,
  );
}

const sampleEvents = [
  {
    kind: "created" as const,
    name: "alpha",
    creator: "alice",
    at: "2026-08-06T12:00:00Z",
  },
  {
    kind: "member_joined" as const,
    member: "bob",
    at: "2026-08-06T12:01:00Z",
  },
  {
    kind: "posted" as const,
    author: "alice",
    text: "first message",
    at: "2026-08-06T12:02:00Z",
  },
  {
    kind: "member_left" as const,
    member: "bob",
    at: "2026-08-06T12:05:00Z",
  },
];

describe("ChannelView", () => {
  beforeEach(() => {
    channelEventsMock.mockReset();
    channelEventsWatchMock.mockReset();
    channelEventsWatchMock.mockResolvedValue(undefined);
    channelGetMock.mockReset();
    channelMembersMock.mockReset();
    channelLeaveMock.mockReset();
    listenMock.mockClear();
    navigateMock.mockReset();
    personGroupsMock.mockReset().mockResolvedValue([]);
    personDmsMock.mockReset().mockResolvedValue([]);
    groupHistoryOlderMock.mockReset();
    messagesExportMock.mockReset();
    youState.handle = null;
    usePrincipalsMock.mockReset();
    usePrincipalsMock.mockReturnValue({
      data: [{ name: "alice" }, { name: "bob" }],
    });
    channelGetMock.mockResolvedValue({
      channelId: "chan_alpha",
      runtimeId: "local",
      name: "alpha",
      creator: "alice",
      createdAt: "2026-08-06T12:00:00Z",
      memberCount: 2,
    });
    channelMembersMock.mockResolvedValue({
      channelId: "chan_alpha",
      runtimeId: "local",
      // Rosters name actors by id, as the engine sends them.
      members: ["principal:prin_alice", "user:local"],
    });
  });

  it("renders the loading spinner while events are in-flight", () => {
    channelEventsMock.mockReturnValue(new Promise(() => {}));
    renderView();
    expect(screen.getByTestId("history-loading")).toBeInTheDocument();
  });

  it("tells the engine what is on screen has been read, and not while in the background", async () => {
    const { resetUnread, setReadState, useGroupUnread } = await import("../lib/unread");
    const { renderHook } = await import("@testing-library/react");
    resetUnread();
    markReadMock.mockClear();
    setReadState([{ channel: "chan_alpha", kind: "group", unread: 3, marked: true }], []);
    const dot = renderHook(() => useGroupUnread());
    expect(dot.result.current.chan_alpha).toBe(3);

    const focus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    await waitFor(() => expect(screen.getAllByTestId("channel-event-row")).toHaveLength(4));
    expect(markReadMock).not.toHaveBeenCalled();

    // You come back to the window: read up to the newest event shown.
    focus.mockReturnValue(true);
    fireEvent(window, new Event("focus"));
    await waitFor(() =>
      expect(markReadMock).toHaveBeenCalledWith("chan_alpha", "2026-08-06T12:05:00Z"),
    );
    await waitFor(() => expect(dot.result.current.chan_alpha).toBeUndefined());
    focus.mockRestore();
    resetUnread();
  });

  it("renders the chronological event list with each kind as a row", async () => {
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    await waitFor(() => {
      expect(screen.getAllByTestId("channel-event-row")).toHaveLength(4);
    });
    // The "posted" event body surfaces in plain text.
    expect(screen.getByText("first message")).toBeInTheDocument();
  });

  it("shows the empty-state copy when the event log is empty", async () => {
    channelEventsMock.mockResolvedValue([]);
    renderView();
    await waitFor(() => {
      expect(screen.getByText(/No events yet/)).toBeInTheDocument();
    });
  });

  // P1.10 polish: empty events state surfaces the channel name as
  // a "be the first to post" hint + a guest-viewer hint when the
  // local user isn't a member.
  it("empty events state surfaces the channel name + a 'be the first to post' hint", async () => {
    channelGetMock.mockResolvedValue({
      channelId: "chan_alpha",
      name: "design",
      creator: "prin_alice",
      createdAt: "2026-08-05T12:00:00Z",
      memberCount: 1,
      runtimeId: "local",
    });
    channelEventsMock.mockResolvedValue([]);
    renderView();
    await waitFor(() => {
      expect(screen.getByTestId("channel-events-empty")).toBeInTheDocument();
    });
    const empty = screen.getByTestId("channel-events-empty");
    expect(empty).toHaveTextContent(/Be the first to post in/);
    expect(empty).toHaveTextContent(/design/);
  });

  it("wires the peko-stream invalidator even when the Tauri event API is absent", async () => {
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    // The listen() rejection is swallowed; the hook falls back to polling.
    // We just verify the hook attempted to subscribe at all.
    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledWith(
        "peko-stream",
        expect.any(Function),
      );
    });
  });

  it("keeps Invite and Leave out of the header: a member finds them in the group's settings", async () => {
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    fireEvent.click(await screen.findByTestId("channel-header-identity"));
    expect(screen.queryByTestId("channel-invite-button")).toBeNull();
    fireEvent.click(await screen.findByTestId("open-group-settings"));
    fireEvent.click(screen.getByTestId("settings-tab-sharing"));
    expect(screen.getByTestId("channel-invite-button")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("settings-tab-danger"));
    expect(screen.getByTestId("channel-leave-button")).toBeInTheDocument();
  });

  it("stands a group's members beside its conversation, hidden and shown from the header", async () => {
    localStorage.clear();
    channelMembersMock.mockResolvedValue({
      channelId: "chan_alpha",
      runtimeId: "local",
      members: ["principal:prin_alice"],
    });
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    const toggle = await screen.findByTestId("channel-toggle-members");
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    expect(toggle).toHaveAttribute("title", "Hide member list");
    expect(screen.getByTestId("channel-members")).toBeInTheDocument();
    fireEvent.click(toggle);
    expect(screen.queryByTestId("channel-members")).toBeNull();
    expect(toggle).toHaveAttribute("title", "Show member list");
    // It stays as you left it.
    expect(localStorage.getItem("peko.memberList")).toBe("closed");
    fireEvent.click(toggle);
    expect(screen.getByTestId("channel-members")).toBeInTheDocument();
    localStorage.clear();
  });

  it("shows one column on the right at a time: the members, or your peko", async () => {
    localStorage.clear();
    const { resetPekoChoices } = await import("../lib/pekoBeside");
    resetPekoChoices();
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    const members = await screen.findByTestId("channel-toggle-members");
    const peko = await screen.findByTestId("peko-panel-toggle");
    expect(await screen.findByTestId("channel-members")).toBeInTheDocument();
    expect(screen.queryByTestId("peko-panel")).toBeNull();

    // Your peko takes the members' place.
    fireEvent.click(peko);
    expect(screen.getByTestId("peko-panel")).toBeInTheDocument();
    expect(screen.queryByTestId("channel-members")).toBeNull();
    expect(members).toHaveAttribute("aria-pressed", "false");
    expect(peko).toHaveAttribute("aria-pressed", "true");

    // And the members take it back.
    fireEvent.click(members);
    expect(screen.getByTestId("channel-members")).toBeInTheDocument();
    expect(screen.queryByTestId("peko-panel")).toBeNull();
    expect(peko).toHaveAttribute("aria-pressed", "false");
    localStorage.clear();
    resetPekoChoices();
  });

  it("hides Invite + Leave when the local user is not a member", async () => {
    channelMembersMock.mockResolvedValue({
      channelId: "chan_alpha",
      runtimeId: "local",
      members: ["principal:prin_alice"],
    });
    channelEventsMock.mockResolvedValue(sampleEvents);
    renderView();
    await waitFor(() => {
      expect(screen.getByTestId("channel-toggle-members")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("channel-invite-button")).toBeNull();
    expect(screen.queryByTestId("channel-leave-button")).toBeNull();
  });

  it("renders an error banner with a Retry button when channelEvents IPC fails", async () => {
    channelEventsMock.mockRejectedValue(
      new Error("IPC: channel_events connection refused"),
    );
    renderView();
    // Audit fix (P1.4): pre-fix the page silently showed the
    // empty-state when the fetch rejected. With the error UI the
    // user sees what failed and can retry.
    await waitFor(() => {
      expect(screen.getByTestId("channel-events-error")).toBeInTheDocument();
    });
    expect(screen.getByTestId("channel-events-retry")).toBeInTheDocument();
    expect(screen.getByText(/Couldn't load this group's messages/)).toBeInTheDocument();
    expect(
      screen.getByText(/channel_events connection refused/),
    ).toBeInTheDocument();
    // The retry button re-fires the IPC.
    channelEventsMock.mockResolvedValue(sampleEvents);
    fireEvent.click(screen.getByTestId("channel-events-retry"));
    await waitFor(() => {
      expect(screen.getAllByTestId("channel-event-row")).toHaveLength(4);
    });
  });

  it("renders a membership-gate notice (not the generic error) when the runtime forbids the read", async () => {
    channelEventsMock.mockRejectedValue("[forbidden] not a member of chan_alpha");
    renderView();
    await waitFor(() => {
      expect(screen.getByTestId("channel-events-forbidden")).toBeInTheDocument();
    });
    expect(
      screen.getByText(/You aren't in this group/i),
    ).toBeInTheDocument();
    // The generic error + retry affordance must NOT render for a
    // membership refusal — retrying won't mint membership.
    expect(screen.queryByTestId("channel-events-error")).toBeNull();
  });

  // Runtime ADR-092 D3: a group joined from another computer reads earlier
  // messages from its home; a local group has nothing more to load.
  it("loads earlier messages of a group joined from another computer", async () => {
    personGroupsMock.mockResolvedValue([{ channelId: "chan_alpha", name: "alpha", home: "did:key:zH" }]);
    channelEventsMock.mockResolvedValue([
      { kind: "posted", author: "alice", text: "latest", at: "2026-08-06T12:10:00Z", msg_id: "m9" },
    ]);
    groupHistoryOlderMock.mockResolvedValue({
      events: [{ kind: "posted", author: "bob", text: "from before", at: "2026-08-06T12:00:00Z", msg_id: "m1" }],
      hasMore: false,
    });
    renderView();
    fireEvent.click(await screen.findByRole("button", { name: "Load earlier messages" }));
    expect(await screen.findByText("from before")).toBeInTheDocument();
    expect(groupHistoryOlderMock).toHaveBeenCalledWith("chan_alpha", "m9");
    const rows = screen.getAllByTestId("channel-event-row").map((r) => r.textContent ?? "");
    expect(rows.findIndex((t) => t.includes("from before"))).toBeLessThan(
      rows.findIndex((t) => t.includes("latest")),
    );
    expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull();
  });

  // Runtime ADR-095 D6: a DM with another person. It is named for them,
  // has no Invite / Leave, and says so while they haven't accepted.
  it("shows a DM with a person by their name, waiting until they accept", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: "bob", waiting: true },
    ]);
    channelEventsMock.mockResolvedValue([
      { kind: "posted", author: "user:local", text: "hi bob", at: "2026-11-04T10:00:00Z", msg_id: "m1" },
    ]);
    renderView();
    expect(await screen.findByTestId("person-dm-waiting")).toHaveTextContent(
      /Waiting for bob to accept/,
    );
    expect(await screen.findByRole("heading", { name: "bob" })).toBeInTheDocument();
    expect(screen.queryByTestId("channel-invite-button")).toBeNull();
    expect(screen.queryByTestId("channel-leave-button")).toBeNull();
    expect(screen.queryByTestId("channel-composer-no-sender")).toBeNull();
    // Named for the person, not by their account ID; no "Group … created".
    expect(screen.getByPlaceholderText("Message bob")).toBeInTheDocument();
  });

  it("names the other person on their posts in a DM with a person", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
    ]);
    channelEventsMock.mockResolvedValue([
      { kind: "created", name: "dm-Bob", creator: "user:local", at: "2026-11-04T09:59:00Z" },
      { kind: "posted", author: "user:hub:bob-id", text: "hey", at: "2026-11-04T10:00:00Z", msg_id: "m2" },
    ]);
    renderView();
    expect(await screen.findByText("hey")).toBeInTheDocument();
    const rows = screen.getAllByTestId("channel-event-row").map((r) => r.textContent ?? "");
    // It begins with its first message, as a chat with a peko does.
    expect(rows).toHaveLength(1);
    expect(screen.queryByText(/Conversation with/)).toBeNull();
    expect(screen.queryByText(/^Created by/)).toBeNull();
    expect(rows[0]).toContain("Bob");
    expect(rows[0]).not.toContain("bob-id");
    // The header is theirs: no group badge, no member list.
    expect(screen.getByTestId("person-chat-header")).toHaveTextContent("Bob");
    expect(screen.queryByTestId("channel-toggle-members")).toBeNull();
  });

  it("marks what you wrote that hasn't reached the person yet", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
    ]);
    channelEventsMock.mockResolvedValue([
      { kind: "posted", author: "user:local", text: "arrived", at: "2026-11-04T10:00:00Z", msg_id: "m1" },
      { kind: "posted", author: "user:local", text: "still here", at: "2026-11-04T10:01:00Z", msg_id: "m2" },
    ]);
    channelUndeliveredMock.mockResolvedValue(["m2"]);
    renderView();
    const waiting = await screen.findAllByTestId("message-waiting");
    expect(waiting).toHaveLength(1);
    expect(waiting[0]).toHaveTextContent("Waiting for Bob to come online");
    expect(channelUndeliveredMock).toHaveBeenCalledWith("chan_alpha");
  });

  it("drops the waiting note once the person accepted", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: null, waiting: false },
    ]);
    // Only its birth, no message yet: empty, as a new chat with a peko is.
    channelEventsMock.mockResolvedValue([
      { kind: "created", name: "dm", creator: "user:local", at: "2026-11-04T09:59:00Z" },
    ]);
    renderView();
    expect(await screen.findByText("Send a message to begin...")).toBeInTheDocument();
    expect(screen.queryByTestId("person-dm-waiting")).toBeNull();
  });

  it("offers nothing earlier in a group hosted here", async () => {
    channelEventsMock.mockResolvedValue([
      { kind: "posted", author: "alice", text: "latest", at: "2026-08-06T12:10:00Z", msg_id: "m9" },
    ]);
    renderView();
    expect(await screen.findByText("latest")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull();
  });

  // A chat with a person and a group page back as a chat with a peko does:
  // the newest page first, earlier ones on request, until the start.
  describe("earlier messages", () => {
    const post = (n: number, extra: Record<string, unknown> = {}) => ({
      kind: "posted" as const,
      author: n % 2 ? "user:hub:bob-id" : "user:local",
      text: `message ${n}`,
      at: `2026-11-04T10:${String(n).padStart(2, "0")}:00Z`,
      msg_id: `m${n}`,
      ...extra,
    });
    /** A conversation of `all`, served a page of `size` at a time. */
    function serve(all: Record<string, unknown>[], size: number) {
      channelEventsMock.mockImplementation(async (_channel: string, _tail: number, before?: string | null) => {
        const end = before == null ? all.length : Number(before);
        const start = Math.max(0, end - size);
        return {
          events: all.slice(start, end),
          ids: all.slice(start, end).map((_, i) => String(start + i)),
          firstId: end > start ? String(start) : null,
          hasMore: start > 0,
        };
      });
    }
    const rowTexts = () => screen.getAllByTestId("channel-event-row").map((r) => r.textContent ?? "");
    const loadEarlier = () => screen.findByRole("button", { name: "Load earlier messages" });

    it("pages a chat with a person back to its start, then offers no more", async () => {
      personDmsMock.mockResolvedValue([
        { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
      ]);
      serve([1, 2, 3, 4, 5, 6].map((n) => post(n)), 2);
      renderView();
      expect(await screen.findByText("message 6")).toBeInTheDocument();
      expect(screen.queryByText("message 4")).toBeNull();
      expect(channelEventsMock).toHaveBeenLastCalledWith("chan_alpha", 100);

      fireEvent.click(await loadEarlier());
      expect(await screen.findByText("message 4")).toBeInTheDocument();
      expect(channelEventsMock).toHaveBeenLastCalledWith("chan_alpha", 100, "4");

      fireEvent.click(await loadEarlier());
      expect(await screen.findByText("message 1")).toBeInTheDocument();
      expect(channelEventsMock).toHaveBeenLastCalledWith("chan_alpha", 100, "2");
      // In order, each once, and the start is the end of it.
      expect(rowTexts().map((t) => t.match(/message \d/)?.[0])).toEqual(
        [1, 2, 3, 4, 5, 6].map((n) => `message ${n}`),
      );
      await waitFor(() =>
        expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull(),
      );
    });

    it("pages a group the same way", async () => {
      serve(
        [
          { kind: "created", name: "alpha", creator: "alice", at: "2026-11-04T09:00:00Z" },
          ...[1, 2, 3, 4].map((n) => post(n)),
        ],
        2,
      );
      renderView();
      expect(await screen.findByText("message 4")).toBeInTheDocument();
      expect(screen.queryByText("message 2")).toBeNull();
      fireEvent.click(await loadEarlier());
      expect(await screen.findByText("message 1")).toBeInTheDocument();
      fireEvent.click(await loadEarlier());
      await waitFor(() =>
        expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull(),
      );
      expect(rowTexts().filter((t) => /message \d/.test(t))).toHaveLength(4);
    });

    it("keeps the message you were reading in place when earlier ones arrive", async () => {
      serve([1, 2, 3, 4].map((n) => post(n)), 2);
      renderView();
      await screen.findByText("message 4");
      const scroller = screen.getByTestId("channel-events");
      // Each row 100 tall: scrolled to the top, the earlier page adds 200 above.
      Object.defineProperty(scroller, "scrollHeight", {
        configurable: true,
        get: () => 100 * screen.queryAllByTestId("channel-event-row").length,
      });
      scroller.scrollTop = 0;
      fireEvent.click(await loadEarlier());
      await screen.findByText("message 1");
      expect(scroller.scrollTop).toBe(200);
    });

    it("stitches reactions, replies and cards across pages", async () => {
      serve(
        [
          post(1),
          post(2),
          // On the newest page, about messages on the page before it.
          post(3, { text: "", react: { to: "m1", emoji: "👍" }, parent: "m1" }),
          post(4, { text: "answering the first", reply_to: "m1", parent: "m1" }),
        ],
        2,
      );
      renderView();
      expect(await screen.findByText("answering the first")).toBeInTheDocument();
      // A reaction is never a row of its own.
      expect(rowTexts()).toHaveLength(1);
      fireEvent.click(await loadEarlier());
      expect(await screen.findByText("message 2")).toBeInTheDocument();
      const rows = screen.getAllByTestId("channel-event-row");
      expect(rows).toHaveLength(3);
      // The reaction sits on its message, now that the message is loaded,
      // and the reply quotes it.
      expect(rows[0]).toHaveTextContent("message 1");
      expect(rows[0]).toHaveTextContent("👍");
      expect(rows[2]).toHaveTextContent("message 1");
    });

    it("keeps earlier pages when the newest one is read again", async () => {
      const all = [1, 2, 3, 4].map((n) => post(n));
      serve(all, 2);
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      render(
        <QueryClientProvider client={qc}>
          <ChannelView />
        </QueryClientProvider>,
      );
      await screen.findByText("message 4");
      fireEvent.click(await loadEarlier());
      await screen.findByText("message 1");
      // A new post arrives; the newest page moves on by one.
      all.push(post(5));
      await qc.invalidateQueries({ queryKey: ["channel-events", "local", "chan_alpha"] });
      expect(await screen.findByText("message 5")).toBeInTheDocument();
      expect(rowTexts().map((t) => t.match(/message \d/)?.[0])).toEqual(
        [1, 2, 3, 4, 5].map((n) => `message ${n}`),
      );
    });

    it("says why an earlier page could not be read, and lets you try again", async () => {
      serve([1, 2, 3, 4].map((n) => post(n)), 2);
      renderView();
      await screen.findByText("message 4");
      channelEventsMock.mockRejectedValueOnce(new Error("the computer is busy"));
      fireEvent.click(await loadEarlier());
      expect(await screen.findByRole("alert")).toHaveTextContent("the computer is busy");
      fireEvent.click(await loadEarlier());
      expect(await screen.findByText("message 1")).toBeInTheDocument();
    });
  });

  // Issue #817: posts are picked, exported and forwarded as in a peko's chat.
  describe("picking posts to export or forward", () => {
    const posts = [
      { kind: "posted", author: "user:local", text: "the question", at: "2026-12-01T09:00:01Z", msg_id: "m1" },
      { kind: "posted", author: "alice", text: "in between", at: "2026-12-01T09:00:02Z", msg_id: "m2" },
      {
        kind: "posted",
        author: "alice",
        text: "",
        at: "2026-12-01T09:00:03Z",
        msg_id: "m3",
        attachments: [
          { name: "report.pdf", path: "C:\\peko\\files\\ab\\report.pdf", mime: "application/pdf", size: 4 },
        ],
      },
    ];
    const row = (msgId: string) => document.querySelector(`[data-msg-id="${msgId}"]`) as HTMLElement;
    const checkbox = (msgId: string) => within(row(msgId)).getByRole("checkbox") as HTMLInputElement;

    it("picks posts in place of the composer and exports them with sender, handle, time and files", async () => {
      youState.handle = "maya";
      channelEventsMock.mockResolvedValue(posts);
      messagesExportMock.mockResolvedValue("C:\\Users\\maya\\Downloads\\alpha.zip");
      renderView();
      await screen.findByText("the question");
      expect(await screen.findByTestId("channel-composer-input")).toBeInTheDocument();

      // Bottom-up, and not the one between them.
      fireEvent.click(within(row("m3")).getByRole("button", { name: "Select" }));
      expect(screen.queryByTestId("channel-composer-input")).toBeNull();
      expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 1");
      fireEvent.click(checkbox("m1"));
      expect(checkbox("m2").checked).toBe(false);
      fireEvent.click(screen.getByTestId("selection-export"));

      await waitFor(() => expect(messagesExportMock).toHaveBeenCalledTimes(1));
      const [name, content] = messagesExportMock.mock.calls[0] as [
        string,
        { transcript: string; data: string; files: { name: string; path: string }[] },
      ];
      expect(name).toMatch(/^alpha-\d{4}-\d{2}-\d{2}\.zip$/);
      const data = JSON.parse(content.data);
      expect(data.messages.map((m: { id: string }) => m.id)).toEqual(["m1", "m3"]);
      expect(data.messages[0]).toMatchObject({
        sender: "user:local",
        name: "maya",
        handle: "maya",
        timestamp: "2026-12-01T09:00:01Z",
        text: "the question",
      });
      // A peko of yours goes by your handle and its name; its post is files alone.
      expect(data.messages[1]).toMatchObject({ sender: "alice", name: "alice", handle: "maya/alice", text: "" });
      expect(content.files).toEqual([{ name: "report.pdf", path: "C:\\peko\\files\\ab\\report.pdf" }]);
      expect(content.transcript).toContain("# Messages from the group alpha");
      expect(content.transcript).not.toContain("in between");

      // Saved: it says where, and the composer is back.
      expect(await screen.findByTestId("export-note")).toHaveTextContent("alpha.zip");
      expect(screen.queryByTestId("selection-bar")).toBeNull();
      expect(screen.getByTestId("channel-composer-input")).toBeInTheDocument();
    });

    it("reviews the picked posts before forwarding, and offers other chats but not this group", async () => {
      channelEventsMock.mockResolvedValue(posts);
      renderView();
      await screen.findByText("the question");
      fireEvent.click(within(row("m1")).getByRole("button", { name: "Select" }));
      fireEvent.click(checkbox("m3"));
      fireEvent.click(screen.getByTestId("selection-forward"));

      const review = within(screen.getByTestId("forward-review"));
      expect(review.getAllByRole("listitem")).toHaveLength(2);
      expect(review.getByText("the question")).toBeInTheDocument();
      expect(review.getByText("report.pdf")).toBeInTheDocument();
      // Your pekos' chats; nothing goes until one is chosen and confirmed.
      expect(screen.getByRole("checkbox", { name: "alice" })).toBeInTheDocument();
      expect(screen.getByTestId("forward-confirm")).toBeDisabled();
      fireEvent.click(screen.getByRole("checkbox", { name: "bob" }));
      fireEvent.click(screen.getByTestId("forward-confirm"));
      await waitFor(() =>
        expect(navigateMock).toHaveBeenCalledWith({
          to: "/chat/$pekoName",
          params: { pekoName: "bob" },
          search: { runtimeId: "local" },
        }),
      );
      const { takeForward } = await import("../lib/pickedMessages");
      const parts = takeForward("bob", "local")!;
      expect(parts[0].text).toContain("Forwarded from the group alpha");
      expect(parts[0].attachments).toEqual(["C:\\peko\\files\\ab\\report.pdf"]);
      await waitFor(() => expect(screen.queryByTestId("selection-bar")).toBeNull());
    });

    it("leaves picking on Escape", async () => {
      channelEventsMock.mockResolvedValue(posts);
      renderView();
      await screen.findByText("the question");
      fireEvent.click(within(row("m1")).getByRole("button", { name: "Select" }));
      expect(screen.getByTestId("selection-bar")).toBeInTheDocument();
      fireEvent.keyDown(window, { key: "Escape" });
      expect(screen.queryByTestId("selection-bar")).toBeNull();
    });
  });
});
