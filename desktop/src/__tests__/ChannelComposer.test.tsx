// src/__tests__/ChannelComposer.test.tsx
//
// PR-2a / feature/desktop-channels: render the post composer. Validates:
//   • empty state with disabled send button
//   • Enter submits the trimmed text via useChannelPost; Shift+Enter adds a line
//   • mutation error surfaces as an inline error chip with the message
//   • successful submit clears the textarea
//   • disabled-while-pending keeps the spinner visible
//
// Pattern follows `ModelGalleryCard.test.tsx` (render + QueryClient) and
// `useChannelEvents.test.tsx` (vi.mock the api module).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const channelPostMock = vi.fn();
const pickAttachmentsMock = vi.fn();

// Scheduled messages have tests of their own (composerExtras.test.tsx).
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
const channelTypingMock = vi.fn(async (..._args: unknown[]) => true);
const typingNow: { rows: { channel: string; actor: string; started: string }[] } = { rows: [] };
vi.mock("../lib/api", () => ({
  channelPost: (...args: unknown[]) => channelPostMock(...args),
  channelTyping: (...args: unknown[]) => channelTypingMock(...args),
  typingSettings: async () => ({ account: "user:hub:you", enabled: true }),
  activity: async () => ({ answering: [], typing: typingNow.rows }),
  pickAttachments: () => pickAttachmentsMock(),
  attachmentStage: async (file: File) => `C:\\staged\\${file.name}`,
  channelInfo: async () => ({
    channelId: "chan_alpha",
    kind: "group",
    name: "Launch crew",
    members: ["user:local", "principal:prin_j", "principal:prin_n"],
    pekos: [
      { name: "juno", localId: "prin_j", wake: "mention" },
      { name: "nova", localId: "prin_n", wake: "mention" },
    ],
    // ada lives on another computer; she is mentioned the same way.
    people: [
      { address: "principal:local:prin_j", aliases: [], kind: "principal", name: "juno", you: false, here: true },
      { address: "principal:hub:b1ec", aliases: [], kind: "principal", name: "ada", you: false, here: false },
      { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false },
    ],
  }),
}));

// Names as the conversation shows them (its people directory).
vi.mock("../hooks/useChannelDirectory", () => ({
  useChannelDirectory: () => ({
    resolve: (actor: string) => ({
      label: ({ "user:hub:7777": "Gina", "principal:hub:b1ec": "ada" } as Record<string, string>)[actor] ?? actor,
      peko: null,
      isYou: false,
    }),
  }),
}));

import ChannelComposer from "../components/ChannelComposer";

function renderComposer(qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })) {
  return render(
    <QueryClientProvider client={qc}>
      <ChannelComposer channelId="chan_alpha" channelName="Launch crew" />
    </QueryClientProvider>,
  );
}

// Runtime ADR-161: you are shown typing while you write, and see who
// else is.
describe("ChannelComposer typing", () => {
  beforeEach(() => {
    channelPostMock.mockReset();
    channelTypingMock.mockClear();
  });

  it("says you are typing once you write, and stopped once it is sent", async () => {
    channelPostMock.mockResolvedValue("task_1");
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    // Nothing is said before the setting is known; the next edit starts.
    fireEvent.change(input, { target: { value: "h" } });
    await waitFor(() => {
      fireEvent.change(input, { target: { value: input.textContent === "h" ? "he" : "h" } });
      expect(channelTypingMock).toHaveBeenCalled();
    });
    const [channel, source, seq, typing] = channelTypingMock.mock.calls[0];
    expect([channel, typing]).toEqual(["chan_alpha", true]);
    expect(typeof source).toBe("string");
    expect(typeof seq).toBe("number");
    fireEvent.change(input, { target: { value: "hi" } });
    expect(channelTypingMock).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(channelTypingMock.mock.calls[channelTypingMock.mock.calls.length - 1]?.[3]).toBe(false));
  });

  it("names who else is typing above the box", async () => {
    typingNow.rows = [
      { channel: "chan_alpha", actor: "user:hub:7777", started: "2026-12-20T10:00:00Z" },
      { channel: "chan_alpha", actor: "principal:hub:b1ec", started: "2026-12-20T10:00:01Z" },
      { channel: "chan_other", actor: "user:hub:9999", started: "2026-12-20T10:00:00Z" },
    ];
    try {
      renderComposer();
      await waitFor(() =>
        expect(screen.getByTestId("typing-line")).toHaveTextContent("Gina and ada are typing…"),
      );
    } finally {
      typingNow.rows = [];
    }
  });
});

