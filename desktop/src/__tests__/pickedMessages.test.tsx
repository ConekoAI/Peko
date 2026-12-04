// Messages picked in a chat: what an export holds, what a forward sends,
// and the dialog that confirms where a forward goes (issue #817).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, within } from "@testing-library/react";

const principalsState: { data: unknown } = { data: [] };
const remotesState: { data: unknown } = { data: [] };
vi.mock("../hooks/usePrincipals", () => ({ usePrincipals: () => principalsState }));
vi.mock("../hooks/useRemotePrincipals", () => ({ useRemotePrincipals: () => remotesState }));

import ForwardModal from "../components/chat/ForwardModal";
import {
  MAX_FILES_PER_MESSAGE,
  buildExport,
  exportFileName,
  forwardParts,
  handForward,
  inChatOrder,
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

describe("ForwardModal", () => {
  const picked = [
    message({ id: "1", text: "Here is the plan." }),
    message({ id: "2", sender: "principal:alice", name: "alice", handle: null, attachments: [file("chart.png")] }),
  ];
  const from = { peko: "alice", runtimeId: "local", label: "alice" };

  beforeEach(() => {
    principalsState.data = [
      { name: "alice", description: "The one you are in" },
      { name: "bob", description: "Keeps the books" },
    ];
    remotesState.data = [
      { principalName: "cara", displayName: "Cara", runtimeId: "hub:studio", runtimeName: "Studio" },
    ];
  });

  it("shows what is being forwarded: each message's sender, time, text and files", () => {
    render(<ForwardModal open messages={picked} from={from} onForward={vi.fn()} onCancel={vi.fn()} />);
    const review = within(screen.getByTestId("forward-review"));
    expect(review.getAllByRole("listitem")).toHaveLength(2);
    expect(review.getByText("Maya (@maya)")).toBeInTheDocument();
    expect(review.getAllByText(sentAt("2026-12-01T09:05:07Z"))).toHaveLength(2);
    expect(review.getByText("Here is the plan.")).toBeInTheDocument();
    expect(review.getByText("chart.png")).toBeInTheDocument();
  });

  it("offers every other peko's chat, and not the one the messages are in", () => {
    render(<ForwardModal open messages={picked} from={from} onForward={vi.fn()} onCancel={vi.fn()} />);
    const names = within(screen.getByTestId("forward-destinations"))
      .getAllByRole("radio")
      .map((r) => r.textContent);
    expect(names).toEqual(["bobKeeps the books", "Cara· on Studio"]);
  });

  it("sends nothing until a chat is chosen and confirmed", () => {
    const onForward = vi.fn();
    render(<ForwardModal open messages={picked} from={from} onForward={onForward} onCancel={vi.fn()} />);
    const confirm = screen.getByTestId("forward-confirm");
    expect(confirm).toBeDisabled();
    fireEvent.click(confirm);
    expect(onForward).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("radio", { name: /Cara/ }));
    // Choosing is not sending: the button now names the chat.
    expect(onForward).not.toHaveBeenCalled();
    expect(confirm).toHaveTextContent("Forward to Cara");
    fireEvent.click(confirm);

    expect(onForward).toHaveBeenCalledTimes(1);
    const [to, parts] = onForward.mock.calls[0];
    expect(to).toMatchObject({ peko: "cara", runtimeId: "hub:studio" });
    expect(parts).toHaveLength(1);
    expect(parts[0].text).toContain("Forwarded from the chat with alice");
    expect(parts[0].text).toContain("Here is the plan.");
    expect(parts[0].attachments).toEqual(["C:\\peko\\attachments\\chart.png"]);
  });

  it("says when a file can't be sent on, and when the files need more than one message", () => {
    const many = [
      message({ id: "1", attachments: [1, 2, 3, 4, 5].map((n) => file(`a${n}.png`)) }),
      message({ id: "2", attachments: [...[1, 2, 3, 4].map((n) => file(`b${n}.png`)), file("far.pdf", "")] }),
    ];
    render(<ForwardModal open messages={many} from={from} onForward={vi.fn()} onCancel={vi.fn()} />);
    expect(screen.getByTestId("forward-missing")).toHaveTextContent("1");
    expect(screen.getByTestId("forward-parts")).toHaveTextContent("these go as 2 messages");
  });

  it("filters the chats by what you type", () => {
    render(<ForwardModal open messages={picked} from={from} onForward={vi.fn()} onCancel={vi.fn()} />);
    fireEvent.change(screen.getByRole("textbox", { name: "Search pekos" }), { target: { value: "car" } });
    expect(screen.getAllByRole("radio")).toHaveLength(1);
    fireEvent.change(screen.getByRole("textbox", { name: "Search pekos" }), { target: { value: "zzz" } });
    expect(screen.getByText("No peko matches")).toBeInTheDocument();
  });
});
