// Runtime ADR-155 in a conversation's page: the notes on a message that
// only you see (read, removed, written, read again when the engine's
// revision moves). Your peko beside the chat has tests of its own
// (PekoPanel.test.tsx).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import type { Annotated, Annotation, Annotations } from "../lib/api";

const channelEventsMock = vi.fn();
const channelMembersMock = vi.fn();
const personDmsMock = vi.fn();
const channelAnnotationsMock = vi.fn<(channel: string) => Promise<Annotations>>();
const channelAnnotateMock =
  vi.fn<(channel: string, on: string, text: string, label?: string | null) => Promise<Annotated>>();
const channelAnnotationRemoveMock = vi.fn<(channel: string, id: string) => Promise<Annotated>>();

// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({
  PersonFaceButton: () => null,
  PersonFace: () => null,
  PersonProfileModal: () => null,
  accountOf: () => null,
  usePersonFace: () => null,
}));
vi.mock("../hooks/useAnswering", () => ({
  useAnswering: () => [],
  useAnsweringIn: () => [],
  useAnsweringLine: () => null,
}));
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
// Your peko's column has tests of its own (PekoPanel.test.tsx).
vi.mock("../components/chat/PekoPanel", () => ({ default: () => null }));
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
  channelMembers: (...args: unknown[]) => channelMembersMock(...args),
  personGroups: async () => [],
  personDms: () => personDmsMock(),
  channelUndelivered: async () => [],
  channelAnnotations: (channel: string) => channelAnnotationsMock(channel),
  channelAnnotate: (channel: string, on: string, text: string, label?: string | null) =>
    channelAnnotateMock(channel, on, text, label),
  channelAnnotationRemove: (channel: string, id: string) => channelAnnotationRemoveMock(channel, id),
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

const pekosState: { data: { name: string; localId: string; displayName?: string }[] } = { data: [] };
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => pekosState,
  nextRequestId: () => 7,
}));

import ChannelView from "../pages/ChannelView";
import { resetPekoChoices } from "../lib/pekoBeside";
import { resetUnread, setReadState } from "../lib/unread";

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

const note = (over: Partial<Annotation>): Annotation => ({
  id: "ann_1",
  on: "m2",
  text: "Hello",
  by: "principal:local:prin_ada",
  byName: "ada",
  at: "2026-12-16T10:00:01Z",
  ...over,
});
const adasNote = note({ label: "English" });
const yourNote = note({ id: "ann_2", text: "Ask Bob about Friday", by: "user:local:local", byName: null });

/** The read state as the engine gives it for the chat with Bob. */
function readState(over: Record<string, unknown> = {}) {
  act(() =>
    setReadState(
      [{ channel: "chan_alpha", kind: "dm", peerKind: "user", peerHubId: "bob-id", unread: 0, marked: true, ...over }],
      [],
    ),
  );
}

/** The row of the message `text`. */
async function rowOf(text: string): Promise<HTMLElement> {
  const row = (await screen.findByText(text)).closest('[data-testid="channel-event-row"]');
  return row as HTMLElement;
}

beforeEach(() => {
  resetUnread();
  localStorage.clear();
  resetPekoChoices();
  navigateMock.mockReset();
  pekosState.data = [
    { name: "ada", localId: "prin_ada" },
    { name: "bolt", localId: "prin_bolt" },
  ];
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
  channelAnnotationsMock.mockReset().mockResolvedValue({ rev: 2, annotations: [adasNote, yourNote] });
  channelAnnotateMock.mockReset();
  channelAnnotationRemoveMock.mockReset();
});

