import { useCallback, useId, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/**
 * A small label that floats beside whatever it wraps, on hover and on
 * keyboard focus. Rendered into the body so no scrolling parent clips it.
 * `right` sits beside the anchor on one line (the app rail); `bottom`
 * hangs under it, lined up with its right edge, and wraps, for a
 * sentence that explains a button.
 */
export default function Tooltip({
  label,
  side = "bottom",
  className = "",
  keepOnClick = false,
  children,
}: {
  label: ReactNode;
  side?: "right" | "bottom";
  /** Classes for the wrapper around the anchor. */
  className?: string;
  /** Stay up through a click, when the label changes to say what the click did. */
  keepOnClick?: boolean;
  children: ReactNode;
}) {
  const id = useId();
  const ref = useRef<HTMLSpanElement | null>(null);
  const [pos, setPos] = useState<React.CSSProperties | null>(null);
  const show = useCallback(() => {
    const r = ref.current?.getBoundingClientRect();
    if (!r) return;
    setPos(
      side === "right"
        ? { top: r.top + r.height / 2, left: r.right + 6 }
        : { top: r.bottom + 6, right: Math.max(8, window.innerWidth - r.right) },
    );
  }, [side]);
  const hide = useCallback(() => setPos(null), []);

  return (
    <span
      ref={ref}
      className={className || "inline-flex"}
      aria-describedby={pos ? id : undefined}
      onMouseEnter={show}
      onMouseLeave={hide}
      onFocus={show}
      onBlur={hide}
      onClick={keepOnClick ? undefined : hide}
    >
      {children}
      {pos &&
        createPortal(
          <div
            id={id}
            role="tooltip"
            style={pos}
            className={[
              "pointer-events-none fixed z-[60] animate-fade-in rounded-lg border border-line bg-surface-card px-2.5 py-1.5 text-xs font-medium text-fg shadow-pop",
              side === "right" ? "-translate-y-1/2 whitespace-nowrap" : "max-w-64 leading-relaxed",
            ].join(" ")}
          >
            {label}
          </div>,
          document.body,
        )}
    </span>
  );
}
