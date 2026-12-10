// Messages picked in a chat: what an export holds, what a forward sends,
// and the dialog that confirms where a forward goes (issue #817).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { cleanup, render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactElement } from "react";

const principalsState: { data: unknown } = { data: [] };
const remotesState: { data: unknown } = { data: [] };
// The groups your pekos are in, and each group's name (`left`: you left it).
const groupsState: { data: { channelId: string; runtimeId: string; memberPrincipals: string[] }[] } = {
  data: [],
};
const groupInfo: Record<string, { name: string; left?: boolean }> = {};
const peopleState: { joined: unknown[]; dms: unknown[] } = { joined: [], dms: [] };
const channelPostMock = vi.fn();
// A message sent to a peko whose chat is not open.
const pekoSendMock = vi.fn();
const navigateMock = vi.fn();
vi.mock("../hooks/usePrincipals", () => ({ usePrincipals: () => principalsState, nextRequestId: () => 7 }));
vi.mock("../hooks/useRemotePrincipals", () => ({ useRemotePrincipals: () => remotesState }));
vi.mock("../hooks/useChannels", () => ({
  useChannels: () => groupsState,
  channelInfoQuery: (id: string) => ({
    queryKey: ["channel-info", id],
    queryFn: async () => groupInfo[id] ?? null,
  }),
  hasLeftGroup: (info?: { left?: boolean } | null) => !!info?.left,
}));
vi.mock("../lib/api", () => ({
  personGroups: async () => peopleState.joined,
  personDms: async () => peopleState.dms,
  channelPost: (...args: unknown[]) => channelPostMock(...args),
  principalSendStream: (...args: unknown[]) => pekoSendMock(...args),
}));
vi.mock("@tanstack/react-router", () => ({ useNavigate: () => navigateMock }));
// Faces have their own tests (PekoAvatar, PersonFace).
vi.mock("../components/peko/PekoAvatar", () => ({ default: () => null }));
vi.mock("../components/PersonFace", () => ({ PersonFace: () => null }));

import ForwardModal from "../components/chat/ForwardModal";
import {
  MAX_FILES_PER_MESSAGE,
  buildExport,
  exportFileName,
  conversationKey,
  forwardParts,
  handForward,
  inChatOrder,
  pekoHandle,
  sentAt,
  takeForward,
  type PickedMessage,
} from "../lib/pickedMessages";

const file = (name: string, path = `C:\\peko\\attachments\\${name}`) => ({
  name,
  path,
  mime: "application/octet-stream",
  size: 3,
});

const message = (over: Partial<PickedMessage> & { id: string }): PickedMessage => ({
  sender: "user:local",
  name: "Maya",
  handle: "maya",
  timestamp: "2026-12-01T09:05:07Z",
  text: "",
  attachments: [],
  ...over,
});

const exportWords = { title: "Messages from the chat with Momo", files: "Files:", notHere: "not on this computer" };
const forwardWords = {
  header: "Forwarded from the chat with Momo",
  continued: (part: number, of: number) => `Forwarded from the chat with Momo, part ${part} of ${of}`,
  files: "Files:",
  notHere: "not on this computer",
};

describe("inChatOrder", () => {
  it("keeps only what was picked, in the chat's order, whatever order it was picked in", () => {
    const chat = ["a", "b", "c", "d", "e"].map((id) => ({ id }));
    // Picked bottom-up, and not next to each other.
    const picked = new Set(["e", "a", "c"]);
    expect(inChatOrder(chat, picked).map((m) => m.id)).toEqual(["a", "c", "e"]);
  });

  it("takes a message once when two loaded pages both hold it", () => {
    const chat = [{ id: "a" }, { id: "b" }, { id: "a" }];
    expect(inChatOrder(chat, new Set(["a"])).map((m) => m.id)).toEqual(["a"]);
  });
});

describe("sentAt", () => {
  it("gives the date and time to the second with the distance from UTC", () => {
    expect(sentAt("2026-12-01T09:05:07Z", 0)).toBe("2026-12-01 09:05:07 UTC+00:00");
    expect(sentAt("2026-12-01T23:30:00Z", 8 * 60)).toBe("2026-12-02 07:30:00 UTC+08:00");
    expect(sentAt("2026-12-01T01:00:00Z", -(3 * 60 + 30))).toBe("2026-11-30 21:30:00 UTC-03:30");
  });

  it("reads a time given in milliseconds, and leaves what it cannot read", () => {
    expect(sentAt(String(Date.UTC(2026, 11, 1, 9, 5, 7)), 0)).toBe("2026-12-01 09:05:07 UTC+00:00");
    expect(sentAt("just now", 0)).toBe("just now");
  });
});

