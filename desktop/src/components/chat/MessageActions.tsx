import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import {
  Check,
  Copy,
  CornerUpLeft,
  Forward,
  ListChecks,
  MessageCircleQuestion,
  MoreHorizontal,
  RotateCcw,
  StickyNote,
} from "lucide-react";
import { useTranslation } from "react-i18next";

import { QUICK_EMOJI } from "../../lib/reactions";
import { copyText } from "./copy";
import { QUICK_ACTION, ReactButton, ReplyButton } from "./Reactions";

/** What can be done with one message; an absent one is not offered. */
export interface MessageActionSet {
  /** The message's text, to copy. */
  text?: string;
  /** Send the message before this reply again. */
  onRetry?: () => void;
  onReply?: () => void;
  /** Put an emoji on the message. */
  onReact?: (emoji: string) => void;
  /** Forward this one message. */
  onForward?: () => void;
  /** Start picking messages, with this one. */
  onSelect?: () => void;
  /** Ask one of your pekos about this message (runtime ADR-155 D3). */
  onAsk?: () => void;
  /** What asking is called: "Ask a peko", or "Ask aria" with one peko. */
  askLabel?: string;
  /** Write a note on this message that only you see (runtime ADR-155 D1). */
  onNote?: () => void;
}

/** Where the menu opens: at the pointer, or hanging from the bar's "More". */
interface MenuAt {
  x: number;
  y: number;
  /** `x` is the menu's right edge, not its left. */
  fromRight?: boolean;
}

/**
 * A message's actions, in the two places they live: the quick bar that
 * floats over the message on hover (icons only; each names itself in a
 * tooltip) and the menu a right-click on the message, or the bar's
 * "More", opens. Both offer the same things. `off` (while picking, or a
 * message still waiting to go) leaves neither.
 *
 * Asking a peko and writing a note are means, not suggestions: the menu
 * names them and what happens next is in the person's own words.
 */
export function useMessageActions(actions: MessageActionSet, off = false) {
  const { t } = useTranslation();
  const [menuAt, setMenuAt] = useState<MenuAt | null>(null);
  const [copied, setCopied] = useState(false);
  const { text, onRetry, onReply, onReact, onForward, onSelect, onAsk, onNote } = actions;
  const askLabel = actions.askLabel ?? t("chat.ask.any");
  const any =
    !off && !!(text || onRetry || onReply || onReact || onForward || onSelect || onAsk || onNote);

  async function copy() {
    if (text && (await copyText(text))) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    }
  }

  function onContextMenu(e: React.MouseEvent) {
    if (!any) return;
    // A text field inside a message (a card's answer) keeps cut, copy and paste.
    if (e.target instanceof Element && e.target.closest("input, textarea, [contenteditable]")) return;
    e.preventDefault();
    setMenuAt({ x: e.clientX, y: e.clientY });
  }

  const bar = any ? (
    <div
      data-tip-side="top"
      data-testid="message-quick-bar"
      className={[
        "absolute -top-3.5 right-3 flex gap-0.5 rounded-lg border border-line bg-surface-card p-0.5 shadow-pop transition-opacity",
        "group-hover:opacity-100 focus-within:opacity-100",
        menuAt ? "opacity-100" : "opacity-0",
      ].join(" ")}
    >
      {onReact && <ReactButton onPick={onReact} />}
      {onReply && <ReplyButton onReply={onReply} />}
      {onForward && (
        <QuickAction label={t("chat.select.forward")} onClick={onForward} testId="message-forward">
          <Forward className="h-4 w-4" />
        </QuickAction>
      )}
      {onSelect && (
        <QuickAction label={t("chat.select.select")} onClick={onSelect} testId="message-select">
          <ListChecks className="h-4 w-4" />
        </QuickAction>
      )}
      {onAsk && (
        <QuickAction label={askLabel} onClick={onAsk} testId="message-ask">
          <MessageCircleQuestion className="h-4 w-4" />
        </QuickAction>
      )}
      {onNote && (
        <QuickAction label={t("chat.notes.add")} onClick={onNote} testId="message-add-note">
          <StickyNote className="h-4 w-4" />
        </QuickAction>
      )}
      {text && (
        <QuickAction label={copied ? t("common.copied") : t("common.copy")} onClick={() => void copy()}>
          {copied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
        </QuickAction>
      )}
      {onRetry && (
        <QuickAction label={t("common.retry")} onClick={onRetry}>
          <RotateCcw className="h-4 w-4" />
        </QuickAction>
      )}
      <button
        type="button"
        aria-label={t("chat.message.more")}
        title={t("chat.message.more")}
        aria-haspopup="menu"
        aria-expanded={!!menuAt}
        data-testid="message-more"
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setMenuAt((at) => (at ? null : { x: r.right, y: r.bottom + 4, fromRight: true }));
        }}
        className={QUICK_ACTION}
      >
        <MoreHorizontal className="h-4 w-4" />
      </button>
    </div>
  ) : null;

  const menu =
    any && menuAt ? (
      <MessageMenu at={menuAt} onClose={() => setMenuAt(null)}>
        {(run) => (
          <>
            {onReact && (
              <>
                <div className="flex items-center gap-0.5 px-1 py-1" data-testid="message-menu-emoji">
                  {QUICK_EMOJI.map((emoji) => (
                    <button
                      key={emoji}
                      type="button"
                      role="menuitem"
                      aria-label={t("chat.message.reactWith", { emoji })}
                      onClick={run(() => onReact(emoji))}
                      className="flex h-8 w-8 items-center justify-center rounded-lg text-base transition-colors hover:bg-surface-sunken"
                    >
                      {emoji}
                    </button>
                  ))}
                </div>
                <MenuRule />
              </>
            )}
            {onReply && (
              <MenuRow onClick={run(onReply)} icon={<CornerUpLeft className="h-4 w-4" />}>
                {t("chat.message.reply")}
              </MenuRow>
            )}
            {onForward && (
              <MenuRow onClick={run(onForward)} icon={<Forward className="h-4 w-4" />}>
                {t("chat.select.forward")}
              </MenuRow>
            )}
            {(onReply || onForward) && (onAsk || onNote || text || onSelect || onRetry) && <MenuRule />}
            {onAsk && (
              <MenuRow onClick={run(onAsk)} icon={<MessageCircleQuestion className="h-4 w-4" />}>
                {askLabel}
              </MenuRow>
            )}
            {onNote && (
              <MenuRow onClick={run(onNote)} icon={<StickyNote className="h-4 w-4" />}>
                {t("chat.notes.add")}
              </MenuRow>
            )}
            {(onAsk || onNote) && (text || onSelect || onRetry) && <MenuRule />}
            {text && (
              <MenuRow onClick={run(() => void copy())} icon={<Copy className="h-4 w-4" />}>
                {t("chat.message.copyText")}
              </MenuRow>
            )}
            {onSelect && (
              <MenuRow onClick={run(onSelect)} icon={<ListChecks className="h-4 w-4" />}>
                {t("chat.message.selectMessages")}
              </MenuRow>
            )}
            {onRetry && (
              <>
                {(text || onSelect) && <MenuRule />}
                <MenuRow onClick={run(onRetry)} icon={<RotateCcw className="h-4 w-4" />}>
                  {t("common.retry")}
                </MenuRow>
              </>
            )}
          </>
        )}
      </MessageMenu>
    ) : null;

  return { onContextMenu, bar, menu, menuOpen: !!menuAt };
}