describe("notes on a message", () => {
  it("shows them under their message, whose they are on the face, and removes one", async () => {
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    const notes = await within(row).findAllByTestId("message-note");
    expect(notes.map((n) => n.querySelector("p")?.textContent)).toEqual(["Hello", "Ask Bob about Friday"]);
    // A peko's note carries its label; whose it is, and that it is yours alone, is on the face.
    expect(within(notes[0]).getByText("English")).toHaveClass("badge-neutral");
    expect(within(notes[0]).getByTestId("message-note-face")).toHaveAttribute(
      "title",
      "ada's note, only you see it",
    );
    expect(within(notes[1]).getByTestId("message-note-face")).toHaveAttribute(
      "title",
      "Your note, only you see it",
    );
    expect(channelAnnotationsMock).toHaveBeenCalledWith("chan_alpha");
    // The other message has none.
    expect(within(await rowOf("See you Friday")).queryByTestId("message-notes")).toBeNull();

    channelAnnotationRemoveMock.mockResolvedValue({ rev: 3, removed: adasNote });
    fireEvent.click(within(notes[0]).getByRole("button", { name: "Remove note" }));
    await waitFor(() => expect(within(row).getAllByTestId("message-note")).toHaveLength(1));
    expect(channelAnnotationRemoveMock).toHaveBeenCalledWith("chan_alpha", "ann_1");
    expect(within(row).queryByText("Hello")).toBeNull();
  });

  it("keeps a long note whole, with its line breaks", async () => {
    const long = `First line\n${"word ".repeat(120).trim()}`;
    channelAnnotationsMock.mockResolvedValue({ rev: 1, annotations: [note({ text: long })] });
    wrap(<ChannelView />);
    const text = (await within(await rowOf("こんにちは")).findByTestId("message-note")).querySelector("p");
    expect(text?.textContent).toBe(long);
    expect(text).toHaveClass("whitespace-pre-wrap");
    expect(text).not.toHaveClass("truncate");
  });

  it("writes a note of your own under a message with Enter, and puts the field away with Escape", async () => {
    channelAnnotationsMock.mockResolvedValue({ rev: 0, annotations: [] });
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    fireEvent.click(within(row).getByTestId("message-add-note"));
    const field = within(row).getByPlaceholderText("A note only you see");
    // Escape cancels: nothing is written.
    fireEvent.keyDown(field, { key: "Escape" });
    expect(within(row).queryByTestId("message-note-input")).toBeNull();
    expect(channelAnnotateMock).not.toHaveBeenCalled();

    // From the menu too.
    fireEvent.contextMenu(within(row).getByText("こんにちは"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Add a note" }));
    channelAnnotateMock.mockResolvedValue({
      rev: 1,
      annotation: note({ id: "ann_9", text: "Call back", by: "user:local:local", byName: null }),
    });
    const again = within(row).getByPlaceholderText("A note only you see");
    fireEvent.change(again, { target: { value: "  Call back " } });
    fireEvent.keyDown(again, { key: "Enter" });
    expect(await within(row).findByText("Call back")).toBeInTheDocument();
    // No label: it is your own plain note.
    expect(channelAnnotateMock).toHaveBeenCalledWith("chan_alpha", "m2", "Call back", undefined);
    expect(within(row).queryByTestId("message-note-input")).toBeNull();
  });

  it("starts the field from your note on that message, which writing again replaces", async () => {
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    await within(row).findByText("Ask Bob about Friday");
    fireEvent.click(within(row).getByTestId("message-add-note"));
    const field = within(row).getByPlaceholderText("A note only you see");
    expect(field).toHaveValue("Ask Bob about Friday");
    channelAnnotateMock.mockResolvedValue({
      rev: 3,
      annotation: { ...yourNote, id: "ann_3", text: "Ask Bob about Monday" },
    });
    fireEvent.change(field, { target: { value: "Ask Bob about Monday" } });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(await within(row).findByText("Ask Bob about Monday")).toBeInTheDocument();
    expect(within(row).queryByText("Ask Bob about Friday")).toBeNull();
    // The peko's note is untouched.
    expect(within(row).getByText("Hello")).toBeInTheDocument();
  });

  it("says why a note was not saved, and keeps the words", async () => {
    channelAnnotationsMock.mockResolvedValue({ rev: 0, annotations: [] });
    channelAnnotateMock.mockRejectedValue("this computer holds no message `m2` in `chan_alpha`");
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    fireEvent.click(within(row).getByTestId("message-add-note"));
    const field = within(row).getByPlaceholderText("A note only you see");
    fireEvent.change(field, { target: { value: "Call back" } });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(await within(row).findByRole("alert")).toHaveTextContent("this computer holds no message");
    expect(field).toHaveValue("Call back");
  });

  it("reads them again when the engine's revision is not the one held", async () => {
    wrap(<ChannelView />);
    await within(await rowOf("こんにちは")).findByText("Hello");
    expect(channelAnnotationsMock).toHaveBeenCalledTimes(1);
    // The same revision: nothing to ask for.
    readState({ annotationsRev: 2 });
    expect(channelAnnotationsMock).toHaveBeenCalledTimes(1);
    // A peko wrote one since.
    channelAnnotationsMock.mockResolvedValue({
      rev: 3,
      annotations: [adasNote, yourNote, note({ id: "ann_5", on: "m3", label: "Note", text: "Friday is the 18th" })],
    });
    readState({ annotationsRev: 3 });
    expect(await within(await rowOf("See you Friday")).findByText("Friday is the 18th")).toBeInTheDocument();
    expect(channelAnnotationsMock).toHaveBeenCalledTimes(2);
  });
});

describe("where you only read along", () => {
  it("offers no notes, no asking and no peko beside the chat", async () => {
    personDmsMock.mockResolvedValue([]);
    channelMembersMock.mockResolvedValue({ channelId: "chan_alpha", runtimeId: "local", members: ["user:hub:x"] });
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    expect(within(row).queryByTestId("message-ask")).toBeNull();
    expect(within(row).queryByTestId("message-add-note")).toBeNull();
    expect(screen.queryByTestId("peko-panel-toggle")).toBeNull();
    expect(channelAnnotationsMock).not.toHaveBeenCalled();
  });
});
