// Undo a turn (runtime ADR-117): the recent turns that changed files, with
// their files and Undo, shown when asked for from the chat's header.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, act } from "@testing-library/react";

const mutateAsync = vi.fn();
vi.mock("../hooks/usePrincipals", () => ({
  useUndoTurn: () => ({ mutateAsync, isPending: false }),
}));

import TurnChangesPanel, { recentTurns } from "../components/chat/TurnChanges";
import type { TurnChanges } from "../types";

const NOW = Date.parse("2026-11-22T12:00:00Z");
const TURN: TurnChanges = {
  turn: "run-2",
  updatedAt: "2026-11-22T11:58:00Z",
  files: [
    { path: "kb/notes.md", change: "modified" },
    { path: "kb/new.md", change: "added" },
  ],
  shell: true,
  undoneAt: null,
};
const EARLIER: TurnChanges = {
  turn: "run-1",
  updatedAt: "2026-11-22T09:00:00Z",
  files: [{ path: "kb/prefs.md", change: "modified" }],
  shell: false,
  undoneAt: null,
};

beforeEach(() => {
  mutateAsync.mockReset().mockResolvedValue({
    restored: ["kb/notes.md"],
    skipped: [{ path: "kb/new.md", why: "changed since" }],
  });
});

describe("TurnChangesPanel", () => {
  it("offers only recent turns that can still be undone", () => {
    const old = { ...TURN, turn: "run-0", updatedAt: "2026-11-20T10:00:00Z" };
    const undone = { ...TURN, turn: "run-u", undoneAt: "2026-11-22T11:59:00Z" };
    expect(recentTurns([TURN, undone, EARLIER, old], NOW).map((t) => t.turn)).toEqual(["run-2", "run-1"]);
    render(<TurnChangesPanel peko="mochi" turns={[undone, old]} onClose={() => {}} now={NOW} />);
    expect(screen.getByTestId("turn-changes")).toHaveTextContent("hasn't changed any files");
    expect(screen.queryByRole("button", { name: /undo/i })).toBeNull();
  });

  it("lists each recent turn, its files on demand, and notes shell commands", () => {
    render(<TurnChangesPanel peko="mochi" turns={[TURN, EARLIER]} onClose={() => {}} now={NOW} />);
    const panel = screen.getByTestId("turn-changes");
    expect(panel).toHaveTextContent("mochi changed 2 files");
    expect(panel).toHaveTextContent("mochi changed 1 file");
    expect(panel).toHaveTextContent("ask it in the chat to undo");
    expect(screen.queryByTestId("turn-changes-files")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /mochi changed 2 files/ }));
    expect(screen.getByTestId("turn-changes-files")).toHaveTextContent("kb/notes.md");
    expect(panel).toHaveTextContent("shell commands");
  });

  it("undoes a turn and says what was put back and what was left", async () => {
    render(<TurnChangesPanel peko="mochi" turns={[TURN, EARLIER]} onClose={() => {}} now={NOW} />);
    await act(async () => {
      fireEvent.click(screen.getAllByRole("button", { name: /undo/i })[1]);
    });
    expect(mutateAsync).toHaveBeenCalledWith({ name: "mochi", turn: "run-1" });
    const result = screen.getByTestId("turn-changes-result");
    expect(result).toHaveTextContent("Put back 1 file.");
    expect(result).toHaveTextContent("Left kb/new.md alone: changed since");
  });

  it("closes", () => {
    const onClose = vi.fn();
    render(<TurnChangesPanel peko="mochi" turns={[TURN]} onClose={onClose} now={NOW} />);
    fireEvent.click(screen.getByRole("button", { name: /hide/i }));
    expect(onClose).toHaveBeenCalled();
  });
});