describe("ChannelComposer", () => {
  beforeEach(() => {
    channelPostMock.mockReset();
  });

  it("renders the textarea with the channel id placeholder", () => {
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    expect(input).toBeInTheDocument();
    expect(input.tagName).toBe("TEXTAREA");
  });

  it("disables the send button when the textarea is empty", () => {
    renderComposer();
    const send = screen.getByTestId("channel-composer-send") as HTMLButtonElement;
    expect(send.disabled).toBe(true);
  });

  it("disables the send button when the draft is whitespace-only", () => {
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.change(input, { target: { value: "   " } });
    const send = screen.getByTestId("channel-composer-send") as HTMLButtonElement;
    expect(send.disabled).toBe(true);
  });

  it("submits the trimmed text via channelPost on Enter", async () => {
    channelPostMock.mockResolvedValue("task_123");
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.change(input, { target: { value: "  hello world  " } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => {
      expect(channelPostMock).toHaveBeenCalledWith(
        "chan_alpha",
        null,
        "hello world",
        null,
        undefined,
        // No files, and no answers (runtime ADR-114) on a typed post.
        undefined,
        undefined,
        // Not a reply (runtime ADR-126).
        null,
      );
    });
  });

  it("adds a line on Shift+Enter instead of submitting", () => {
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.change(input, { target: { value: "hi" } });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(channelPostMock).not.toHaveBeenCalled();
  });

  it("clears the textarea after a successful submit", async () => {
    channelPostMock.mockResolvedValue("task_123");
    renderComposer();
    const input = screen.getByTestId("channel-composer-input") as HTMLTextAreaElement;
    fireEvent.change(input, { target: { value: "hi" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => {
      expect(input.value).toBe("");
    });
  });

  it("renders an inline error chip when the mutation rejects", async () => {
    channelPostMock.mockRejectedValue(new Error("daemon unreachable"));
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.change(input, { target: { value: "hi" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => {
      expect(screen.getByTestId("channel-composer-error")).toBeInTheDocument();
      expect(screen.getByText("daemon unreachable")).toBeInTheDocument();
    });
  });

  it("keeps the draft after a rejected submit so the user can retry", async () => {
    channelPostMock.mockRejectedValue(new Error("daemon unreachable"));
    renderComposer();
    const input = screen.getByTestId("channel-composer-input") as HTMLTextAreaElement;
    fireEvent.change(input, { target: { value: "hi" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => {
      expect(screen.getByTestId("channel-composer-error")).toBeInTheDocument();
    });
    expect(input.value).toBe("hi");
  });

  it("renders a distinct membership-gate notice when the runtime forbids the post", async () => {
    channelPostMock.mockRejectedValue("[forbidden] not a member of chan_alpha");
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.change(input, { target: { value: "hi" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => {
      expect(
        screen.getByTestId("channel-composer-forbidden"),
      ).toBeInTheDocument();
    });
    expect(
      screen.getByText(/You aren't in this group/i),
    ).toBeInTheDocument();
    // The generic error chip must NOT render for the forbidden case.
    expect(screen.queryByTestId("channel-composer-error")).toBeNull();
  });

  describe("@mentions", () => {
    async function typeInto(text: string) {
      const input = screen.getByTestId("channel-composer-input") as HTMLTextAreaElement;
      fireEvent.change(input, { target: { value: text, selectionStart: text.length } });
      input.setSelectionRange(text.length, text.length);
      fireEvent.select(input);
      return input;
    }

    it("lists the group's pekos after @ and inserts the one picked", async () => {
      renderComposer();
      const input = await typeInto("hey @");
      expect(await screen.findByRole("option", { name: "@juno" })).toBeInTheDocument();
      expect(screen.getByRole("option", { name: "@nova" })).toBeInTheDocument();
      expect(screen.getByRole("option", { name: "@ada" })).toBeInTheDocument();
      expect(screen.queryByRole("option", { name: "@Gina" })).toBeNull();
      await typeInto("hey @n");
      expect(screen.queryByRole("option", { name: "@juno" })).toBeNull();
      fireEvent.keyDown(input, { key: "Enter" });
      expect(input.value).toBe("hey @nova ");
      // Enter chose the mention; it did not send.
      expect(channelPostMock).not.toHaveBeenCalled();
    });

    // Runtime ADR-128: a post wakes only the peko it addresses.
    it("says when a draft addresses no peko in a group with several", async () => {
      renderComposer();
      await typeInto("hey @");
      await screen.findByRole("option", { name: "@juno" });
      await typeInto("what do we ship first?");
      expect(screen.getByTestId("channel-composer-no-mention")).toHaveTextContent(
        "No peko is mentioned, so none will answer.",
      );
      await typeInto("@nova what do we ship first?");
      expect(screen.queryByTestId("channel-composer-no-mention")).toBeNull();
      // A name inside another word is not a mention.
      await typeInto("@novas what do we ship first?");
      expect(screen.getByTestId("channel-composer-no-mention")).toBeInTheDocument();
      await typeInto("");
      expect(screen.queryByTestId("channel-composer-no-mention")).toBeNull();
    });

    it("closes on Escape so Enter sends again", async () => {
      channelPostMock.mockResolvedValue("task_1");
      renderComposer();
      const input = await typeInto("@j");
      await screen.findByRole("option", { name: "@juno" });
      fireEvent.keyDown(input, { key: "Escape" });
      expect(screen.queryByRole("listbox")).toBeNull();
      fireEvent.keyDown(input, { key: "Enter" });
      await waitFor(() => expect(channelPostMock).toHaveBeenCalled());
    });
  });

  it("checks spelling and grows with the text", () => {
    renderComposer();
    const input = screen.getByTestId("channel-composer-input") as HTMLTextAreaElement;
    expect(input).toHaveAttribute("spellcheck", "true");
    expect(input.rows).toBe(1);
  });

  it("focuses the text when you reply, and Escape cancels the reply", () => {
    const onReplyDone = vi.fn();
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <ChannelComposer
          channelId="chan_alpha"
          replying={{ msgId: "m1", author: "juno", text: "hi" }}
          onReplyDone={onReplyDone}
        />
      </QueryClientProvider>,
    );
    const input = screen.getByTestId("channel-composer-input");
    expect(document.activeElement).toBe(input);
    fireEvent.keyDown(input, { key: "Escape" });
    expect(onReplyDone).toHaveBeenCalledTimes(1);
  });

  it("keeps each group's draft apart", () => {
    localStorage.clear();
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const at = (channelId: string) => (
      <QueryClientProvider client={qc}>
        <ChannelComposer channelId={channelId} />
      </QueryClientProvider>
    );
    const { rerender } = render(at("chan_alpha"));
    const input = () => screen.getByTestId("channel-composer-input") as HTMLTextAreaElement;
    fireEvent.change(input(), { target: { value: "for alpha" } });
    rerender(at("chan_beta"));
    expect(input().value).toBe("");
    rerender(at("chan_alpha"));
    expect(input().value).toBe("for alpha");
    localStorage.clear();
  });

  // Runtime ADR-094: files go with a post in a group as they do in a chat.
  it("attaches files to a post, and sends a post that is only files", async () => {
    pickAttachmentsMock.mockResolvedValue(["C:\\docs\\report.pdf", "C:\\docs\\notes.txt"]);
    channelPostMock.mockResolvedValue("task-1");
    renderComposer();
    const send = screen.getByTestId("channel-composer-send") as HTMLButtonElement;
    expect(send.disabled).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Add to message" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Attach files" }));
    expect(await screen.findByText("report.pdf")).toBeInTheDocument();
    // One taken back before sending.
    fireEvent.click(screen.getByRole("button", { name: "Remove notes.txt" }));
    expect(screen.queryByText("notes.txt")).toBeNull();

    // No text: the files alone are a post.
    expect(send.disabled).toBe(false);
    fireEvent.click(send);
    await waitFor(() => expect(channelPostMock).toHaveBeenCalledTimes(1));
    const [channel, sender, text, , , files] = channelPostMock.mock.calls[0];
    expect([channel, sender, text]).toEqual(["chan_alpha", null, ""]);
    expect(files).toEqual(["C:\\docs\\report.pdf"]);
    // Sent: nothing is left waiting to go with the next post.
    await waitFor(() => expect(screen.queryByText("report.pdf")).toBeNull());
  });

  it("attaches a file pasted into the text", async () => {
    channelPostMock.mockResolvedValue("task-1");
    renderComposer();
    const input = screen.getByTestId("channel-composer-input");
    fireEvent.paste(input, {
      clipboardData: { files: [new File(["x"], "shot.txt", { type: "text/plain" })] },
    });
    expect(await screen.findByText("shot.txt")).toBeInTheDocument();
    fireEvent.change(input, { target: { value: "see this" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(channelPostMock).toHaveBeenCalledTimes(1));
    expect(channelPostMock.mock.calls[0][2]).toBe("see this");
    expect(channelPostMock.mock.calls[0][5]).toEqual(["C:\\staged\\shot.txt"]);
  });
});
