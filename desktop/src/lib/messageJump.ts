import { useCallback, useRef } from "react";

/** How many earlier pages a jump reads before it gives up. */
const MAX_PAGES = 40;

/**
 * Go to a message in the conversation on screen, by its `msg_id` (rows
 * carry `data-msg-id`): scroll it to the middle and mark it for a moment.
 * A message older than what is loaded is reached by loading earlier pages
 * until it is there. Resolves false when the conversation does not hold it.
 */
export function useMessageJump(canLoadEarlier: boolean, loadEarlier: () => Promise<unknown> | void) {
  const latest = useRef({ canLoadEarlier, loadEarlier });
  latest.current = { canLoadEarlier, loadEarlier };
  return useCallback(async (msgId: string): Promise<boolean> => {
    for (let page = 0; page <= MAX_PAGES; page++) {
      const row = document.querySelector<HTMLElement>(`[data-msg-id="${CSS.escape(msgId)}"]`);
      if (row) {
        row.scrollIntoView?.({ behavior: page === 0 ? "smooth" : "auto", block: "center" });
        // Lime marks a search match (DESIGN.md §2).
        row.animate?.(
          [{ backgroundColor: "var(--lime-soft)" }, { backgroundColor: "var(--lime-soft)" }, { backgroundColor: "transparent" }],
          { duration: 1800 },
        );
        return true;
      }
      if (!latest.current.canLoadEarlier) return false;
      await latest.current.loadEarlier();
      // Let the earlier page reach the screen.
      await new Promise((resolve) => setTimeout(resolve, 60));
    }
    return false;
  }, []);
}