describe("buildExport", () => {
  const picked = [
    message({ id: "1", text: "Here is the plan.\n\nTwo paragraphs of it." }),
    message({
      id: "2",
      sender: "principal:momo",
      name: "Momo",
      handle: null,
      timestamp: "2026-12-01T09:06:00Z",
      text: "Got it.",
      attachments: [file("chart.png")],
    }),
    // A message that is only files, one of them named like an earlier one.
    message({ id: "3", timestamp: "2026-12-02T10:00:00Z", attachments: [file("chart.png", "C:\\peko\\x\\chart.png"), file("notes.txt")] }),
  ];

  it("keeps each message's sender handle, time, whole text and files, in order", () => {
    const out = buildExport(picked, "Momo", exportWords);
    const data = JSON.parse(out.data);
    expect(data.chat).toBe("Momo");
    expect(data.messages.map((m: { id: string }) => m.id)).toEqual(["1", "2", "3"]);
    expect(data.messages[0]).toMatchObject({
      sender: "user:local",
      name: "Maya",
      handle: "maya",
      timestamp: "2026-12-01T09:05:07Z",
      text: "Here is the plan.\n\nTwo paragraphs of it.",
    });
    expect(data.messages[1]).toMatchObject({ name: "Momo", handle: null, text: "Got it." });

    expect(out.transcript).toContain("# Messages from the chat with Momo");
    expect(out.transcript).toContain(`## Maya (@maya) · ${sentAt("2026-12-01T09:05:07Z")}`);
    expect(out.transcript).toContain("Here is the plan.\n\nTwo paragraphs of it.");
    expect(out.transcript).toContain(`## Momo · ${sentAt("2026-12-01T09:06:00Z")}`);
    expect(out.transcript.indexOf("Here is the plan")).toBeLessThan(out.transcript.indexOf("Got it."));
  });

  it("puts every file in, renaming one whose name is taken, and keeps a files-only message", () => {
    const out = buildExport(picked, "Momo", exportWords);
    expect(out.files).toEqual([
      { name: "chart.png", path: "C:\\peko\\attachments\\chart.png" },
      { name: "chart (2).png", path: "C:\\peko\\x\\chart.png" },
      { name: "notes.txt", path: "C:\\peko\\attachments\\notes.txt" },
    ]);
    const third = JSON.parse(out.data).messages[2];
    expect(third.text).toBe("");
    expect(third.attachments.map((a: { name: string; file: string }) => [a.name, a.file])).toEqual([
      ["chart.png", "files/chart (2).png"],
      ["notes.txt", "files/notes.txt"],
    ]);
    expect(out.transcript).toContain("- [chart.png](<files/chart (2).png>)");
  });

  it("lists a file that is not on this computer and says so, without copying it", () => {
    const out = buildExport([message({ id: "1", attachments: [file("far.pdf", "")] })], "Momo", exportWords);
    expect(out.files).toEqual([]);
    expect(JSON.parse(out.data).messages[0].attachments).toEqual([
      { name: "far.pdf", file: null, mime: "application/octet-stream", size: 3 },
    ]);
    expect(out.transcript).toContain("- far.pdf (not on this computer)");
  });

  it("names the file after the chat and the day: a zip with files, JSON without", () => {
    expect(exportFileName("Momo the 2nd/", true, new Date(2026, 11, 4))).toBe(
      "Momo-the-2nd-2026-12-04.zip",
    );
    expect(exportFileName("Momo the 2nd/", false, new Date(2026, 11, 4))).toBe(
      "Momo-the-2nd-2026-12-04.json",
    );
    expect(exportFileName("///", false, new Date(2026, 0, 9))).toBe("chat-2026-01-09.json");
  });

  it("holds everything in the JSON alone when no message has a file", () => {
    const out = buildExport(
      [picked[0], message({ id: "9", sender: "principal:momo", name: "Momo", handle: null, text: "Got it." })],
      "Momo",
      exportWords,
    );
    expect(out.files).toEqual([]);
    const data = JSON.parse(out.data);
    expect(data.messages).toHaveLength(2);
    expect(data.messages[0]).toMatchObject({
      sender: "user:local",
      name: "Maya",
      handle: "maya",
      timestamp: "2026-12-01T09:05:07Z",
      text: "Here is the plan.\n\nTwo paragraphs of it.",
      attachments: [],
    });
  });
});