function QuickAction({
  label,
  onClick,
  testId,
  children,
}: {
  label: string;
  onClick: () => void;
  testId?: string;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={label}
      title={label}
      data-testid={testId}
      className={QUICK_ACTION}
    >
      {children}
    </button>
  );
}

function MenuRow({
  onClick,
  icon,
  children,
}: {
  onClick: () => void;
  icon: ReactNode;
  children: ReactNode;
}) {
  return (
    <button type="button" role="menuitem" onClick={onClick} className="menu-item py-1.5">
      <span className="min-w-0 flex-1 truncate">{children}</span>
      <span className="shrink-0 text-fg-muted">{icon}</span>
    </button>
  );
}

function MenuRule() {
  return <div role="separator" className="mx-1 my-1 h-px bg-line" />;
}

/**
 * The menu itself, in the body so no scrolling parent clips it, kept
 * inside the window. It closes on a choice, a click elsewhere, Escape,
 * a scroll, and when the window is resized or loses focus. Up and Down
 * move through it.
 */
function MessageMenu({
  at,
  onClose,
  children,
}: {
  at: MenuAt;
  onClose: () => void;
  /** `run(action)` is a click handler that closes the menu, then acts. */
  children: (run: (action: () => void) => () => void) => ReactNode;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    const left = at.fromRight ? at.x - w : at.x;
    setPos({
      left: Math.max(8, Math.min(left, window.innerWidth - w - 8)),
      top: Math.max(8, Math.min(at.y, window.innerHeight - h - 8)),
    });
    el.querySelector<HTMLElement>('[role="menuitem"]')?.focus({ preventScroll: true });
  }, [at]);

  useEffect(() => {
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
        return;
      }
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      const items = Array.from(ref.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []);
      if (items.length === 0) return;
      e.preventDefault();
      const i = items.indexOf(document.activeElement as HTMLElement);
      const next = e.key === "ArrowDown" ? i + 1 : i - 1;
      items[(next + items.length) % items.length].focus();
    };
    // Its own scrolling (a long menu in a short window) does not close it.
    const onScroll = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    document.addEventListener("mousedown", onDown, true);
    document.addEventListener("keydown", onKey, true);
    document.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onClose);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", onDown, true);
      document.removeEventListener("keydown", onKey, true);
      document.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onClose);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);

  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={t("chat.message.menu")}
      data-testid="message-menu"
      // A click in the menu is not a click on the message under it.
      onClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.preventDefault()}
      style={pos ?? { top: at.y, left: at.x, visibility: "hidden" }}
      className="popover fixed z-50 max-h-[calc(100vh-1rem)] w-56 overflow-y-auto"
    >
      {children((action) => () => {
        onClose();
        action();
      })}
    </div>,
    document.body,
  );
}
