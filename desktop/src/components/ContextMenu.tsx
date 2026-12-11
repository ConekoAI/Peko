import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { useDismiss } from "../hooks/useDismiss";

/**
 * A menu opened where the pointer is (a right-click on a member, a group's
 * tile): a `popover` of `menu-item`s, kept inside the window. A click
 * outside or Escape closes it; its items close it themselves.
 */
export default function ContextMenu({
  at,
  label,
  onClose,
  children,
  testId,
}: {
  at: { x: number; y: number };
  label: string;
  onClose: () => void;
  children: ReactNode;
  testId?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useDismiss(ref, true, onClose);
  const [pos, setPos] = useState(at);
  useLayoutEffect(() => {
    const box = ref.current?.getBoundingClientRect();
    if (!box) return;
    setPos({
      x: Math.max(8, Math.min(at.x, window.innerWidth - box.width - 8)),
      y: Math.max(8, Math.min(at.y, window.innerHeight - box.height - 8)),
    });
  }, [at]);
  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={label}
      data-testid={testId}
      className="popover fixed z-[60] w-56 select-none"
      style={{ left: pos.x, top: pos.y }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {children}
    </div>,
    document.body,
  );
}

/** A line between groups of items. */
export function MenuDivider() {
  return <div className="my-1 h-px bg-line" />;
}

/**
 * One choice in a menu, its words alone. A `danger` choice is red; one
 * with nothing to do (`disabled`) stays in its place, greyed out.
 */
export function MenuItem({
  onClick,
  danger,
  disabled,
  testId,
  children,
}: {
  onClick: () => void;
  danger?: boolean;
  disabled?: boolean;
  testId?: string;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      data-testid={testId}
      className={danger ? "menu-item-danger" : "menu-item"}
      onClick={onClick}
    >
      {children}
    </button>
  );
}
