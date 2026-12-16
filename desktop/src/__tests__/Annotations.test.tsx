// Runtime ADR-155 in a conversation's page: the notes on a message that
// only you see (read, removed, written), a peko of yours sitting in (the
// header's line, the dialog that starts, changes and stops it), and
// "Ask a peko" on a message, which carries which message it is about.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import type { Annotated, Annotation, Annotations, SitIn } from "../lib/api";

const channelEventsMock = vi.fn();
const channelMembersMock = vi.fn();
const personDmsMock = vi.fn();
const channelAnnotationsMock = vi.fn<(channel: string) => Promise<Annotations>>();
const channelAnnotateMock =
  vi.fn<(channel: string, on: string, text: string, label?: string | null) => Promise<Annotated>>();
const channelAnnotationRemoveMock = vi.fn<(channel: string, id: string) => Promise<Annotated>>();
const channelSitInMock = vi.fn<(channel: string) => Promise<SitIn>>();
const channelSitInSetMock = vi.fn<(channel: string, change: unknown) => Promise<SitIn>>();
const principalSendStreamMock = vi.fn();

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
// The New peko flow has tests of its own (CreatePrincipalModal.test.tsx).
vi.mock("../components/modals/CreatePrincipalModal", () => ({
  default: ({ open }: { open: boolean }) => (open ? <div data-testid="new-peko" /> : null),
}));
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
  channelSitIn: (channel: string) => channelSitInMock(channel),
  channelSitInSet: (channel: string, change: unknown) => channelSitInSetMock(channel, change),
  principalSendStream: (...args: unknown[]) => principalSendStreamMock(...args),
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
import SitInModal from "../components/modals/SitInModal";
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
  channelSitInMock.mockReset().mockResolvedValue({ on: "off", brief: "" });
  channelSitInSetMock.mockReset();
  principalSendStreamMock.mockReset();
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

