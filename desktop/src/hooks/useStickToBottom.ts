import { useCallback, useEffect, useRef, useState, type DependencyList, type RefObject } from "react";

/** How close to the bottom, in px, still counts as reading the newest. */
const PINNED_SLACK = 80;

/**
 * Keep a scrolling message list on its newest line as things around it
 * change size — and leave it alone while you read further up.
 *
 * The list's content growing (a new message, a streamed reply, a
 * thumbnail loading) keeps you at the bottom if you were there. The list
 * itself shrinking or growing — the composer taking another line, a reply
 * bar or an approval card appearing below it — keeps its bottom edge
 * where it was: at the bottom you still see the last line, and scrolled
 * up you still see the line you were reading just above the input,
 * pushed up rather than hidden.
 *
 * The list's first child is its content; pass `deps` that change when
 * that child is replaced or the conversation changes — each time, the
 * list starts again at its newest line.
 *
 * `atBottom` is false while you read further up (for a "jump to latest"
 * button); `stick` goes to the newest line and follows it again, e.g.
 * when you send.
 */
export function useStickToBottom(
  ref: RefObject<HTMLElement | null>,
  deps: DependencyList,
): { atBottom: boolean; stick: (smooth?: boolean) => void } {
  const pinned = useRef(true);
  const [atBottom, setAtBottom] = useState(true);

  const stick = useCallback(
    (smooth = false) => {
      pinned.current = true;
      setAtBottom(true);
      const el = ref.current;
      if (!el) return;
      if (smooth && typeof el.scrollTo === "function") {
        el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
      } else {
        el.scrollTop = el.scrollHeight;
      }
    },
    [ref],
  );

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    stick();
    if (typeof ResizeObserver === "undefined") return;
    let height = el.clientHeight;
    let contentHeight = el.scrollHeight;
    let top = el.scrollTop;
    const onScroll = () => {
      // WebKit can deliver the scroll from sticking *after* new content
      // arrives, before ResizeObserver. Only movement up the list unpins it.
      if (pinned.current && contentHeight && el.scrollTop >= top &&
          (contentHeight !== el.scrollHeight || height !== el.clientHeight)) return;
      top = el.scrollTop;
      pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < PINNED_SLACK;
      setAtBottom(pinned.current);
    };
    const observer = new ResizeObserver(() => {
      const shrunk = height - el.clientHeight;
      height = el.clientHeight;
      contentHeight = el.scrollHeight;
      if (pinned.current) el.scrollTop = el.scrollHeight;
      else if (shrunk !== 0) el.scrollTop += shrunk;
      top = el.scrollTop;
    });
    el.addEventListener("scroll", onScroll, { passive: true });
    observer.observe(el);
    if (el.firstElementChild) observer.observe(el.firstElementChild);
    return () => {
      el.removeEventListener("scroll", onScroll);
      observer.disconnect();
    };
  }, deps);

  return { atBottom, stick };
}
