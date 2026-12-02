import { useLayoutEffect, type RefObject } from "react";

/**
 * Grow a textarea with its text, up to `max` px, then let it scroll.
 *
 * Measured before paint, so a new line never shows a frame at the old
 * height; the textarea's own scroll position is kept, so typing in the
 * middle of a long draft does not jump.
 */
export function useAutoGrow(
  ref: RefObject<HTMLTextAreaElement | null>,
  value: string,
  max: number,
) {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const scrollTop = el.scrollTop;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, max)}px`;
    el.scrollTop = scrollTop;
  }, [ref, value, max]);
}
