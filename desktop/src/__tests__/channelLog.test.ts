// How a chat with a person or a group keeps what it has loaded as its
// newest page is read again and earlier pages are added.

import { describe, it, expect } from "vitest";

import { joinEarlier, joinNewest, type ChannelLog } from "../hooks/useChannelEvents";
import type { ChannelEvent } from "../lib/api";

const post = (n: number): ChannelEvent =>
  ({ kind: "posted", author: "user:local", text: `message ${n}`, at: `t${n}`, msg_id: `m${n}` }) as ChannelEvent;

/** Lines `from`..`to` of a log whose line `n` holds message `n`. */
function page(from: number, to: number, hasMore = from > 0): ChannelLog {
  const lines = Array.from({ length: to - from + 1 }, (_, i) => from + i);
  return {
    events: lines.map(post),
    ids: lines.map(String),
    firstId: lines.length ? String(from) : null,
    hasMore,
  };
}

describe("joinNewest", () => {
  it("takes the first page as it is", () => {
    expect(joinNewest(undefined, page(4, 7))).toEqual(page(4, 7));
  });

  it("adds what arrived to the end, each line once", () => {
    const joined = joinNewest(page(4, 7), page(6, 9));
    expect(joined.ids).toEqual(["4", "5", "6", "7", "8", "9"]);
    expect(joined.firstId).toBe("4");
  });

  it("keeps earlier pages, and where they start, as the newest page moves on", () => {
    const held = joinEarlier(page(4, 7), page(0, 3));
    const joined = joinNewest(held, page(5, 8));
    expect(joined.ids).toEqual(["0", "1", "2", "3", "4", "5", "6", "7", "8"]);
    expect(joined.firstId).toBe("0");
    expect(joined.hasMore).toBe(false);
  });

  it("starts over when more arrived than a page holds: no hole in the middle", () => {
    const joined = joinNewest(page(0, 3), page(10, 13));
    expect(joined).toEqual(page(10, 13));
    expect(joined.hasMore).toBe(true);
  });

  it("takes the page alone when it reaches further back than what is held", () => {
    expect(joinNewest(page(4, 7), page(0, 9))).toEqual(page(0, 9));
  });

  it("takes the page alone from an engine that numbers no lines", () => {
    const bare = { events: [post(1)], ids: [], firstId: null, hasMore: false };
    expect(joinNewest(page(0, 3), bare)).toBe(bare);
  });
});

describe("joinEarlier", () => {
  it("puts the earlier page in front, and remembers where it starts", () => {
    const joined = joinEarlier(page(4, 7), page(2, 3));
    expect(joined.ids).toEqual(["2", "3", "4", "5", "6", "7"]);
    expect(joined.firstId).toBe("2");
    expect(joined.hasMore).toBe(true);
  });

  it("reaches the start", () => {
    const joined = joinEarlier(page(2, 5), page(0, 1));
    expect(joined.hasMore).toBe(false);
    expect(joined.firstId).toBe("0");
  });

  it("adds nothing twice when a page is read again", () => {
    const once = joinEarlier(page(4, 7), page(2, 3));
    expect(joinEarlier(once, page(2, 3)).ids).toEqual(once.ids);
  });

  it("stops at an empty page, whatever it says", () => {
    const joined = joinEarlier(page(4, 7), { events: [], ids: [], firstId: null, hasMore: true });
    expect(joined.ids).toEqual(["4", "5", "6", "7"]);
    expect(joined.hasMore).toBe(false);
  });
});
