// The search field in a chat's header: messages of the chat on screen.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const channelSearchMock = vi.fn();
vi.mock("../lib/api", () => ({
  channelSearch: (...args: unknown[]) => channelSearchMock(...args),
}));

import ConversationFiles from "../components/chat/ConversationFiles";
import ChatSearch, { type SearchMessage } from "../components/chat/ChatSearch";
import { useMessageJump } from "../lib/messageJump";

function renderSearch(props: Partial<React.ComponentProps<typeof ChatSearch>> = {}) {
  const onJump = vi.fn();
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={qc}>
      <ChatSearch
        name="launch-plan"
        channelId="chan_launch"
        nameOf={(author) => (author === "user:local" ? "Mira" : "aria")}
        onJump={onJump}
        {...props}
      />
    </QueryClientProvider>,
  );
  return { onJump, field: screen.getByRole("searchbox", { name: "Search launch-plan" }) };
}

const posted = (msg_id: string, author: string, text: string, at: string) => ({
  kind: "posted" as const,
  channel: "chan_launch",
  author,
  parent: null,
  text,
  at,
  msg_id,
});

describe("ChatSearch", () => {
  beforeEach(() => {
    channelSearchMock.mockReset();
  });

  it("focuses with Ctrl+F and selects the second result by keyboard", async () => {
    const { field, onJump } = renderSearch({ channelId: undefined, loaded: [
      { msgId: "a", author: "Mira", text: "Budget draft" },
      { msgId: "b", author: "aria", text: "Budget review" },
    ] });
    fireEvent.keyDown(document, { key: "f", ctrlKey: true });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "budget" } });
    const options = await screen.findAllByRole("option");
    fireEvent.keyDown(field, { key: "ArrowDown" });
    fireEvent.keyDown(field, { key: "ArrowDown" });
    expect(field).toHaveAttribute("aria-activedescendant", options[1].id);
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onJump).toHaveBeenCalledWith("b");
  });

  it("asks the engine for the conversation's matches, newest first, and goes to the one chosen", async () => {
    channelSearchMock.mockResolvedValue([
      posted("m1", "user:local", "The Checklist is nearly sorted", "2026-12-01T10:00:00Z"),
      posted("m2", "principal:local:aria", "I own the checklist draft", "2026-12-02T10:00:00Z"),
      // A reaction is not a message.
      { ...posted("m3", "user:local", "checklist", "2026-12-03T10:00:00Z"), react: { to: "m2", emoji: "👍" } },
    ]);
    const { onJump, field } = renderSearch();
    fireEvent.focus(field);
    fireEvent.change(field, { target: { value: "checklist" } });
    const options = await screen.findAllByRole("option");
    expect(channelSearchMock).toHaveBeenCalledWith("chan_launch", "checklist", undefined, 50);
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveTextContent("aria");
    expect(options[1]).toHaveTextContent("Mira");
    // The match is marked as it was written.
    expect(options[1].querySelector("mark")).toHaveTextContent("Checklist");

    fireEvent.click(options[0]);
    expect(onJump).toHaveBeenCalledWith("m2");
    expect(screen.queryByTestId("chat-search-results")).toBeNull();
  });

  it("says when nothing matches, and asks nothing for a single letter", async () => {
    channelSearchMock.mockResolvedValue([]);
    const { field } = renderSearch();
    fireEvent.change(field, { target: { value: "x" } });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 300));
    });
    expect(channelSearchMock).not.toHaveBeenCalled();
    expect(screen.queryByTestId("chat-search-results")).toBeNull();
    fireEvent.change(field, { target: { value: "xyz" } });
    expect(await screen.findByText("No messages found")).toBeInTheDocument();
  });

  it("searches what is loaded when the conversation is not on this computer", async () => {
    const loaded: SearchMessage[] = [
      { msgId: "a", author: "user:local", text: "hello there", at: "2026-12-01T10:00:00Z" },
      { msgId: "b", author: "principal:hub:x", text: "Hello back", at: "2026-12-01T10:01:00Z" },
      { msgId: "c", author: "user:local", text: "bye", at: "2026-12-01T10:02:00Z" },
    ];
    const { field } = renderSearch({ channelId: undefined, loaded });
    fireEvent.change(field, { target: { value: "hello" } });
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(2));
    expect(channelSearchMock).not.toHaveBeenCalled();
  });

  it("clears with its button", async () => {
    channelSearchMock.mockResolvedValue([]);
    const { field } = renderSearch();
    fireEvent.change(field, { target: { value: "abc" } });
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(field).toHaveValue("");
  });
});

describe("useMessageJump", () => {
  function Jumper({ canLoad, load }: { canLoad: boolean; load: () => Promise<void> }) {
    const jump = useMessageJump(canLoad, load);
    return (
      <button type="button" onClick={() => void jump("old").then((ok) => (document.title = String(ok)))}>
        go
      </button>
    );
  }

  it("loads earlier messages until the one asked for is on screen", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    let pages = 0;
    const load = vi.fn(async () => {
      pages += 1;
      if (pages === 2) host.innerHTML = '<div data-msg-id="old"></div>';
    });
    render(<Jumper canLoad load={load} />);
    fireEvent.click(screen.getByText("go"));
    await waitFor(() => expect(document.title).toBe("true"));
    expect(load).toHaveBeenCalledTimes(2);
    host.remove();
  });

  it("gives up when there is nothing earlier to load", async () => {
    const load = vi.fn(async () => {});
    render(<Jumper canLoad={false} load={load} />);
    fireEvent.click(screen.getByText("go"));
    await waitFor(() => expect(document.title).toBe("false"));
    expect(load).not.toHaveBeenCalled();
  });
});

it("filters recent files, skips unsent posts and jumps back to the original message", () => {
  const onJump = vi.fn();
  render(<ConversationFiles onJump={onJump} messages={[
    { msgId: "a", attachments: [{ name: "Draft.pdf" }] },
    { msgId: "b", attachments: [{ name: "Notes.txt" }] },
    { attachments: [{ name: "Pending.pdf" }] },
  ]} />);
  const button = screen.getByRole("button", { name: "Recent files" });
  fireEvent.click(button);
  expect(screen.queryByText("Pending.pdf")).toBeNull();
  const input = screen.getByRole("textbox");
  fireEvent.change(input, { target: { value: "PDF" } });
  expect(screen.queryByText("Notes.txt")).toBeNull();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(onJump).toHaveBeenCalledWith("a");
  expect(button).toHaveFocus();
  expect(button).toHaveAttribute("aria-expanded", "false");
});
