/**
 * Who is typing (runtime ADR-161): the line above the message box, and
 * when this window says that you are typing.
 */
import { t as translate } from "../i18n";

/**
 * The line for the people and pekos typing (you are never among them):
 * null for no one, then "ada is typing…", "ada and maya are typing…",
 * "ada, maya and otto are typing…", and past three the first two names
 * and how many others. `more` counts others whose names are not given.
 */
export function typingLine(names: string[], more = 0): string | null {
  const total = names.length + more;
  if (total === 0) return null;
  if (total === 1) return translate("chat.typing.one", { a: names[0] });
  if (total === 2 && names.length === 2)
    return translate("chat.typing.two", { a: names[0], b: names[1] });
  if (total === 3 && names.length === 3)
    return translate("chat.typing.three", { a: names[0], b: names[1], c: names[2] });
  const shown = names.slice(0, 2);
  const others = total - shown.length;
  if (shown.length < 2) return translate("chat.typing.several", { count: total });
  return translate("chat.typing.others", { a: shown[0], b: shown[1], count: others });
}

/** How often a start is said again while you keep typing. */
export const TYPING_REFRESH_MS = 5000;

/**
 * When to say that you are typing, from the edits you make (ADR-161 D3):
 * a start on the first edit that leaves text, again at most every five
 * seconds while edits keep coming, and a stop when the text is sent or
 * emptied, or you leave. A pause says nothing: the engine forgets a quiet
 * window by itself. A stop is said only after a start.
 */
export class TypingSender {
  private started = false;
  private lastStart = 0;

  /**
   * `canStart` says whether a start may be said now (you show typing); an
   * edit while it may not is not counted, so the next one starts at once.
   */
  constructor(
    private say: (typing: boolean) => void,
    private now: () => number = Date.now,
    private canStart: () => boolean = () => true,
  ) {}

  /** You changed the text to `text`. */
  edit(text: string) {
    if (!text.trim()) {
      this.stop();
      return;
    }
    const now = this.now();
    if (!this.started || now - this.lastStart >= TYPING_REFRESH_MS) {
      if (!this.canStart()) return;
      this.started = true;
      this.lastStart = now;
      this.say(true);
    }
  }

  /** You sent it, emptied it, or left. */
  stop() {
    if (!this.started) return;
    this.started = false;
    this.say(false);
  }
}

/** This window's own id while it lives, apart from your other windows. */
export const WINDOW_SOURCE: string =
  typeof crypto !== "undefined" && "randomUUID" in crypto
    ? crypto.randomUUID()
    : `w${Math.random().toString(36).slice(2)}`;

let lastSeq = 0;

/** A number larger than any this window said before, across restarts of the app too. */
export function nextTypingSeq(): number {
  lastSeq = Math.max(Date.now(), lastSeq + 1);
  return lastSeq;
}
