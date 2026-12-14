// The chat composer's typing polish, and the message list keeping its
// newest line in view as the composer grows.

import { describe, it, expect, vi, afterEach } from "vitest";
import { useRef } from "react";
import { render, screen, fireEvent } from "@testing-library/react";

import Composer from "../components/chat/Composer";
import { useStickToBottom } from "../hooks/useStickToBottom";

const props = {
  value: "",
  onChange: () => {},
  onSend: () => {},
};

describe("Composer", () => {
  it("checks spelling", () => {
    render(<Composer {...props} />);
    expect(screen.getByRole("textbox")).toHaveAttribute("spellcheck", "true");
  });

  it("hands Escape to the page, and still sends on Enter", () => {
    const onEscape = vi.fn();
    const onSend = vi.fn();
    render(<Composer {...props} value="hi" onSend={onSend} onEscape={onEscape} />);
    const input = screen.getByRole("textbox");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(onEscape).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  it("keeps the focus in the text after a click on Send", () => {
    render(<Composer {...props} value="hi" />);
    fireEvent.click(screen.getByRole("button", { name: /send/i }));
    expect(document.activeElement).toBe(screen.getByRole("textbox"));
  });
});

describe("useStickToBottom", () => {
  const RealObserver = globalThis.ResizeObserver;
  afterEach(() => {
    globalThis.ResizeObserver = RealObserver;
  });

  /** A list whose sizes the test sets, with the resize callback exposed. */
  function setup() {
    let onResize = () => {};
    globalThis.ResizeObserver = class {
      constructor(cb: () => void) {
        onResize = cb;
      }
      observe() {}
      disconnect() {}
      unobserve() {}
    } as unknown as typeof ResizeObserver;
    function List() {
      const ref = useRef<HTMLDivElement>(null);
      useStickToBottom(ref, []);
      return (
        <div ref={ref} data-testid="list">
          <div />
        </div>
      );
    }
    render(<List />);
    const el = screen.getByTestId("list");
    const size = { client: 500, scroll: 2000 };
    Object.defineProperty(el, "clientHeight", { get: () => size.client, configurable: true });
    Object.defineProperty(el, "scrollHeight", { get: () => size.scroll, configurable: true });
    return { el, size, resize: () => onResize() };
  }

  it("keeps the last line in view when the composer takes another line", () => {
    const { el, size, resize } = setup();
    el.scrollTop = 1500; // at the bottom
    fireEvent.scroll(el);
    size.client = 480; // the composer grew a line
    resize();
    expect(el.scrollTop).toBe(2000);
  });

  it("reports reading further up, and comes back to the newest line", () => {
    let api: ReturnType<typeof useStickToBottom> | null = null;
    globalThis.ResizeObserver = class {
      observe() {}
      disconnect() {}
      unobserve() {}
    } as unknown as typeof ResizeObserver;
    function List() {
      const ref = useRef<HTMLDivElement>(null);
      api = useStickToBottom(ref, []);
      return (
        <div ref={ref} data-testid="list">
          <div />
        </div>
      );
    }
    render(<List />);
    const el = screen.getByTestId("list");
    Object.defineProperty(el, "clientHeight", { get: () => 500, configurable: true });
    Object.defineProperty(el, "scrollHeight", { get: () => 2000, configurable: true });
    expect(api!.atBottom).toBe(true);
    el.scrollTop = 200;
    fireEvent.scroll(el);
    expect(api!.atBottom).toBe(false);
    act(() => api!.stick());
    expect(api!.atBottom).toBe(true);
    expect(el.scrollTop).toBe(2000);
  });

  it("stays pinned if a queued scroll fires before the resize notification", () => {
    const { el, size, resize } = setup();
    resize();
    el.scrollTop = 1500;
    fireEvent.scroll(el);
    size.scroll += 200;
    fireEvent.scroll(el);
    resize();
    expect(el.scrollTop).toBe(2200);
  });

  it("scrolled up, keeps the line above the composer where it was", () => {
    const { el, size, resize } = setup();
    el.scrollTop = 600; // reading older messages
    fireEvent.scroll(el);
    // The hook read the height at mount (jsdom: 0); settle it first.
    resize();
    el.scrollTop = 600;
    size.client = 480;
    resize();
    expect(el.scrollTop).toBe(620);
  });
});

import { act, renderHook } from "@testing-library/react";
import { useDraft } from "../hooks/useDraft";
import { useTypeToFocus } from "../hooks/useTypeToFocus";

describe("useDraft", () => {
  afterEach(() => localStorage.clear());

  it("keeps each conversation's draft apart, and across restarts", () => {
    const { result, rerender, unmount } = renderHook(({ k }) => useDraft(k), {
      initialProps: { k: "chat:local:aria" as string | null },
    });
    act(() => result.current[1]("half a thought for aria"));
    rerender({ k: "chat:local:bolt" });
    expect(result.current[0]).toBe("");
    act(() => result.current[1]("hi bolt"));
    rerender({ k: "chat:local:aria" });
    expect(result.current[0]).toBe("half a thought for aria");
    unmount();
    // A new start reads it back.
    const again = renderHook(() => useDraft("chat:local:bolt"));
    expect(again.result.current[0]).toBe("hi bolt");
    // Sending clears it for good.
    act(() => again.result.current[1](""));
    expect(localStorage.getItem("peko-draft:chat:local:bolt")).toBeNull();
  });
});

describe("useTypeToFocus", () => {
  function Page({ withDialog = false }: { withDialog?: boolean }) {
    const input = useRef<HTMLTextAreaElement>(null);
    const area = useRef<HTMLDivElement>(null);
    useTypeToFocus(input, area);
    return (
      <div>
        <div ref={area} data-testid="area">
          <p tabIndex={-1} data-testid="message">a message</p>
        </div>
        <input data-testid="search" />
        <textarea ref={input} data-testid="composer" />
        {withDialog && <div role="dialog" />}
      </div>
    );
  }

  it("sends a character typed on the messages to the composer", () => {
    render(<Page />);
    const message = screen.getByTestId("message");
    message.focus();
    fireEvent.keyDown(message, { key: "h" });
    expect(document.activeElement).toBe(screen.getByTestId("composer"));
  });

  it("leaves shortcuts, Space, other fields and open dialogs alone", () => {
    const { rerender } = render(<Page />);
    const message = screen.getByTestId("message");
    for (const init of [{ key: "c", ctrlKey: true }, { key: " " }, { key: "ArrowDown" }]) {
      message.focus();
      fireEvent.keyDown(message, init);
      expect(document.activeElement).toBe(message);
    }
    const search = screen.getByTestId("search");
    search.focus();
    fireEvent.keyDown(search, { key: "h" });
    expect(document.activeElement).toBe(search);
    rerender(<Page withDialog />);
    message.focus();
    fireEvent.keyDown(message, { key: "h" });
    expect(document.activeElement).toBe(message);
  });
});