describe("forwardParts", () => {
  it("sends one message quoting each picked one with its sender, time and files", () => {
    const parts = forwardParts(
      [
        message({ id: "1", text: "Here is the plan." }),
        message({ id: "2", sender: "principal:momo", name: "Momo", handle: null, attachments: [file("chart.png")] }),
      ],
      forwardWords,
    );
    expect(parts).toHaveLength(1);
    expect(parts[0].attachments).toEqual(["C:\\peko\\attachments\\chart.png"]);
    expect(parts[0].text).toBe(
      [
        "Forwarded from the chat with Momo",
        "",
        `[Maya (@maya) · ${sentAt("2026-12-01T09:05:07Z")}]`,
        "Here is the plan.",
        "",
        // Only files: still there, under its sender and time.
        `[Momo · ${sentAt("2026-12-01T09:05:07Z")}]`,
        "Files: chart.png",
      ].join("\n"),
    );
  });

  it("splits when the files pass what one message carries, keeping a message with its own files", () => {
    const five = (id: string) =>
      message({ id, text: `batch ${id}`, attachments: [1, 2, 3, 4, 5].map((n) => file(`${id}-${n}.png`)) });
    const parts = forwardParts([five("a"), five("b"), message({ id: "c", text: "last" })], forwardWords);
    expect(parts).toHaveLength(2);
    expect(parts[0].attachments).toHaveLength(5);
    expect(parts[1].attachments).toHaveLength(5);
    for (const part of parts) expect(part.attachments.length).toBeLessThanOrEqual(MAX_FILES_PER_MESSAGE);
    expect(parts[0].text).toContain("batch a");
    expect(parts[0].text).not.toContain("batch b");
    expect(parts[1].text.startsWith("Forwarded from the chat with Momo, part 2 of 2")).toBe(true);
    expect(parts[1].text).toContain("batch b");
    expect(parts[1].text).toContain("last");
  });

  it("names a file that is not on this computer but does not try to send it", () => {
    const parts = forwardParts([message({ id: "1", attachments: [file("far.pdf", "")] })], forwardWords);
    expect(parts[0].attachments).toEqual([]);
    expect(parts[0].text).toContain("Files: far.pdf (not on this computer)");
  });
});

describe("handing a forward to its chat", () => {
  it("gives it to the chat it is for, once", () => {
    const parts = [{ text: "hi", attachments: [] }];
    handForward({ peko: "bob", runtimeId: "local", parts });
    expect(takeForward("alice", "local")).toBeNull();
    expect(takeForward("bob", "hub:x")).toBeNull();
    expect(takeForward("bob", "local")).toBe(parts);
    expect(takeForward("bob", "local")).toBeNull();
  });
});

describe("pekoHandle", () => {
  it("is the owner's handle and the peko's name, and nothing without an owner's handle", () => {
    expect(pekoHandle("maya", "alice")).toBe("maya/alice");
    expect(pekoHandle(null, "alice")).toBeNull();
    expect(pekoHandle(undefined, "alice")).toBeNull();
  });
});

