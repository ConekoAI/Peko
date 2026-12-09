/**
 * A post the runtime wrote in a peko's place carries a `notice`: what
 * happened, by code. The app shows it as a line from Peko itself, in the
 * reader's language where it has the words, and otherwise with the
 * post's own text (English, written by the runtime).
 */
import { currentLocale, t } from "../i18n";
import type { PostNotice } from "../types";

/** `value` (RFC 3339) as a date and time in the reader's locale. */
function when(value: unknown): string | null {
  if (typeof value !== "string" || !value) return null;
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return null;
  return at.toLocaleString(currentLocale(), { dateStyle: "medium", timeStyle: "short" });
}

/**
 * What a notice says. `fallback` is the post's own text: used for the
 * codes that name a request (`approval_needed`, `secret_requested`), for
 * codes this app does not know, and when a time it needs is missing.
 */
export function noticeText(notice: PostNotice, fallback: string): string {
  const until = when(notice.args?.until);
  switch (notice.code) {
    case "reply_withheld":
      return t("chat.notice.replyWithheld");
    case "budget_spent":
      return until ? t("chat.notice.budgetSpent", { when: until }) : fallback;
    case "conversation_paused":
      return until ? t("chat.notice.pausedUntil", { when: until }) : t("chat.notice.paused");
    default:
      return fallback;
  }
}
