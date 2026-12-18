// Your peko beside a chat (runtime ADR-155 §2b): its face among the
// header's tools opens your own conversation with it in a column, the
// same conversation as its chat, with what is about another chat made
// quieter. What you write there carries which chat you have open, and
// which message when you asked about one. One switch has it read the
// chat's new messages.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import type { SitIn } from "../lib/api";

const channelEventsMock = vi.fn();
const channelMembersMock = vi.fn();
const personDmsMock = vi.fn();
const channelSitInMock = vi.fn<(channel: string) => Promise<SitIn>>();
const channelSitInSetMock = vi.fn<(channel: string, change: unknown) => Promise<SitIn>>();
const principalSendStreamMock = vi.fn();
const fetchOlderMock = vi.fn();
const logRefetch = vi.fn();

// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({
  PersonFaceButton: () => null,
  PersonFace: () => null,
  PersonProfileModal: () => null,
  accountOf: () => null,
  usePersonFace: () => null,
}));
const answeringState: { line: string | null } = { line: null };
vi.mock("../hooks/useAnswering", () => ({
  useAnswering: () => [],
  useAnsweringIn: () => [],
  useAnsweringLine: () => answeringState.line,
}));
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
vi.mock("../lib/api", () => ({
  markRead: async () => true,
  channelEvents: (...args: unknown[]) => channelEventsMock(...args),
  channelEventsPage: async (...args: unknown[]) => {
    const answer = await channelEventsMock(...args);
    return { events: answer, ids: answer.map((_: unknown, i: number) => String(i)), firstId: "0", hasMore: false };
  },
  channelEventsWatch: async () => undefined,
  channelGet: async () => ({
    channelId: "chan_alpha",
    runtimeId: "local",
    name: "dm",
    creator: "user:local",
    createdAt: "2026-12-16T09:00:00Z",
    memberCount: 2,
  }),
  // The one group this computer can name.
  channelInfo: async (id: string) => {
    if (id !== "chan_launch") throw new Error("not a group");
    return { channelId: id, kind: "group", name: "launch-plan", members: [], pekos: [], people: [] };
  },
  channelMembers: (...args: unknown[]) => channelMembersMock(...args),
  personGroups: async () => [],
  personDms: () => personDmsMock(),
  channelUndelivered: async () => [],
  channelAnnotations: async () => ({ rev: 0, annotations: [] }),
  channelSitIn: (channel: string) => channelSitInMock(channel),
  channelSitInSet: (channel: string, change: unknown) => channelSitInSetMock(channel, change),
  principalSendStream: (...args: unknown[]) => principalSendStreamMock(...args),
  principalReact: async () => undefined,
}));
vi.mock("../hooks/useRemotePrincipals", () => ({ useRemotePrincipals: () => ({ data: [] }) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockRejectedValue(new Error("no tauri in test")),
}));

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useParams: () => ({ channelId: "chan_alpha" }),
  useSearch: () => ({ runtimeId: "local" }),
  useNavigate: () => navigateMock,
}));

type Row = { id: string; msgId: string; sender: string; timestamp: string; text: string; about?: unknown };
const pekosState: { data: { name: string; localId: string; displayName?: string }[] } = { data: [] };
// Each peko's chat with you, as the engine holds it.
const logs: Record<string, { messages: Row[]; hasMore?: boolean; nextCursor?: string | null }> = {};
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => pekosState,
  nextRequestId: () => 7,
  useCallerSubject: () => "user:local",
  newestLogCursor: () => null,
  usePrincipalLogWatch: () => ({ pausedRef: { current: false }, flush: () => {} }),
  usePrincipalLog: (name: string) => ({
    data: {
      messages: logs[name]?.messages ?? [],
      channel: `dm_${name}`,
      hasMore: logs[name]?.hasMore ?? false,
      nextCursor: logs[name]?.nextCursor ?? null,
    },
    isLoading: false,
    isError: false,
    refetch: logRefetch,
  }),
  fetchOlderPrincipalLog: (args: unknown) => fetchOlderMock(args),
}));