describe("ForwardModal", () => {
  const picked = [
    message({ id: "1", text: "Here is the plan." }),
    message({
      id: "2",
      sender: "principal:alice",
      name: "alice",
      handle: "maya/alice",
      attachments: [file("chart.png")],
    }),
  ];
  const from = {
    key: conversationKey({ kind: "peko", peko: "alice", runtimeId: "local" }),
    label: "alice",
  };
  const show = (ui: ReactElement) =>
    render(
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        {ui}
      </QueryClientProvider>,
    );
  const destinations = () =>
    within(screen.getByTestId("forward-destinations"))
      .getAllByRole("checkbox")
      .map((r) => r.textContent);

  beforeEach(() => {
    principalsState.data = [
      { name: "alice", description: "The one you are in" },
      { name: "bob", description: "Keeps the books" },
    ];
    remotesState.data = [
      { principalName: "cara", displayName: "Cara", runtimeId: "hub:studio", runtimeName: "Studio" },
    ];
    groupsState.data = [];
    for (const k of Object.keys(groupInfo)) delete groupInfo[k];
    peopleState.joined = [];
    peopleState.dms = [];
    channelPostMock.mockReset();
    channelPostMock.mockResolvedValue("task");
    pekoSendMock.mockReset();
    pekoSendMock.mockResolvedValue({ content: "" });
    navigateMock.mockReset();
    takeForward("cara", "hub:studio");
  });

  it("shows what is being forwarded: each message's sender, time, text and files", () => {
    show(<ForwardModal open messages={picked} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    const review = within(screen.getByTestId("forward-review"));
    expect(review.getAllByRole("listitem")).toHaveLength(2);
    expect(review.getByText("Maya (@maya)")).toBeInTheDocument();
    expect(review.getByText("alice (@maya/alice)")).toBeInTheDocument();
    expect(review.getAllByText(sentAt("2026-12-01T09:05:07Z"))).toHaveLength(2);
    expect(review.getByText("Here is the plan.")).toBeInTheDocument();
    expect(review.getByText("chart.png")).toBeInTheDocument();
  });

  it("offers every other peko's chat, and not the one the messages are in", () => {
    show(<ForwardModal open messages={picked} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    expect(destinations()).toEqual(["bobKeeps the books", "Cara· on Studio"]);
  });

  it("offers the groups you are in and the people you talk with, each under its heading", async () => {
    groupsState.data = [
      { channelId: "chan_crew", runtimeId: "local", memberPrincipals: ["alice"] },
      { channelId: "chan_gone", runtimeId: "local", memberPrincipals: ["alice"] },
    ];
    groupInfo.chan_crew = { name: "Launch crew" };
    groupInfo.chan_gone = { name: "Old plans", left: true };
    groupInfo.chan_far = { name: "Book club" };
    // A group joined from another computer, and a person you have a DM with.
    peopleState.joined = [{ channelId: "chan_far" }];
    peopleState.dms = [
      { channelId: "dm_rin", peer: "user:hub:42", account: "42", name: "Rin", waiting: false },
    ];
    show(<ForwardModal open messages={picked} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);

    expect(await screen.findByRole("checkbox", { name: "Book club" })).toBeInTheDocument();
    expect(await screen.findByRole("checkbox", { name: "Rin" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("checkbox", { name: "Launch crew" })).toBeInTheDocument());
    // A group you left is not a place to send to.
    await waitFor(() => expect(screen.queryByRole("checkbox", { name: "Old plans" })).toBeNull());
    expect(within(screen.getByTestId("forward-section-pekos")).getAllByRole("checkbox")).toHaveLength(2);
    expect(within(screen.getByTestId("forward-section-groups")).getAllByRole("checkbox")).toHaveLength(2);
    expect(within(screen.getByTestId("forward-section-people")).getAllByRole("checkbox")).toHaveLength(1);
  });

  it("sends nothing until a chat is chosen and confirmed, then hands a peko's chat the messages", async () => {
    const onForwarded = vi.fn();
    show(<ForwardModal open messages={picked} from={from} onForwarded={onForwarded} onCancel={vi.fn()} />);
    const confirm = screen.getByTestId("forward-confirm");
    expect(confirm).toBeDisabled();
    fireEvent.click(confirm);
    expect(navigateMock).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("checkbox", { name: /Cara/ }));
    // Choosing is not sending: the button now names the chat.
    expect(navigateMock).not.toHaveBeenCalled();
    expect(confirm).toHaveTextContent("Forward to Cara");
    fireEvent.click(confirm);

    await waitFor(() => expect(onForwarded).toHaveBeenCalledTimes(1));
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName",
      params: { pekoName: "cara" },
      search: { runtimeId: "hub:studio" },
    });
    // A peko's chat sends them itself as it opens.
    expect(channelPostMock).not.toHaveBeenCalled();
    const parts = takeForward("cara", "hub:studio")!;
    expect(parts).toHaveLength(1);
    expect(parts[0].text).toContain("Forwarded from the chat with alice");
    expect(parts[0].text).toContain("Here is the plan.");
    expect(parts[0].attachments).toEqual(["C:\\peko\\attachments\\chart.png"]);
  });

  it("posts the messages to a group as you, with their files, then opens it", async () => {
    groupsState.data = [{ channelId: "chan_crew", runtimeId: "local", memberPrincipals: ["alice"] }];
    groupInfo.chan_crew = { name: "Launch crew" };
    const many = [
      message({ id: "1", text: "First half.", attachments: [1, 2, 3, 4, 5].map((n) => file(`a${n}.png`)) }),
      message({ id: "2", attachments: [1, 2, 3, 4].map((n) => file(`b${n}.png`)) }),
    ];
    const onForwarded = vi.fn();
    show(<ForwardModal open messages={many} from={from} onForwarded={onForwarded} onCancel={vi.fn()} />);
    fireEvent.click(await screen.findByRole("checkbox", { name: "Launch crew" }));
    expect(channelPostMock).not.toHaveBeenCalled();
    // A line of your own goes first, above what is forwarded.
    fireEvent.change(screen.getByRole("textbox", { name: "Add a message (optional)" }), {
      target: { value: " look at these " },
    });
    fireEvent.click(screen.getByTestId("forward-confirm"));

    await waitFor(() => expect(onForwarded).toHaveBeenCalledTimes(1));
    expect(channelPostMock.mock.calls[0][2]).toMatch(/^look at these\n\nForwarded from the chat with alice/);
    expect(channelPostMock.mock.calls[1][2]).not.toContain("look at these");
    // More files than one post carries: two posts, in order.
    expect(channelPostMock).toHaveBeenCalledTimes(2);
    const [channel, sender, text, parent, runtime, files] = channelPostMock.mock.calls[0];
    expect([channel, sender, parent, runtime]).toEqual(["chan_crew", null, null, "local"]);
    expect(text).toContain("Forwarded from the chat with alice");
    expect(text).toContain("First half.");
    expect(files).toHaveLength(5);
    expect(channelPostMock.mock.calls[1][5]).toHaveLength(4);
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/channels/$channelId",
      params: { channelId: "chan_crew" },
      search: { runtimeId: "local" },
    });
  });

  it("forwards to a person's DM, and says so when a post does not go out", async () => {
    peopleState.dms = [
      { channelId: "dm_rin", peer: "user:hub:42", account: "42", name: "Rin", waiting: false },
    ];
    channelPostMock.mockRejectedValue(new Error("file too large"));
    const onForwarded = vi.fn();
    show(<ForwardModal open messages={picked} from={from} onForwarded={onForwarded} onCancel={vi.fn()} />);
    fireEvent.click(await screen.findByRole("checkbox", { name: "Rin" }));
    fireEvent.click(screen.getByTestId("forward-confirm"));

    expect(await screen.findByTestId("forward-error")).toHaveTextContent(
      "Couldn't forward to Rin: file too large",
    );
    expect(channelPostMock.mock.calls[0][0]).toBe("dm_rin");
    // The dialog stays, for another try or another chat.
    expect(onForwarded).not.toHaveBeenCalled();
    expect(navigateMock).not.toHaveBeenCalled();

    channelPostMock.mockResolvedValue("task");
    fireEvent.click(screen.getByTestId("forward-confirm"));
    await waitFor(() => expect(onForwarded).toHaveBeenCalledTimes(1));
    // A person's chat opens with the chats, not as a group.
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/people/$channelId",
      params: { channelId: "dm_rin" },
      search: { runtimeId: "local" },
    });
  });

  it("forwards to several chats at once without opening any, and says where it went", async () => {
    groupsState.data = [{ channelId: "chan_crew", runtimeId: "local", memberPrincipals: ["alice"] }];
    groupInfo.chan_crew = { name: "Launch crew" };
    const onForwarded = vi.fn();
    show(<ForwardModal open messages={picked} from={from} onForwarded={onForwarded} onCancel={vi.fn()} />);
    fireEvent.click(await screen.findByRole("checkbox", { name: "Launch crew" }));
    fireEvent.click(screen.getByRole("checkbox", { name: /bob/ }));
    expect(screen.getByRole("checkbox", { name: /bob/ })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByTestId("forward-confirm")).toHaveTextContent("Forward to 2 chats");
    // A second click lets one go.
    fireEvent.click(screen.getByRole("checkbox", { name: /Cara/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Cara/ }));
    expect(screen.getByTestId("forward-confirm")).toHaveTextContent("Forward to 2 chats");
    fireEvent.click(screen.getByTestId("forward-confirm"));

    // In the order chosen; you stay where you are.
    await waitFor(() => expect(onForwarded).toHaveBeenCalledWith(["Launch crew", "bob"]));
    expect(channelPostMock.mock.calls[0][0]).toBe("chan_crew");
    // The peko is sent it from here: its chat does not open to send it.
    const [name, text, , , runtime, model, files] = pekoSendMock.mock.calls[0];
    expect([name, runtime, model]).toEqual(["bob", "local", undefined]);
    expect(text).toContain("Forwarded from the chat with alice");
    expect(files).toEqual(["C:\\peko\\attachments\\chart.png"]);
    expect(takeForward("bob", "local")).toBeNull();
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("keeps only the chats a forward did not reach, and takes no more than five", async () => {
    groupsState.data = [{ channelId: "chan_crew", runtimeId: "local", memberPrincipals: ["alice"] }];
    groupInfo.chan_crew = { name: "Launch crew" };
    pekoSendMock.mockRejectedValue(new Error("no model"));
    const onForwarded = vi.fn();
    show(<ForwardModal open messages={picked} from={from} onForwarded={onForwarded} onCancel={vi.fn()} />);
    fireEvent.click(await screen.findByRole("checkbox", { name: "Launch crew" }));
    fireEvent.click(screen.getByRole("checkbox", { name: /bob/ }));
    fireEvent.click(screen.getByTestId("forward-confirm"));
    expect(await screen.findByTestId("forward-error")).toHaveTextContent("Couldn't forward to bob: no model");
    // The group got it; only bob is still chosen, to try again.
    expect(channelPostMock).toHaveBeenCalledTimes(1);
    expect(onForwarded).not.toHaveBeenCalled();
    expect(screen.getByRole("checkbox", { name: "Launch crew" })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("checkbox", { name: /bob/ })).toHaveAttribute("aria-checked", "true");
    cleanup();

    principalsState.data = ["alice", "b1", "b2", "b3", "b4", "b5", "b6"].map((name) => ({ name }));
    remotesState.data = [];
    show(<ForwardModal open messages={picked} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    for (const n of ["b1", "b2", "b3", "b4", "b5"]) fireEvent.click(screen.getByRole("checkbox", { name: n }));
    expect(screen.getByTestId("forward-limit")).toHaveTextContent("5 chats at most");
    expect(screen.getByRole("checkbox", { name: "b6" })).toBeDisabled();
    expect(screen.getByTestId("forward-confirm")).toHaveTextContent("Forward to 5 chats");
  });

  it("forwards out of a group: it is named as one, and is not offered to itself", async () => {
    groupsState.data = [{ channelId: "chan_crew", runtimeId: "local", memberPrincipals: ["alice"] }];
    groupInfo.chan_crew = { name: "Launch crew" };
    const group = {
      key: conversationKey({ kind: "channel", channelId: "chan_crew" }),
      label: "Launch crew",
      group: true,
    };
    show(<ForwardModal open messages={picked} from={group} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    // Every peko's chat is another chat now, the one named alice too.
    expect(destinations()).toEqual(["aliceThe one you are in", "bobKeeps the books", "Cara· on Studio"]);
    fireEvent.click(screen.getByRole("checkbox", { name: /bob/ }));
    fireEvent.click(screen.getByTestId("forward-confirm"));
    await waitFor(() => expect(navigateMock).toHaveBeenCalledTimes(1));
    expect(takeForward("bob", "local")![0].text).toContain("Forwarded from the group Launch crew");
    expect(screen.queryByRole("checkbox", { name: "Launch crew" })).toBeNull();
  });

  it("says when a file can't be sent on, and when the files need more than one message", () => {
    const many = [
      message({ id: "1", attachments: [1, 2, 3, 4, 5].map((n) => file(`a${n}.png`)) }),
      message({ id: "2", attachments: [...[1, 2, 3, 4].map((n) => file(`b${n}.png`)), file("far.pdf", "")] }),
    ];
    show(<ForwardModal open messages={many} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    expect(screen.getByTestId("forward-missing")).toHaveTextContent("1");
    expect(screen.getByTestId("forward-parts")).toHaveTextContent("these go as 2 messages");
  });

  it("filters the chats by what you type", () => {
    show(<ForwardModal open messages={picked} from={from} onForwarded={vi.fn()} onCancel={vi.fn()} />);
    fireEvent.change(screen.getByRole("textbox", { name: "Search chats" }), { target: { value: "car" } });
    expect(screen.getAllByRole("checkbox")).toHaveLength(1);
    fireEvent.change(screen.getByRole("textbox", { name: "Search chats" }), { target: { value: "zzz" } });
    expect(screen.getByText("No chat matches")).toBeInTheDocument();
  });
});
