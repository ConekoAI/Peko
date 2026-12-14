import { describe, expect, it } from "vitest";
import { continuesRun } from "../lib/messageRuns";

const at = (minutes: number) => new Date(2026, 11, 14, 10, minutes).toISOString();

describe("continuesRun", () => {
  it("joins the same author's next message within the gap", () => {
    expect(continuesRun({ author: "a", at: at(0) }, { author: "a", at: at(5) })).toBe(true);
  });

  it("starts a new run for another author, a long pause, or a reply", () => {
    expect(continuesRun({ author: "a", at: at(0) }, { author: "b", at: at(1) })).toBe(false);
    expect(continuesRun({ author: "a", at: at(0) }, { author: "a", at: at(8) })).toBe(false);
    expect(continuesRun({ author: "a", at: at(0) }, { author: "a", at: at(1), replies: true })).toBe(false);
    expect(continuesRun(undefined, { author: "a", at: at(1) })).toBe(false);
  });

  it("starts a new run on a new day, and reads epoch milliseconds", () => {
    const late = new Date(2026, 11, 14, 23, 58).getTime();
    const early = new Date(2026, 11, 15, 0, 1).getTime();
    expect(continuesRun({ author: "a", at: String(late) }, { author: "a", at: String(early) })).toBe(false);
    expect(continuesRun({ author: "a", at: String(late) }, { author: "a", at: String(late + 60_000) })).toBe(true);
  });
});
