// src/__tests__/ChannelEventRow.test.tsx
//
// PR-2a / feature/desktop-channels: render one event row per variant.
// Extracted from ChannelView so the composer / reply / edit surfaces
// can reuse it. Validates:
//   • posted event renders the author + body
//   • created event renders the channel name + creator
//   • member_joined event renders the member name with runtime badge
//   • member_left event hides the runtime badge when showRuntimeBadge=false

import { describe, it, expect, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

// Pekos on this runtime: actors resolve to their names.
// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({ PersonFaceButton: () => null, PersonFace: () => null }));

vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => ({
    data: [
      { name: "alice", localId: "prin_alice", avatar: "🦊", runtimeId: "local" },
      { name: "bob", localId: "prin_bob", runtimeId: "local" },
    ],
  }),
}));

// The channel's roster names members on other computers.
const channelInfo: { data: unknown } = { data: undefined };
vi.mock("../hooks/useChannels", () => ({
  useChannelInfo: () => channelInfo,
}));

import ChannelEventRow from "../components/ChannelEventRow";

describe("ChannelEventRow", () => {
  // Runtime ADR-114: a card meant for another member is theirs to answer.
  it("shows a peko's question card, answerable only by whom it is for", () => {
    channelInfo.data = {
      people: [
        { address: "principal:hub:b1ec", aliases: [], kind: "principal", name: "ada", you: false, here: false },
        { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false },
        { address: "user:local:local", aliases: [], kind: "user", name: "Frank", you: true, here: true },
      ],
    };
    const posted = (forWho?: string) => ({
      kind: "posted" as const,
      channel: "group:tinytodo",
      author: "principal:hub:b1ec",
      parent: null,
      text: "Quick one:",
      at: "2026-11-21T10:00:00Z",
      msg_id: "msg_q",
      ask: { ...(forWho && { for: forWho }), questions: [{ text: "Ship it?", options: ["Yes", "Not yet"] }] },
    });
    const onAnswer = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(
      <ChannelEventRow event={posted("user:hub:7777")} card={{ open: true }} onAnswer={onAnswer} />,
    );
    expect(screen.getByTestId("question-card-for")).toHaveTextContent("For Gina");
    expect(screen.queryByTestId("question-card-send")).toBeNull();
    unmount();
    render(<ChannelEventRow event={posted("user:local:local")} card={{ open: true }} onAnswer={onAnswer} />);
    expect(screen.queryByTestId("question-card-for")).toBeNull();
    expect(screen.getByTestId("question-card-send")).toBeInTheDocument();
    channelInfo.data = undefined;
  });


  // Found live: a copy from another computer showed raw ids.
  it("names members on other computers and their address mentions", () => {
    channelInfo.data = {
      people: [
        { address: "principal:hub:b1ec", aliases: ["did:key:z6Mk"], kind: "principal", name: "ada", you: false, here: false },
        { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false },
        { address: "user:local:local", aliases: ["user:hub:6666"], kind: "user", name: "Frank", you: true, here: true },
      ],
      createdAt: "2026-11-06T14:36:56Z",
    };
    const { unmount } = render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "group:tinytodo",
          author: "user:hub:7777",
          parent: null,
          text: "@principal:hub:b1ec can you take it?",
          at: "2026-11-06T14:42:19Z",
        }}
      />,
    );
    expect(screen.getByText("Gina")).toBeInTheDocument();
    expect(screen.getByText("@ada can you take it?")).toBeInTheDocument();
    unmount();
    render(
      <ChannelEventRow
        event={{
          kind: "created",
          channel: "group:tinytodo",
          creator: "principal:hub:b1ec",
          name: "tinytodo",
          at: "2026-11-06T14:42:42Z",
        }}
      />,
    );
    const created = screen.getByTestId("channel-event-row-created");
    expect(created).toHaveTextContent("created by ada");
    expect(created).toHaveTextContent(new Date("2026-11-06T14:36:56Z").toLocaleString(undefined, {
      dateStyle: "medium", timeStyle: "short",
    }));
    channelInfo.data = undefined;
  });

  it("renders the posted event with the body text and author chip", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "chan_alpha",
          author: "principal:local:prin_alice",
          parent: null,
          text: "first message",
          at: "2026-08-06T12:00:00Z",
        }}
      />,
    );
    expect(screen.getByTestId("channel-event-row-posted")).toBeInTheDocument();
    // The peko's name and face, not its raw id (kept as a tooltip).
    expect(screen.getByText("alice")).toHaveAttribute("title", "peko:local:prin_alice");
    expect(screen.getByTestId("peko-avatar")).toHaveTextContent("🦊");
    expect(screen.getByText("first message")).toBeInTheDocument();
  });

  it("names the local user by their name and leaves unknown actors as their id", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "chan_alpha",
          author: "user:local",
          parent: null,
          text: "hi all",
          at: "2026-08-06T12:00:00Z",
        }}
      />,
    );
    expect(screen.getByText("maya")).toBeInTheDocument();
    render(
      <ChannelEventRow
        event={{
          kind: "member_joined",
          channel: "chan_alpha",
          member: "principal:hub:7f1c",
          at: "2026-08-06T12:00:00Z",
        }}
      />,
    );
    expect(screen.getByText("peko:hub:7f1c")).toBeInTheDocument();
  });

  it("renders the created event with the channel name + creator", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "created",
          channel: "chan_alpha",
          creator: "prin_alice",
          name: "team-chat",
          at: "2026-08-06T12:00:00Z",
        }}
      />,
    );
    expect(screen.getByTestId("channel-event-row-created")).toBeInTheDocument();
    expect(screen.getByText("team-chat")).toBeInTheDocument();
    expect(screen.getByText("alice")).toBeInTheDocument();
  });

  it("renders the member_joined event with a runtime badge by default", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "member_joined",
          channel: "chan_alpha",
          member: "prin_bob",
          at: "2026-08-06T12:01:00Z",
        }}
      />,
    );
    expect(
      screen.getByTestId("channel-event-row-member-joined"),
    ).toBeInTheDocument();
    expect(screen.getByText("bob")).toBeInTheDocument();
    expect(screen.getByTestId("runtime-badge-local")).toBeInTheDocument();
  });

  it("renders the member_left event without a runtime badge when suppressed", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "member_left",
          channel: "chan_alpha",
          member: "prin_bob",
          at: "2026-08-06T12:05:00Z",
        }}
        showRuntimeBadge={false}
      />,
    );
    expect(
      screen.getByTestId("channel-event-row-member-left"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("runtime-badge-local")).toBeNull();
  });

  // A post the runtime wrote in the peko's place is a line from Peko,
  // naming the peko whose computer wrote it (runtime ADR-158 D3).
  it("shows a notice as a line, not as the peko's message", () => {
    channelInfo.data = undefined;
    const notice = (code: string, text: string) => ({
      kind: "posted" as const,
      channel: "chan_x",
      author: "principal:local:prin_alice",
      parent: null,
      text,
      at: "2026-12-09T10:00:00Z",
      msg_id: "msg_n",
      notice: { code, args: {} },
    });
    const { unmount } = render(
      <ChannelEventRow
        event={notice("reply_withheld", "I can't share that here.")}
        onReply={vi.fn()}
        onReact={vi.fn()}
        onSelect={vi.fn()}
      />,
    );
    const line = screen.getByTestId("notice-line");
    expect(line).toHaveTextContent("A reply was withheld: the owner's rules don't allow it.");
    expect(screen.getByTestId("notice-from")).toHaveTextContent("alice");
    expect(line).not.toHaveTextContent("I can't share that here.");
    expect(screen.queryByTestId("channel-event-row-posted")).toBeNull();
    expect(screen.queryByTestId("channel-event-select")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    unmount();
    // A code the app has no words for shows the post's own text.
    render(<ChannelEventRow event={notice("something_new", "Peko says a new thing.")} />);
    expect(screen.getByTestId("notice-line")).toHaveTextContent("Peko says a new thing.");
  });

  // Runtime ADR-101: a board change is a compact line, not a message.
  it("shows a board change as a line naming its author", () => {
    channelInfo.data = { people: [] };
    render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "group:stats",
          author: "principal:prin_alice",
          parent: null,
          text: "board: alice took “run the tests”",
          at: "2026-11-09T10:00:00Z",
          board: { op: "claim", item: "msg_1" },
        }}
      />,
    );
    const row = screen.getByTestId("channel-event-row-board");
    expect(row).toHaveTextContent("alice took “run the tests”");
    expect(screen.queryByTestId("channel-event-row-posted")).toBeNull();
  });

  it("keeps the first word of freeform board updates", () => {
    channelInfo.data = { people: [] };
    render(
      <ChannelEventRow event={{
        kind: "posted", channel: "group:stats", author: "principal:prin_alice",
        parent: null, text: "Review complete.", at: "2026-11-09T10:00:00Z",
        board: { op: "claim", item: "msg_1" },
      }} />,
    );
    expect(screen.getByTestId("channel-event-row-board")).toHaveTextContent("alice · Review complete.");
  });

  // Runtime ADR-126: a reaction post is no row; a post shows its chips and
  // the message it replies to.
  it("draws no reaction post, and shows a post's reactions and quote", () => {
    channelInfo.data = undefined;
    const base = {
      kind: "posted" as const,
      channel: "group:x",
      author: "principal:local:prin_alice",
      parent: null,
      text: "the tests pass now",
      at: "2026-11-25T10:00:00Z",
      msg_id: "m2",
    };
    const { container, unmount } = render(
      <ChannelEventRow event={{ ...base, react: { to: "m1", emoji: "👍" } }} />,
    );
    expect(container).toBeEmptyDOMElement();
    unmount();
    render(
      <ChannelEventRow
        event={{ ...base, reply_to: "m1" }}
        reactions={[{ emoji: "🎉", by: ["principal:local:prin_bob"] }]}
        quote={{ author: "maya", text: "can you run the tests?" }}
        onReact={() => {}}
        onReply={() => {}}
      />,
    );
    expect(screen.getByTestId("reply-quote")).toHaveTextContent("maya");
    expect(screen.getByTestId("reply-quote")).toHaveTextContent("can you run the tests?");
    expect(screen.getByTestId("reaction-chip")).toHaveTextContent("🎉1");
    expect(screen.getByTestId("message-reply")).toBeInTheDocument();
  });

  it("says when the replied-to message isn't loaded", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "group:x",
          author: "user:local",
          parent: null,
          text: "yes",
          at: "2026-11-25T10:00:00Z",
          msg_id: "m3",
          reply_to: "gone",
        }}
        quote={null}
      />,
    );
    expect(screen.getByTestId("reply-quote")).toHaveTextContent(/isn't loaded/);
  });

  // Runtime ADR-094: a post's files show with it, in a group as in a chat.
  it("shows a post's files, a post that is only files too, and marks one that is not here", () => {
    render(
      <ChannelEventRow
        event={{
          kind: "posted",
          channel: "chan_alpha",
          author: "principal:prin_alice",
          parent: null,
          text: "",
          at: "2026-12-01T09:00:00Z",
          msg_id: "m1",
          attachments: [
            { name: "report.pdf", path: "C:\\peko\\files\\ab\\report.pdf", mime: "application/pdf", size: 2048 },
            { name: "far.zip", path: "", mime: "application/zip", size: 9 },
          ],
        }}
      />,
    );
    expect(screen.getByText("alice")).toBeInTheDocument();
    expect(screen.getByText("report.pdf")).toBeInTheDocument();
    expect(screen.getByText("far.zip").parentElement).toHaveTextContent("not received yet");
  });

  // Issue #817: a post is picked like a message in a peko's chat.
  it("offers Select on a post, and a checkbox on it while posts are picked", () => {
    const post = {
      kind: "posted" as const,
      channel: "chan_alpha",
      author: "principal:prin_alice",
      parent: null,
      text: "the plan",
      at: "2026-12-01T09:00:00Z",
      msg_id: "m1",
    };
    const onSelect = vi.fn();
    const { rerender } = render(<ChannelEventRow event={post} onSelect={onSelect} onReply={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Select" }));
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("checkbox")).toBeNull();

    // While picking: its own actions are away, and anywhere on it picks it.
    const onToggle = vi.fn();
    rerender(
      <ChannelEventRow
        event={post}
        onSelect={onSelect}
        onReply={vi.fn()}
        selecting
        selection={{ picked: true, onToggle }}
      />,
    );
    expect(screen.queryByRole("button", { name: "Select" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Reply" })).toBeNull();
    const box = screen.getByRole("checkbox", { name: "Select the message from alice" }) as HTMLInputElement;
    expect(box.checked).toBe(true);
    fireEvent.click(screen.getByText("the plan"));
    expect(onToggle).toHaveBeenCalledTimes(1);
  });
});
