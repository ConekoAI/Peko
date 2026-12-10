// Page sends (runtime ADR-149): a marked button in a page a peko answered
// with sends its text as the reader's message, and only text the app's
// own strip was already showing.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

vi.mock("../lib/api", () => ({
  attachmentPreview: vi.fn(),
  attachmentPendingPreview: vi.fn(),
  attachmentOpen: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string, protocol = "asset") => `${protocol}://localhost${path}`,
}));
vi.mock("../components/PersonFace", () => ({ PersonFaceButton: () => null, PersonFace: () => null }));
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => ({ data: [{ name: "alice", localId: "prin_alice", runtimeId: "local" }] }),
}));
vi.mock("../hooks/useChannels", () => ({ useChannelInfo: () => ({ data: undefined }) }));

import { MessageAttachments } from "../components/chat/Attachments";
import ChannelEventRow from "../components/ChannelEventRow";
import {
  PAGE_SEND_GAP_MS,
  PAGE_SEND_MAX,
  PAGE_SEND_SHOWN_MS,
  PageSendContext,
  pageSendAllowed,
  pageSendText,
} from "../components/chat/pageSend";

const PAGE = [{ name: "plans.html", path: "/p/attachments/plans.html", mime: "text/html", size: 900 }];

let now = 1_000_000;
beforeEach(() => {
  now = 1_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => now);
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

/** Load the page's frame as the webview would, and return the port the page's gate is handed. */
function load(frame: HTMLIFrameElement): MessagePort | null {
  let handed: MessagePort | null = null;
  const post = vi.fn((message: unknown, _origin: string, transfer?: Transferable[]) => {
    expect(message).toBe("peko-page-port");
    handed = (transfer?.[0] as MessagePort) ?? null;
  });
  Object.defineProperty(frame, "contentWindow", { configurable: true, value: { postMessage: post } });
  fireEvent.load(frame);
  return handed;
}

/** What the gate says over its port, once the app has heard it. */
async function say(port: MessagePort, message: unknown) {
  await act(async () => {
    port.postMessage(message);
    await new Promise((done) => setTimeout(done, 15));
  });
}

function focus(frame: HTMLIFrameElement | null) {
  vi.spyOn(document, "activeElement", "get").mockReturnValue(frame ?? document.body);
}

describe("page sends", () => {
  it("accepts only a trimmed text of 1 to 500 characters", () => {
    expect(pageSendText("  Go with plan B ")).toBe("Go with plan B");
    expect(pageSendText("")).toBeNull();
    expect(pageSendText("   ")).toBeNull();
    expect(pageSendText("x".repeat(PAGE_SEND_MAX))).toHaveLength(PAGE_SEND_MAX);
    expect(pageSendText("x".repeat(PAGE_SEND_MAX + 1))).toBeNull();
    expect(pageSendText(42)).toBeNull();
    expect(pageSendText({ text: "hi" })).toBeNull();
  });

  it("allows a send only of what was shown for a moment, from the focused frame, not right after another", () => {
    const state = { text: "Refresh", since: 1000, sent: 0 };
    const ready = 1000 + PAGE_SEND_SHOWN_MS;
    expect(pageSendAllowed(state, "Refresh", ready, true)).toBe(true);
    expect(pageSendAllowed(state, "Refresh", ready - 1, true)).toBe(false);
    expect(pageSendAllowed(state, "Delete it all", ready, true)).toBe(false);
    expect(pageSendAllowed(state, null, ready, true)).toBe(false);
    expect(pageSendAllowed(state, "Refresh", ready, false)).toBe(false);
    expect(pageSendAllowed({ ...state, sent: ready - PAGE_SEND_GAP_MS + 1 }, "Refresh", ready, true)).toBe(false);
    expect(pageSendAllowed({ ...state, text: null }, "Refresh", ready, true)).toBe(false);
  });

  it("hands a page no port where its reader can't reply", () => {
    render(<MessageAttachments attachments={PAGE} />);
    expect(load(screen.getByTestId("page-frame") as HTMLIFrameElement)).toBeNull();
    expect(screen.queryByTestId("page-send-strip")).toBeNull();
  });

  it("shows what a button sends, and sends it on a click only once it was shown", async () => {
    const send = vi.fn();
    render(
      <PageSendContext.Provider value={send}>
        <MessageAttachments attachments={PAGE} />
      </PageSendContext.Provider>,
    );
    const frame = screen.getByTestId("page-frame") as HTMLIFrameElement;
    const port = load(frame)!;
    expect(port).not.toBeNull();
    // No strip until the page says it has marked buttons.
    expect(screen.queryByTestId("page-send-strip")).toBeNull();
    await say(port, { kind: "marked" });
    expect(screen.getByTestId("page-send-strip")).toHaveTextContent(/point at a button/i);

    await say(port, { kind: "show", text: "Go with plan B" });
    expect(screen.getByTestId("page-send-strip")).toHaveTextContent("Click sends: Go with plan B");

    // A click before the reader could have seen it (a tap, or a page
    // that swapped the text as the pointer went down).
    focus(frame);
    now += PAGE_SEND_SHOWN_MS - 1;
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).not.toHaveBeenCalled();

    // Shown long enough, but the reader is not in the frame.
    now += 1;
    focus(null);
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).not.toHaveBeenCalled();

    // Not what the strip shows.
    focus(frame);
    await say(port, { kind: "send", text: "Delete the backups" });
    expect(send).not.toHaveBeenCalled();

    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).toHaveBeenCalledTimes(1);
    expect(send).toHaveBeenCalledWith("Go with plan B");

    // Not twice in a second.
    now += PAGE_SEND_GAP_MS - 1;
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).toHaveBeenCalledTimes(1);
    now += 1;
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).toHaveBeenCalledTimes(2);

    // The pointer left the button.
    await say(port, { kind: "show", text: null });
    expect(screen.getByTestId("page-send-strip")).toHaveTextContent(/point at a button/i);
    now += 5000;
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(send).toHaveBeenCalledTimes(2);
  });

  it("starts the wait again when the text changes, and never shows or sends an overlong one", async () => {
    const send = vi.fn();
    render(
      <PageSendContext.Provider value={send}>
        <MessageAttachments attachments={PAGE} />
      </PageSendContext.Provider>,
    );
    const frame = screen.getByTestId("page-frame") as HTMLIFrameElement;
    const port = load(frame)!;
    focus(frame);
    await say(port, { kind: "show", text: "Show details" });
    now += 5000;
    await say(port, { kind: "show", text: "Delete the backups" });
    await say(port, { kind: "send", text: "Delete the backups" });
    expect(send).not.toHaveBeenCalled();

    const long = "x".repeat(PAGE_SEND_MAX + 1);
    await say(port, { kind: "show", text: long });
    expect(screen.getByTestId("page-send-strip")).not.toHaveTextContent("xxx");
    now += 5000;
    await say(port, { kind: "send", text: long });
    await say(port, "send");
    await say(port, null);
    await say(port, { kind: "send" });
    expect(send).not.toHaveBeenCalled();
  });

  it("ignores a message a frame posts to the window: only the port is heard", async () => {
    const send = vi.fn();
    render(
      <PageSendContext.Provider value={send}>
        <MessageAttachments attachments={PAGE} />
      </PageSendContext.Provider>,
    );
    const frame = screen.getByTestId("page-frame") as HTMLIFrameElement;
    const port = load(frame)!;
    focus(frame);
    await say(port, { kind: "show", text: "Refresh" });
    now += 5000;
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", { data: { kind: "send", text: "Refresh" } }));
      await new Promise((done) => setTimeout(done, 15));
    });
    expect(send).not.toHaveBeenCalled();
  });

  it("gives a reloaded page a new port and forgets what the old one showed", async () => {
    const send = vi.fn();
    render(
      <PageSendContext.Provider value={send}>
        <MessageAttachments attachments={PAGE} />
      </PageSendContext.Provider>,
    );
    const frame = screen.getByTestId("page-frame") as HTMLIFrameElement;
    const first = load(frame)!;
    focus(frame);
    await say(first, { kind: "show", text: "Refresh" });
    now += 5000;
    let second: MessagePort | null = null;
    await act(async () => {
      second = load(frame);
    });
    expect(second).not.toBe(first);
    expect(screen.queryByTestId("page-send-strip")).toBeNull();
    // The old port is closed: nothing it says is heard.
    await say(first, { kind: "send", text: "Refresh" });
    expect(send).not.toHaveBeenCalled();
  });

  it("in a group, sends from a peko's page and not from a page a person attached", async () => {
    const onPageSend = vi.fn();
    const posted = (author: string) => ({
      kind: "posted" as const,
      channel: "group:tinytodo",
      author,
      parent: null,
      text: "Three plans:",
      at: "2026-12-10T10:00:00Z",
      msg_id: "msg_page",
      attachments: PAGE,
    });
    const { unmount } = render(
      <ChannelEventRow event={posted("principal:local:prin_alice")} onPageSend={onPageSend} />,
    );
    const frame = screen.getByTestId("page-frame") as HTMLIFrameElement;
    const port = load(frame)!;
    focus(frame);
    await say(port, { kind: "show", text: "Go with plan B" });
    now += PAGE_SEND_SHOWN_MS;
    await say(port, { kind: "send", text: "Go with plan B" });
    expect(onPageSend).toHaveBeenCalledWith("Go with plan B");
    unmount();

    render(<ChannelEventRow event={posted("user:hub:7777")} onPageSend={onPageSend} />);
    expect(load(screen.getByTestId("page-frame") as HTMLIFrameElement)).toBeNull();
  });
});
