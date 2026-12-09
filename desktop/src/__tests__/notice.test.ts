// What a notice (a post the runtime wrote in a peko's place) says.

import { describe, expect, it } from "vitest";

import { currentLocale } from "../i18n";
import { noticeText } from "../lib/notice";

const FALLBACK = "the runtime's own English text";
const UNTIL = "2026-12-10T09:00:00Z";
const shown = new Date(UNTIL).toLocaleString(currentLocale(), {
  dateStyle: "medium",
  timeStyle: "short",
});

describe("noticeText", () => {
  it("says a withheld reply in the app's words", () => {
    expect(noticeText({ code: "reply_withheld", args: {} }, FALLBACK)).toBe(
      "A reply was withheld: the owner's rules don't allow it.",
    );
    // `args` may be missing.
    expect(noticeText({ code: "reply_withheld" }, FALLBACK)).toBe(
      "A reply was withheld: the owner's rules don't allow it.",
    );
  });

  it("says when a peko that spent its budget answers again, in the reader's locale", () => {
    expect(noticeText({ code: "budget_spent", args: { until: UNTIL } }, FALLBACK)).toBe(
      `This peko has used what it may spend on this conversation. It answers again on ${shown}.`,
    );
  });

  it("falls back to the post's text when the budget notice has no usable time", () => {
    expect(noticeText({ code: "budget_spent" }, FALLBACK)).toBe(FALLBACK);
    expect(noticeText({ code: "budget_spent", args: { until: "soon" } }, FALLBACK)).toBe(FALLBACK);
  });

  it("says a pause with and without its end", () => {
    expect(noticeText({ code: "conversation_paused", args: { until: UNTIL } }, FALLBACK)).toBe(
      `This conversation is paused until ${shown}.`,
    );
    expect(noticeText({ code: "conversation_paused", args: null }, FALLBACK)).toBe(
      "This conversation is paused.",
    );
  });

  it("shows the post's own text for requests and for codes it does not know", () => {
    for (const code of ["approval_needed", "secret_requested", "something_new"]) {
      expect(noticeText({ code, args: { id: "apr_1", peko: "ada" } }, FALLBACK)).toBe(FALLBACK);
    }
  });
});
