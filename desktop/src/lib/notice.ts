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
 * What `model_unusable` says, by the `reason` it carries. With a `job`,
 * it is that scheduled job that cannot use the model it is set to.
 */
function modelUnusable(peko: unknown, job: unknown, reason: unknown): string | null {
  if (typeof peko !== "string") return null;
  if (typeof job === "string") {
    switch (reason) {
      case "key_refused":
        return t("chat.notice.jobKeyRefused", { peko, job });
      case "no_key":
        return t("chat.notice.jobNoKey", { peko, job });
      case "no_model":
        return t("chat.notice.jobNotSetUp", { peko, job });
      default:
        return null;
    }
  }
  switch (reason) {
    case "key_refused":
      return t("chat.notice.modelKeyRefused", { peko });
    case "no_key":
      return t("chat.notice.modelNoKey", { peko });
    case "no_model":
      return t("chat.notice.modelNotSetUp", { peko });
    default:
      return null;
  }
}

/**
 * What a notice says. `fallback` is the post's own text: used for the
 * codes that name a request (`approval_needed`, `secret_requested`), for
 * codes this app does not know, and when an argument it needs is missing.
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
    case "model_unusable":
      return modelUnusable(notice.args?.peko, notice.args?.job, notice.args?.reason) ?? fallback;
    default:
      return fallback;
  }
}
