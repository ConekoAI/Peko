// The live exchange stays on screen until the thread's record holds it
// (issue #778).

import { describe, expect, it } from "vitest";

import { holdsExchange, newSent } from "../lib/liveHandoff";
import type { ChatLogMessage } from "../types";

function row(id: string, sender: string, text: string): ChatLogMessage {
  return { schemaVersion: 1, id, sender, timestamp: "2026-12-01T00:00:00Z", text };
}

const BEFORE = [row("chan_1", "user:local", "earlier"), row("chan_2", "principal:alice", "earlier reply")];
const before = new Set(BEFORE.map((m) => m.id));

describe("holdsExchange", () => {
  it("is false for a read from before the exchange was written", () => {
    expect(holdsExchange(BEFORE, before, { sent: 1, replies: 1 })).toBe(false);
    expect(holdsExchange(undefined, before, { sent: 1, replies: 1 })).toBe(false);
  });

  it("waits for the reply as well as your message", () => {
    const sentOnly = [...BEFORE, row("chan_3", "user:local", "hello")];
    expect(holdsExchange(sentOnly, before, { sent: 1, replies: 1 })).toBe(false);
    expect(newSent(sentOnly, before)).toBe(1);
    const both = [...sentOnly, row("chan_4", "principal:alice", "hi!")];
    expect(holdsExchange(both, before, { sent: 1, replies: 1 })).toBe(true);
  });

  it("counts a reply written as several rows, and skips empty ones", () => {
    const rows = [
      ...BEFORE,
      row("chan_3", "user:local", "hello"),
      row("chan_4", "principal:alice", ""),
      row("chan_5", "principal:alice", "one"),
      row("chan_6", "principal:alice", "two"),
    ];
    expect(holdsExchange(rows, before, { sent: 1, replies: 1 })).toBe(true);
    expect(holdsExchange(rows.slice(0, 4), before, { sent: 1, replies: 1 })).toBe(false);
  });

  it("holds a new conversation's first exchange", () => {
    const rows = [row("chan_1", "user:local", "hello"), row("chan_2", "principal:alice", "hi!")];
    expect(holdsExchange(rows, new Set(), { sent: 1, replies: 1 })).toBe(true);
  });
});