import ChannelView from "../pages/ChannelView";
import PekoPanel from "../components/chat/PekoPanel";
import YourPekoSetting from "../components/YourPekoSetting";
import { resetPekoChoices } from "../lib/pekoBeside";
import { resetUnread, setReadState } from "../lib/unread";

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

const row = (n: number, sender: "you" | "ada" | "bolt", text: string, about?: unknown): Row => ({
  id: `chat_${n}`,
  msgId: `p${n}`,
  sender: sender === "you" ? "user:local" : `principal:local:prin_${sender}`,
  timestamp: `2026-12-16T11:${String(n).padStart(2, "0")}:00Z`,
  text,
  ...(about ? { about } : {}),
});

/** The read state as the engine gives it for the chat with Bob. */
function readState(over: Record<string, unknown> = {}) {
  act(() =>
    setReadState(
      [{ channel: "chan_alpha", kind: "dm", peerKind: "user", peerHubId: "bob-id", unread: 0, marked: true, ...over }],
      [],
    ),
  );
}

/** The chat's page, with your peko's column open. */
async function openPanel(): Promise<HTMLElement> {
  wrap(<ChannelView />);
  await screen.findByText("こんにちは");
  fireEvent.click(screen.getByTestId("peko-panel-toggle"));
  return screen.findByTestId("peko-panel");
}

/** A turn that reports at once and never ends: the peko has the message. */
function taken() {
  principalSendStreamMock.mockImplementation(
    (_name: string, _text: string, _id: number, onEvent: (m: unknown) => void) => {
      onEvent({ kind: "iteration", iteration: 1 });
      return new Promise(() => {});
    },
  );
}

