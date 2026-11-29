// "What's new": the running version's changelog section, offered in the
// title bar after an update until it has been read once.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";

const build = vi.hoisted(() => ({ version: "0.9.0", notes: "### Added\n\n- **Reactions** on posts." }));
vi.mock("virtual:whats-new", () => build);
vi.mock("../components/chat/Markdown", () => ({
  default: ({ children }: { children: string }) => <div data-testid="notes">{children}</div>,
}));

import WhatsNewButton, { WHATS_NEW_KEY, markWhatsNewRead } from "../components/WhatsNew";
import { changelogSection } from "../lib/changelog";

beforeEach(() => {
  localStorage.clear();
});

describe("WhatsNewButton", () => {
  it("shows after an update and hides once read", () => {
    localStorage.setItem(WHATS_NEW_KEY, "0.8.3");
    const first = render(<WhatsNewButton />);
    fireEvent.click(screen.getByRole("button", { name: "What's new" }));
    const dialog = screen.getByTestId("whats-new-dialog");
    expect(dialog).toHaveTextContent("What's new in Peko 0.9.0");
    expect(screen.getByTestId("notes")).toHaveTextContent("Reactions");
    expect(localStorage.getItem(WHATS_NEW_KEY)).toBe("0.9.0");

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
    expect(screen.queryByRole("button", { name: "What's new" })).toBeNull();
    first.unmount();

    // Read stays read across restarts.
    render(<WhatsNewButton />);
    expect(screen.queryByRole("button", { name: "What's new" })).toBeNull();
  });

  it("is not offered once setup marked this version read", () => {
    markWhatsNewRead();
    render(<WhatsNewButton />);
    expect(screen.queryByRole("button", { name: "What's new" })).toBeNull();
  });

  it("closes on Escape", () => {
    render(<WhatsNewButton />);
    fireEvent.click(screen.getByRole("button", { name: "What's new" }));
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("whats-new-dialog")).toBeNull();
  });
});

describe("changelogSection", () => {
  const changelog = [
    "# Peko Changelog",
    "",
    "## [Unreleased]",
    "",
    "- next",
    "",
    "## [0.8.3] - 2026-11-29",
    "",
    "### Added",
    "",
    "- providers",
    "",
    "## [0.8.2] - 2026-11-29",
    "",
    "- older",
  ].join("\n");

  it("takes one version's lines up to the next version", () => {
    expect(changelogSection(changelog, "0.8.3")).toBe("### Added\n\n- providers");
    expect(changelogSection(changelog, "0.8.2")).toBe("- older");
  });

  it("is empty for a version the changelog has no section for", () => {
    expect(changelogSection(changelog, "0.8")).toBe("");
    expect(changelogSection(changelog, "1.0.0")).toBe("");
  });
});
