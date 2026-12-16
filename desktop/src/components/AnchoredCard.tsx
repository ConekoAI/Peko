import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/**
 * A card that opens beside what was clicked (a face in a chat, a member's
 * row): to its right when there is room, else to its left, its top level
 * with it, always inside the window. No backdrop: a click outside it or
 * Escape closes it. A click on what it opened from is left to that, so
 * the same click can close it again.
 *
 * Something floating out of the card (its usage card) marks itself
 * `data-floating`, so a click there does not close it.
 *
 * `placement="under"` is for a card about a whole row (a message): it
 * hangs under the row's right end, over it when there is no room below,
 * and a click anywhere outside the card closes it, the row included.
 */
export default function AnchoredCard({
  anchor,
  onClose,
  label,
  testId,
  className = "w-80",
  placement = "beside",
  children,
}: {
  placement?: "beside" | "under";
  anchor: HTMLElement;
  onClose: () => void;
  label: string;
  testId?: string;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<{ left: number; top: number } | null>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useLayoutEffect(() => {
    const place = () => {
      const from = anchor.getBoundingClientRect();
      const box = ref.current?.getBoundingClientRect();
      if (!box) return;
      if (placement === "under") {
        const gap = 4;
        const below = from.bottom + gap;
        // Over the row, it clears the quick bar that floats on the row's top edge.
        const top =
          below + box.height <= window.innerHeight - 8
            ? below
            : Math.max(8, from.top - 20 - box.height);
        // Its right edge where the row's quick bar ends.
        const left = Math.max(8, Math.min(from.right - 12 - box.width, window.innerWidth - box.width - 8));
        setAt({ left, top });
        return;
      }
      const gap = 8;
      const right = from.right + gap;
      const left =
        right + box.width <= window.innerWidth - 8
          ? right
          : Math.max(8, from.left - gap - box.width);
      const top = Math.max(8, Math.min(from.top, window.innerHeight - box.height - 8));
      setAt({ left, top });
    };
    place();
    // The card grows as what it shows arrives.
    const grows = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    if (ref.current) grows?.observe(ref.current);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      grows?.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [anchor, placement]);

  useEffect(() => {
    function onDown(e: MouseEvent) {
      const target = e.target as Element;
      if (ref.current?.contains(target)) return;
      if (placement === "beside" && anchor.contains(target)) return;
      if (target.closest?.("[data-floating]")) return;
      close.current();
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") close.current();
    }
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [anchor, placement]);

  return createPortal(
    <div
      ref={ref}
      role="dialog"
      aria-label={label}
      data-testid={testId}
      className={`popover fixed z-[55] p-0 ${className}`}
      // Measured unseen first, then placed.
      style={at ?? { left: 0, top: 0, visibility: "hidden" }}
    >
      {children}
    </div>,
    document.body,
  );
}
