import { createContext } from "react";

/**
 * Page sends (runtime ADR-149): a button a peko marked in a page it
 * answered with (`data-peko-send="…"`) sends that text as the reader's
 * own message, once the app has shown them the text.
 *
 * The value sends `text` as a reply to the message that carries the
 * page. It is null where the reader can't post, and then a page is
 * handed no port and its buttons do nothing.
 */
export const PageSendContext = createContext<((text: string) => void) | null>(null);

/** What the app posts into a page's frame with the port (the gate knows it). */
export const PAGE_PORT_MESSAGE = "peko-page-port";

/** The longest text a page may send, so the strip can show it whole. */
export const PAGE_SEND_MAX = 500;
/** How long the strip must have shown a text, unchanged, before a click sends it. */
export const PAGE_SEND_SHOWN_MS = 300;
/** The shortest time between two sends from one frame. */
export const PAGE_SEND_GAP_MS = 1000;

/** `value` as a text a page may send, or null. */
export function pageSendText(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  return text.length >= 1 && text.length <= PAGE_SEND_MAX ? text : null;
}

/** What one frame's strip is showing, and when the frame last sent. */
export interface PageSendState {
  text: string | null;
  /** When `text` was first shown, in ms. */
  since: number;
  /** When the frame last sent, in ms. */
  sent: number;
}

/**
 * Whether a send the gate reported goes out (ADR-149 D3): only the text
 * the strip has been showing for a moment, from the frame the reader is
 * in, and not right after another.
 */
export function pageSendAllowed(
  state: PageSendState,
  text: string | null,
  now: number,
  frameFocused: boolean,
): text is string {
  return (
    text !== null &&
    text === state.text &&
    now - state.since >= PAGE_SEND_SHOWN_MS &&
    now - state.sent >= PAGE_SEND_GAP_MS &&
    frameFocused
  );
}
