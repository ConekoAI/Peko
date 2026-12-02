import { useEffect, type RefObject } from "react";

const EDITABLE = /^(INPUT|TEXTAREA|SELECT)$/;

/**
 * Typing while nothing takes text goes to the composer: after clicking a
 * message, say, the first key starts a message instead of being lost.
 *
 * Only when the key lands on the page itself or inside `area` (the
 * message list), with no dialog open, and only for a character: shortcuts
 * (Ctrl, Alt, ⌘), Space (it presses buttons) and other keys are left
 * alone.
 */
export function useTypeToFocus(
  input: RefObject<HTMLTextAreaElement | null>,
  area: RefObject<HTMLElement | null>,
) {
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.defaultPrevented || e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key.length !== 1 || e.key === " ") return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      const onPage = !target || target === document.body;
      if (!onPage && !(area.current && target && area.current.contains(target))) return;
      if (target && (target.isContentEditable || EDITABLE.test(target.tagName))) return;
      if (document.querySelector('[role="dialog"], [aria-modal="true"]')) return;
      const el = input.current;
      if (!el || el.disabled || el.readOnly) return;
      // Focused before the key's default action, so the character lands in it.
      el.focus();
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [input, area]);
}
