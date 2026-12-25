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

  it("says why a peko's scheduled jobs slowed down", () => {
    const says = (reason: string) =>
      noticeText({ code: "model_unusable", args: { peko: "ada", reason } }, FALLBACK);
    expect(says("key_refused")).toBe(
      "ada can't use its model: the provider refused the key. Until that is fixed, its scheduled jobs try about once an hour. Save a working key or choose another model, and they start again on their own.",
    );
    expect(says("no_key")).toContain("there is no key for it");
    expect(says("no_model")).toContain("isn't set up here");
    expect(says("something_new")).toBe(FALLBACK);
    expect(noticeText({ code: "model_unusable" }, FALLBACK)).toBe(FALLBACK);
  });

  it("names the job that cannot use the model it is set to", () => {
    const says = (reason: string) =>
      noticeText(
        { code: "model_unusable", args: { peko: "ada", job: "Q&A {{peko}} digest", reason } },
        FALLBACK,
      );
    expect(says("key_refused")).toBe(
      'ada\'s scheduled job "Q&A {{peko}} digest" can\'t use the model it is set to: the provider refused the key. Until that is fixed, it tries about once an hour. Save a working key or ask ada to give the job another model, and it starts again on its own.',
    );
    expect(says("no_key")).toContain("there is no key for it");
    expect(says("no_model")).toContain("isn't set up here");
    expect(says("something_new")).toBe(FALLBACK);
  });

  it("shows the post's own text for requests and for codes it does not know", () => {
    for (const code of ["approval_needed", "secret_requested", "something_new"]) {
      expect(noticeText({ code, args: { id: "apr_1", peko: "ada" } }, FALLBACK)).toBe(FALLBACK);
    }
  });
});
