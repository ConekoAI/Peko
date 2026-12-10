// One time format for every conversation: a chat with a peko, a chat
// with a person and a group read the same.
import { describe, expect, it } from "vitest";

import { messageTime } from "../lib/format";

describe("messageTime", () => {
  const now = new Date(2026, 11, 10, 15, 0);
  it("shows the time alone for a message from today", () => {
    const at = new Date(2026, 11, 10, 9, 5);
    expect(messageTime(at.toISOString(), "en-US", now)).toBe("09:05 AM");
    // A live message carries milliseconds as text.
    expect(messageTime(String(at.getTime()), "en-US", now)).toBe("09:05 AM");
  });
  it("adds the day for an older one, and the year for another year's", () => {
    expect(messageTime(new Date(2026, 10, 4, 9, 5).toISOString(), "en-US", now)).toBe("Nov 4, 09:05 AM");
    expect(messageTime(new Date(2025, 10, 4, 9, 5).toISOString(), "en-US", now)).toBe("Nov 4, 2025, 09:05 AM");
  });
  it("leaves what it cannot read as it is", () => {
    expect(messageTime(undefined, "en-US", now)).toBe("");
    expect(messageTime("soon", "en-US", now)).toBe("soon");
  });
});
