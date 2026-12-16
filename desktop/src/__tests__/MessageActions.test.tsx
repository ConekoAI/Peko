// A message's actions: the quick bar's icons and the menu a right-click
// or "More" opens; the app-wide tooltip; and the webview's own menu,
// left only to text fields.

import { describe, it, expect, vi, beforeAll } from "vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";

import { useMessageActions, type MessageActionSet } from "../components/chat/MessageActions";
import { installContextMenuGuard } from "../lib/contextMenu";
import { installTooltips } from "../lib/tooltip";

function Row({ actions, off }: { actions: MessageActionSet; off?: boolean }) {
  const a = useMessageActions(actions, off);
  return (
    <div data-testid="row" onContextMenu={a.onContextMenu}>
      the message
      <input aria-label="answer" />
      {a.bar}
      {a.menu}
    </div>
  );
}

function all(): Required<MessageActionSet> {
  return {
    text: "the message",
    onRetry: vi.fn(),
    onReply: vi.fn(),
    onReact: vi.fn(),
    onForward: vi.fn(),
    onSelect: vi.fn(),
    onAsk: vi.fn(),
    askLabel: "Ask aria",
    onNote: vi.fn(),
  };
}

describe("a message's actions", () => {
  it("shows the quick bar as icons that name themselves, with More last", () => {
    const actions = all();
    render(<Row actions={actions} />);
    const bar = screen.getByTestId("message-quick-bar");
    const names = within(bar)
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label"));
    expect(names).toEqual([
      "React",
      "Reply",
      "Forward",
      "Select",
      "Ask aria",
      "Add a note",
      "Copy",
      "Retry",
      "More",
    ]);
    // Icons only: the name is the tooltip, not text on the button.
    for (const b of within(bar).getAllByRole("button")) {
      expect(b).toHaveTextContent("");
      expect(b.getAttribute("title")).toBe(b.getAttribute("aria-label"));
    }
    fireEvent.click(within(bar).getByRole("button", { name: "Forward" }));
    expect(actions.onForward).toHaveBeenCalledTimes(1);
  });

  it("opens the same menu on a right-click and from More, and closes on a choice", () => {
    const actions = all();
    render(<Row actions={actions} />);
    expect(screen.queryByRole("menu")).toBeNull();
    fireEvent.contextMenu(screen.getByText("the message"));
    const menu = screen.getByRole("menu", { name: "Message actions" });
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((i) => i.textContent || i.getAttribute("aria-label")),
    ).toEqual(
      expect.arrayContaining([
        "Reply",
        "Forward",
        "Ask aria",
        "Add a note",
        "Copy text",
        "Select messages",
        "Retry",
      ]),
    );
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Select messages" }));
    expect(actions.onSelect).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "React with 👍" }));
    expect(actions.onReact).toHaveBeenCalledWith("👍");
    expect(screen.queryByRole("menu")).toBeNull();

    // Escape and a click elsewhere close it.
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.mouseDown(document.body);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("offers only what the message can do, and nothing while off", () => {
    const onReply = vi.fn();
    const { rerender } = render(<Row actions={{ onReply }} />);
    fireEvent.contextMenu(screen.getByTestId("row"));
    expect(
      within(screen.getByRole("menu"))
        .getAllByRole("menuitem")
        .map((i) => i.textContent),
    ).toEqual(["Reply"]);
    fireEvent.keyDown(document, { key: "Escape" });

    // A text field inside a message keeps the field's own menu.
    fireEvent.contextMenu(screen.getByLabelText("answer"));
    expect(screen.queryByRole("menu")).toBeNull();

    rerender(<Row actions={{ onReply }} off />);
    expect(screen.queryByTestId("message-quick-bar")).toBeNull();
    fireEvent.contextMenu(screen.getByTestId("row"));
    expect(screen.queryByRole("menu")).toBeNull();

    rerender(<Row actions={{}} />);
    expect(screen.queryByTestId("message-quick-bar")).toBeNull();
  });
});

describe("the app's tooltip", () => {
  beforeAll(() => installTooltips());

  it("is up at once for anything with a title, and gives the title back", () => {
    render(
      <button type="button" title="Forward">
        <svg />
      </button>,
    );
    const button = screen.getByRole("button");
    fireEvent.mouseOver(button);
    expect(screen.getByRole("tooltip")).toHaveTextContent("Forward");
    // Held while it shows, so the webview draws no second one; still named.
    expect(button.hasAttribute("title")).toBe(false);
    expect(button).toHaveAccessibleName("Forward");
    fireEvent.mouseOver(document.body);
    expect(screen.queryByRole("tooltip")).toBeNull();
    expect(button.getAttribute("title")).toBe("Forward");
    // A press takes it away.
    fireEvent.mouseOver(button);
    fireEvent.mouseDown(button);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});

describe("the webview's own menu", () => {
  beforeAll(() => installContextMenuGuard());

  it("stays in text fields only, not over selected text", () => {
    render(
      <div>
        <p>some text</p>
        <textarea aria-label="draft" />
      </div>,
    );
    const p = screen.getByText("some text");
    const range = document.createRange();
    range.selectNodeContents(p);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
    expect(window.getSelection()?.toString()).toBe("some text");
    // `fireEvent` returns false when the default was prevented.
    expect(fireEvent.contextMenu(p)).toBe(false);
    expect(fireEvent.contextMenu(screen.getByLabelText("draft"))).toBe(true);
  });
});