beforeEach(() => {
  resetUnread();
  localStorage.clear();
  resetPekoChoices();
  answeringState.line = null;
  navigateMock.mockReset();
  logRefetch.mockReset();
  fetchOlderMock.mockReset();
  pekosState.data = [
    { name: "ada", localId: "prin_ada" },
    { name: "bolt", localId: "prin_bolt", displayName: "Bolt" },
  ];
  for (const name of Object.keys(logs)) delete logs[name];
  logs.ada = {
    messages: [
      row(1, "you", "Morning"),
      row(2, "ada", "Good morning."),
      row(3, "you", "What did we decide about the build?", { channel_id: "chan_launch" }),
      row(4, "ada", "Bolt took it.", { channel_id: "chan_launch" }),
      row(5, "you", "What is Bob saying?", { channel_id: "chan_alpha", msg_id: "m2" }),
      row(6, "ada", "Bob says hello.", { channel_id: "chan_alpha", msg_id: "m2" }),
    ],
  };
  // A chat with Bob: no peko is in it.
  personDmsMock.mockReset().mockResolvedValue([
    { channelId: "chan_alpha", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
  ]);
  channelMembersMock.mockReset().mockResolvedValue({
    channelId: "chan_alpha",
    runtimeId: "local",
    members: ["user:local", "user:hub:bob-id"],
  });
  channelEventsMock.mockReset().mockResolvedValue([
    { kind: "created", name: "dm", creator: "user:local", at: "2026-12-16T09:59:00Z" },
    { kind: "posted", author: "user:hub:bob-id", text: "こんにちは", at: "2026-12-16T10:00:00Z", msg_id: "m2" },
    { kind: "posted", author: "user:local", text: "See you Friday", at: "2026-12-16T10:30:00Z", msg_id: "m3" },
  ]);
  channelSitInMock.mockReset().mockResolvedValue({ on: "off", brief: "" });
  channelSitInSetMock.mockReset();
  principalSendStreamMock.mockReset();
});

describe("your peko beside a chat", () => {
  it("opens from its face among the header's tools, and closes again", async () => {
    wrap(<ChannelView />);
    await screen.findByText("こんにちは");
    // Nothing opens by itself: the face and its tooltip are the invitation.
    expect(screen.queryByTestId("peko-panel")).toBeNull();
    const face = screen.getByRole("button", { name: "ada, beside this chat" });
    expect(face).toHaveAttribute("title", "ada, beside this chat");
    expect(face).toHaveAttribute("aria-pressed", "false");
    expect(face.querySelector('[data-testid="peko-avatar"]')).toHaveClass("h-5", "w-5");

    fireEvent.click(face);
    const panel = await screen.findByTestId("peko-panel");
    expect(face).toHaveAttribute("aria-pressed", "true");
    expect(within(panel).getByRole("heading", { name: "ada" })).toBeInTheDocument();
    expect(panel).toHaveTextContent("Only you see this");
    expect(within(panel).getByPlaceholderText("Ask ada about this chat")).toBeInTheDocument();
    // It stays open for the next chat, as you left it.
    expect(localStorage.getItem("peko.pekoPanel")).toBe("open");

    // Escape closes it; so does the face; Cmd/Ctrl+J opens and closes it.
    fireEvent.keyDown(within(panel).getByPlaceholderText("Ask ada about this chat"), { key: "Escape" });
    expect(screen.queryByTestId("peko-panel")).toBeNull();
    fireEvent.keyDown(window, { key: "j", metaKey: true });
    expect(await screen.findByTestId("peko-panel")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "j", ctrlKey: true });
    expect(screen.queryByTestId("peko-panel")).toBeNull();
    expect(localStorage.getItem("peko.pekoPanel")).toBe("closed");
  });

  it("shows the peko's whole chat, with what is about another chat named and quieter", async () => {
    const panel = await openPanel();
    const thread = within(panel).getByTestId("peko-panel-thread");
    for (const text of ["Morning", "Good morning.", "Bolt took it.", "Bob says hello."]) {
      expect(within(thread).getByText(text)).toBeInTheDocument();
    }
    // About the group: said over the message, which is dimmed, never hidden.
    const elsewhere = within(thread).getByText("Bolt took it.").closest("[data-about]")!;
    expect(elsewhere).toHaveAttribute("data-about", "elsewhere");
    expect(elsewhere).toHaveClass("opacity-60");
    expect(await within(elsewhere as HTMLElement).findByText("about launch-plan")).toBeInTheDocument();
    // About this chat, or about nothing: as it is.
    expect(within(thread).getByText("Bob says hello.").closest("[data-about]")).toBeNull();
    expect(within(thread).getByText("Good morning.").closest("[data-about]")).toBeNull();
    expect(within(thread).getAllByTestId("message-about")).toHaveLength(2);
    // Compact: the small faces.
    expect(thread.querySelector('[data-testid="peko-avatar"]')).toHaveClass("h-6", "w-6");
  });

  it("sends what you write as a message about this chat, and shows it at once", async () => {
    taken();
    const panel = await openPanel();
    const input = within(panel).getByTestId("peko-panel-input");
    fireEvent.change(input, { target: { value: "Summarise this chat" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(await within(panel).findByText("Summarise this chat")).toBeInTheDocument();
    const sent = principalSendStreamMock.mock.calls[0];
    expect(sent.slice(0, 3)).toEqual(["ada", "Summarise this chat", 7]);
    expect(sent[4]).toBe("local");
    // The chat you have open, and no one message of it.
    expect(sent[9]).toEqual({ channelId: "chan_alpha" });
    await waitFor(() => expect(input).toHaveValue(""));
    // What it is doing shows under its name, in place of "Only you see this".
    expect(within(panel).getByTestId("peko-panel-status")).toHaveTextContent("Thinking");
    expect(panel).not.toHaveTextContent("Only you see this");
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("says why a message did not go, and keeps your words", async () => {
    principalSendStreamMock.mockRejectedValue(
      "Couldn't send the message: receive failed: [not_found] `ada` is not running",
    );
    const panel = await openPanel();
    const input = within(panel).getByTestId("peko-panel-input");
    fireEvent.change(input, { target: { value: "Summarise this chat" } });
    fireEvent.click(within(panel).getByTestId("peko-panel-send"));
    expect(await within(panel).findByTestId("peko-panel-error")).toHaveTextContent(/^`ada` is not running$/);
    expect(input).toHaveValue("Summarise this chat");
    // Nothing of it is left in the thread.
    expect(within(within(panel).getByTestId("peko-panel-thread")).queryByText("Summarise this chat")).toBeNull();
  });

  it("asks about one message: it stands over the input, and goes with what you write", async () => {
    taken();
    wrap(<ChannelView />);
    const message = (await screen.findByText("こんにちは")).closest('[data-testid="channel-event-row"]') as HTMLElement;
    // The action names your peko; it opens the column, it sends nothing.
    fireEvent.click(within(message).getByRole("button", { name: "Ask ada" }));
    const panel = await screen.findByTestId("peko-panel");
    const chip = within(panel).getByTestId("peko-panel-reference");
    expect(chip).toHaveTextContent("Bob");
    expect(chip).toHaveTextContent("こんにちは");
    expect(principalSendStreamMock).not.toHaveBeenCalled();

    // The X leaves the message out; asking again brings it back.
    fireEvent.click(within(chip).getByRole("button", { name: "Leave the message out" }));
    expect(within(panel).queryByTestId("peko-panel-reference")).toBeNull();
    fireEvent.contextMenu(within(message).getByText("こんにちは"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Ask ada" }));
    expect(within(panel).getByTestId("peko-panel-reference")).toBeInTheDocument();

    const input = within(panel).getByTestId("peko-panel-input");
    fireEvent.change(input, { target: { value: "Translate this" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(await within(message).findByTestId("message-asked")).toHaveTextContent("Asked ada.");
    expect(principalSendStreamMock.mock.calls[0][9]).toEqual({ channelId: "chan_alpha", msgId: "m2" });
    // The next thing you write is about the chat again.
    expect(within(panel).queryByTestId("peko-panel-reference")).toBeNull();
    fireEvent.click(within(message).getByRole("button", { name: "Open chat" }));
    expect(navigateMock).toHaveBeenCalledWith({ to: "/chat/$pekoName", params: { pekoName: "ada" } });
  });

  it("has the peko read new messages here, with your words for it, and stops", async () => {
    const panel = await openPanel();
    const reads = within(panel).getByRole("switch", { name: /Reads new messages here/ });
    expect(reads).not.toBeChecked();
    expect(panel).toHaveTextContent("Each message is one call to its model.");
    // Off: nothing to say about what it does.
    expect(within(panel).queryByLabelText("What it does here")).toBeNull();

    // The engine refuses: its sentence, without the code, under the switch.
    channelSitInSetMock.mockRejectedValueOnce("[busy] `ada` cannot read here right now.");
    fireEvent.click(reads);
    expect(await within(panel).findByTestId("peko-panel-reads-error")).toHaveTextContent(
      /^`ada` cannot read here right now\.$/,
    );

    channelSitInSetMock.mockResolvedValue({ peko: { localId: "prin_ada", name: "ada" }, on: "others", brief: "" });
    fireEvent.click(reads);
    await waitFor(() => expect(reads).toBeChecked());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", { principal: "ada", on: "others", brief: null });
    // The header says so; the face stays plain.
    expect(screen.getByTestId("sit-in-line")).toHaveTextContent("ada is sitting in");

    // Your words, with an example in the empty field and nothing chosen for you.
    const brief = await within(panel).findByLabelText("What it does here");
    expect(brief).toHaveValue("");
    expect(brief).toHaveAttribute("placeholder", "For example: put an English translation under what Bob writes.");
    channelSitInSetMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "others",
      brief: "Translate what Bob writes.",
    });
    channelSitInMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "others",
      brief: "Translate what Bob writes.",
    });
    fireEvent.change(brief, { target: { value: "Translate what Bob writes." } });
    fireEvent.click(within(panel).getByTestId("peko-panel-brief-save"));
    await waitFor(() =>
      expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", {
        principal: "ada",
        on: "others",
        brief: "Translate what Bob writes.",
      }),
    );

    // Your own messages too.
    channelSitInSetMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "all",
      brief: "Translate what Bob writes.",
    });
    const every = within(panel).getByRole("switch", { name: "Every message, mine too" });
    await waitFor(() => expect(every).toBeEnabled());
    fireEvent.click(every);
    await waitFor(() => expect(every).toBeChecked());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", { principal: "ada", on: "all", brief: null });

    // Off again: one click, and the header is as it was.
    channelSitInSetMock.mockResolvedValue({ on: "off", brief: "Translate what Bob writes." });
    await waitFor(() => expect(reads).toBeEnabled());
    fireEvent.click(reads);
    await waitFor(() => expect(reads).not.toBeChecked());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", { on: "off" });
    expect(screen.queryByTestId("sit-in-line")).toBeNull();
  });

  it("is the peko that reads here, when one does, and opens from the header's line", async () => {
    wrap(<ChannelView />);
    await screen.findByText("こんにちは");
    readState({ sitIn: { localId: "prin_bolt", name: "bolt", on: "others" } });
    // Bolt reads here: it is the one beside this chat, though ada is yours.
    expect(screen.getByRole("button", { name: "Bolt, beside this chat" })).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("sit-in-line"));
    const panel = await screen.findByTestId("peko-panel");
    expect(within(panel).getByRole("heading", { name: "Bolt" })).toBeInTheDocument();
    expect(within(panel).getByRole("switch", { name: /Reads new messages here/ })).toBeChecked();
  });

  it("puts another peko beside this chat, remembered for it, and opens the peko's own chat", async () => {
    const panel = await openPanel();
    fireEvent.click(within(panel).getByTestId("peko-panel-menu"));
    const menu = screen.getByTestId("peko-panel-menu-list");
    expect(menu).toHaveTextContent("Use another peko here");
    expect(within(menu).getByRole("menuitemradio", { name: "ada" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(within(menu).getByRole("menuitemradio", { name: "Bolt" }));
    expect(await within(panel).findByRole("heading", { name: "Bolt" })).toBeInTheDocument();
    expect(JSON.parse(localStorage.getItem("peko.pekoBeside") ?? "{}")).toEqual({ chan_alpha: "bolt" });
    expect(screen.getByRole("button", { name: "Bolt, beside this chat" })).toBeInTheDocument();
    // Bolt's own thread now: nothing of ada's.
    expect(within(panel).queryByText("Good morning.")).toBeNull();

    fireEvent.click(within(panel).getByTestId("peko-panel-menu"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Open Bolt's chat" }));
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName",
      params: { pekoName: "bolt" },
      search: { runtimeId: "local" },
    });
    fireEvent.click(within(panel).getByTestId("peko-panel-menu"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Close" }));
    expect(screen.queryByTestId("peko-panel")).toBeNull();
  });

  it("brings earlier messages when asked, not by itself", async () => {
    logs.ada = { messages: [row(9, "ada", "The newest page.")], hasMore: true, nextCursor: "c1" };
    fetchOlderMock.mockResolvedValue({ messages: [row(1, "you", "From long ago")], hasMore: false, nextCursor: null });
    const panel = await openPanel();
    expect(fetchOlderMock).not.toHaveBeenCalled();
    fireEvent.click(within(panel).getByRole("button", { name: "See earlier" }));
    expect(await within(panel).findByText("From long ago")).toBeInTheDocument();
    expect(fetchOlderMock).toHaveBeenCalledWith(expect.objectContaining({ name: "ada", cursor: "c1" }));
    // That was the start of it.
    expect(within(panel).queryByRole("button", { name: "See earlier" })).toBeNull();
  });
});

describe("the column itself", () => {
  const base = {
    channelId: "chan_group",
    members: ["user:local", "principal:local:prin_ada"],
    pekos: [
      { name: "ada", localId: "prin_ada" },
      { name: "bolt", localId: "prin_bolt" },
    ],
    sitIn: null,
    reference: null,
    onDropReference: () => {},
    onAsked: () => {},
  } as unknown as Omit<React.ComponentProps<typeof PekoPanel>, "peko" | "onClose">;

  it("says a peko that is in the group answers there, with nothing to switch on", () => {
    wrap(<PekoPanel {...base} peko={base.pekos[0]} onClose={() => {}} />);
    expect(screen.getByTestId("peko-panel-member")).toHaveTextContent(
      "ada is in this group. Mention it there and everyone sees its answer.",
    );
    expect(screen.queryByRole("switch")).toBeNull();
    // It is still your own conversation with it.
    expect(screen.getByPlaceholderText("Ask ada about this chat")).toBeInTheDocument();
  });

  it("offers the switch for a peko that is not a member, with a group's example", async () => {
    channelSitInMock.mockResolvedValue({ peko: { localId: "prin_bolt", name: "bolt" }, on: "others", brief: "" });
    wrap(
      <PekoPanel
        {...base}
        peko={base.pekos[1]}
        sitIn={{ localId: "prin_bolt", name: "bolt", on: "others" }}
        onClose={() => {}}
      />,
    );
    expect(screen.getByRole("switch", { name: /Reads new messages here/ })).toBeChecked();
    expect(await screen.findByLabelText("What it does here")).toHaveAttribute(
      "placeholder",
      "For example: note anything that needs my answer.",
    );
  });

  it("lies over the chat in a narrow window, and a click beside it closes it", () => {
    const onClose = vi.fn();
    wrap(<PekoPanel {...base} peko={base.pekos[1]} onClose={onClose} overlay />);
    const sheet = screen.getByRole("dialog", { name: "bolt, beside this chat" });
    expect(sheet).toHaveClass("shadow-lifted");
    fireEvent.click(sheet);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("peko-panel-backdrop"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("says what the peko is doing when its turn began somewhere else", () => {
    answeringState.line = "Working · 12s";
    wrap(<PekoPanel {...base} peko={base.pekos[1]} onClose={() => {}} />);
    expect(screen.getByTestId("peko-panel-status")).toHaveTextContent("Working · 12s");
  });
});

describe("Your peko, in Settings", () => {
  it("is the one you talked with last until you choose, and then the one you chose", async () => {
    wrap(
      <>
        <YourPekoSetting />
        <ChannelView />
      </>,
    );
    await screen.findByText("こんにちは");
    const select = screen.getByLabelText(/Your peko/) as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.textContent)).toEqual(["The one you talked with last", "ada", "Bolt"]);
    expect(select).toHaveValue("");
    expect(screen.getByRole("button", { name: "ada, beside this chat" })).toBeInTheDocument();

    fireEvent.change(select, { target: { value: "bolt" } });
    expect(localStorage.getItem("peko.yourPeko")).toBe("bolt");
    expect(screen.getByRole("button", { name: "Bolt, beside this chat" })).toBeInTheDocument();
    // Each message's action names it too.
    expect(screen.getAllByRole("button", { name: "Ask Bolt" })).toHaveLength(2);

    fireEvent.change(select, { target: { value: "" } });
    expect(localStorage.getItem("peko.yourPeko")).toBeNull();
    expect(screen.getByRole("button", { name: "ada, beside this chat" })).toBeInTheDocument();
  });

  it("shows nothing to choose with no peko on this computer, and no face in the header", async () => {
    pekosState.data = [];
    wrap(
      <>
        <YourPekoSetting />
        <ChannelView />
      </>,
    );
    await screen.findByText("こんにちは");
    expect(screen.queryByTestId("your-peko-setting")).toBeNull();
    expect(screen.queryByTestId("peko-panel-toggle")).toBeNull();
    expect(screen.queryByTestId("message-ask")).toBeNull();
  });
});