describe("a peko sitting in", () => {
  it("starts one from the header's tool, with your words for it", async () => {
    wrap(<ChannelView />);
    await rowOf("こんにちは");
    // Nobody sits in: the tool is beside the search, and the header says nothing of it.
    expect(screen.queryByTestId("sit-in-line")).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Have a peko sit in" }));
    const dialog = await screen.findByRole("dialog", { name: "Sit in on this conversation" });
    expect(dialog).toHaveTextContent("It is not a member and posts nothing here.");
    expect(dialog).toHaveTextContent("Each message it reads is one call to its model.");
    await waitFor(() => expect(channelSitInMock).toHaveBeenCalledWith("chan_alpha"));
    const peko = within(dialog).getByLabelText("Peko") as HTMLSelectElement;
    expect(Array.from(peko.options).map((o) => o.textContent)).toEqual(["ada", "bolt"]);
    // An example in the empty field, nothing chosen for you.
    const brief = within(dialog).getByLabelText("What it does here");
    expect(brief).toHaveValue("");
    expect(brief).toHaveAttribute(
      "placeholder",
      "For example: put an English translation under what Bob writes.",
    );
    expect(within(dialog).getByRole("radio", { name: "Others' messages" })).toBeChecked();
    expect(within(dialog).queryByRole("button", { name: "Stop sitting in" })).toBeNull();

    // The engine refuses: its sentence, without the code, under the field.
    channelSitInSetMock.mockRejectedValueOnce("[busy] `bolt` cannot sit in right now.");
    fireEvent.change(peko, { target: { value: "bolt" } });
    const start = within(dialog).getByRole("button", { name: "Start sitting in" });
    await waitFor(() => expect(start).toBeEnabled());
    fireEvent.click(start);
    expect(await within(dialog).findByTestId("sit-in-error")).toHaveTextContent(
      /^`bolt` cannot sit in right now\.$/,
    );

    channelSitInSetMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "others",
      brief: "Translate what Bob writes.",
    });
    fireEvent.change(peko, { target: { value: "ada" } });
    expect(within(dialog).queryByTestId("sit-in-error")).toBeNull();
    fireEvent.change(brief, { target: { value: "Translate what Bob writes." } });
    fireEvent.click(start);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", {
      principal: "ada",
      on: "others",
      brief: "Translate what Bob writes.",
    });
    // The header says so at once; the tool has made way for it.
    expect(screen.getByTestId("sit-in-line")).toHaveTextContent("ada is sitting in");
    expect(screen.queryByRole("button", { name: "Have a peko sit in" })).toBeNull();
  });

  it("says who sits in under the name, and changes or stops it from there", async () => {
    channelSitInMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "others",
      brief: "Translate what Bob writes.",
    });
    wrap(<ChannelView />);
    await rowOf("こんにちは");
    readState({ sitIn: { localId: "prin_ada", name: "ada", on: "others" } });
    const line = screen.getByTestId("sit-in-line");
    // After what the header already says under the name.
    expect(screen.getByTestId("person-chat-header")).toHaveTextContent("Direct message");
    expect(line).toHaveTextContent("ada is sitting in");
    expect(line.querySelector('[data-testid="peko-avatar"]')).toHaveClass("h-4", "w-4");

    fireEvent.click(line);
    let dialog = await screen.findByRole("dialog", { name: "Sit in on this conversation" });
    await waitFor(() =>
      expect(within(dialog).getByLabelText("What it does here")).toHaveValue("Translate what Bob writes."),
    );
    expect(within(dialog).getByLabelText("Peko")).toHaveValue("ada");
    // Every message, the words as they were: only what changed is sent.
    fireEvent.click(within(dialog).getByRole("radio", { name: "Every message" }));
    channelSitInSetMock.mockResolvedValue({
      peko: { localId: "prin_ada", name: "ada" },
      on: "all",
      brief: "Translate what Bob writes.",
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", {
      principal: "ada",
      on: "all",
      brief: null,
    });
    expect(screen.getByTestId("sit-in-line")).toBeInTheDocument();

    // Stop: one button, and the header is as it was.
    fireEvent.click(screen.getByTestId("sit-in-line"));
    dialog = await screen.findByRole("dialog", { name: "Sit in on this conversation" });
    channelSitInSetMock.mockResolvedValue({ on: "off", brief: "Translate what Bob writes." });
    fireEvent.click(await within(dialog).findByRole("button", { name: "Stop sitting in" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(channelSitInSetMock).toHaveBeenLastCalledWith("chan_alpha", { on: "off" });
    expect(screen.queryByTestId("sit-in-line")).toBeNull();
    expect(screen.getByRole("button", { name: "Have a peko sit in" })).toBeInTheDocument();
  });

  it("offers only pekos that are not members, with a group's example", async () => {
    wrap(
      <SitInModal
        open
        channelId="chan_group"
        members={["user:local", "principal:local:prin_ada"]}
        onClose={() => {}}
        onCreatePeko={() => {}}
      />,
    );
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(channelSitInMock).toHaveBeenCalledWith("chan_group"));
    const peko = within(dialog).getByLabelText("Peko") as HTMLSelectElement;
    expect(Array.from(peko.options).map((o) => o.textContent)).toEqual(["bolt"]);
    expect(within(dialog).getByLabelText("What it does here")).toHaveAttribute(
      "placeholder",
      "For example: note anything that needs my answer.",
    );
    // One teal button.
    expect(dialog.querySelectorAll(".btn-primary")).toHaveLength(1);
  });

  it("says so when no peko of yours can sit in, and opens the New peko flow", async () => {
    pekosState.data = [];
    wrap(<ChannelView />);
    await rowOf("こんにちは");
    fireEvent.click(await screen.findByRole("button", { name: "Have a peko sit in" }));
    const dialog = await screen.findByRole("dialog", { name: "Sit in on this conversation" });
    expect(dialog).toHaveTextContent("You have no peko on this computer that can sit in here.");
    expect(within(dialog).queryByLabelText("Peko")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Start sitting in" })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Create a peko" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByTestId("new-peko")).toBeInTheDocument();
  });
});

describe("asking a peko about a message", () => {
  it("sends your words to the peko's own chat, about that message, and stays here", async () => {
    // The peko has it as soon as its turn reports anything.
    principalSendStreamMock.mockImplementation(
      (_name: string, _text: string, _id: number, onEvent: (m: unknown) => void) => {
        onEvent({ kind: "iteration", iteration: 1 });
        return new Promise(() => {});
      },
    );
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    // Several pekos: "Ask a peko", and a choice. Bolt sits in here, so it is offered first.
    readState({ sitIn: { localId: "prin_bolt", name: "bolt", on: "others" } });
    fireEvent.click(within(row).getByRole("button", { name: "Ask a peko" }));
    const card = await screen.findByTestId("ask-peko");
    const peko = within(card).getByLabelText("Peko") as HTMLSelectElement;
    expect(peko).toHaveValue("bolt");
    fireEvent.change(peko, { target: { value: "ada" } });
    const field = within(card).getByLabelText("What should ada do with this message?");
    // Your own words: nothing is offered to pick.
    expect(field).toHaveValue("");
    expect(within(card).getAllByRole("button")).toHaveLength(1);
    expect(within(card).getByRole("button", { name: "Ask" })).toBeDisabled();
    fireEvent.change(field, { target: { value: "Translate this for me" } });
    fireEvent.click(within(card).getByRole("button", { name: "Ask" }));

    expect(await within(row).findByTestId("message-asked")).toHaveTextContent("Asked ada.");
    expect(screen.queryByTestId("ask-peko")).toBeNull();
    expect(principalSendStreamMock).toHaveBeenCalledTimes(1);
    const sent = principalSendStreamMock.mock.calls[0];
    expect(sent.slice(0, 3)).toEqual(["ada", "Translate this for me", 7]);
    // A local peko, no files, and which message it is about.
    expect(sent[4]).toBe("local");
    expect(sent[9]).toEqual({ channelId: "chan_alpha", msgId: "m2" });
    // You stay where you are; its chat is one click away.
    expect(navigateMock).not.toHaveBeenCalled();
    fireEvent.click(within(row).getByRole("button", { name: "Open chat" }));
    expect(navigateMock).toHaveBeenCalledWith({ to: "/chat/$pekoName", params: { pekoName: "ada" } });
  });

  it("names the peko when you have one, and shows the engine's reason when it refuses", async () => {
    pekosState.data = [{ name: "ada", localId: "prin_ada", displayName: "Ada" }];
    principalSendStreamMock.mockRejectedValue(
      "Couldn't send the message: receive failed: [not_found] this computer holds no message `m2` in `chan_alpha`",
    );
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    fireEvent.contextMenu(within(row).getByText("こんにちは"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Ask Ada" }));
    const card = await screen.findByTestId("ask-peko");
    // One peko: no choice to make.
    expect(within(card).queryByLabelText("Peko")).toBeNull();
    const field = within(card).getByLabelText("What should Ada do with this message?");
    fireEvent.change(field, { target: { value: "Summarise" } });
    fireEvent.submit(field.closest("form")!);
    expect(await within(card).findByRole("alert")).toHaveTextContent(
      /^this computer holds no message `m2` in `chan_alpha`$/,
    );
    // Nothing was asked: the words are still there to send again.
    expect(field).toHaveValue("Summarise");
    expect(within(row).queryByTestId("message-asked")).toBeNull();
  });

  it("offers neither asking nor notes where you only read along", async () => {
    personDmsMock.mockResolvedValue([]);
    channelMembersMock.mockResolvedValue({ channelId: "chan_alpha", runtimeId: "local", members: ["user:hub:x"] });
    wrap(<ChannelView />);
    const row = await rowOf("こんにちは");
    expect(within(row).queryByTestId("message-ask")).toBeNull();
    expect(within(row).queryByTestId("message-add-note")).toBeNull();
    expect(screen.queryByRole("button", { name: "Have a peko sit in" })).toBeNull();
    expect(channelAnnotationsMock).not.toHaveBeenCalled();
  });
});
