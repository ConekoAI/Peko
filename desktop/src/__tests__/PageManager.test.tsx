import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import PageManager, { LocalPreview, PageApproval } from "../components/PageManager";

const { invoke, openUrl } = vi.hoisted(() => ({ invoke: vi.fn(), openUrl: vi.fn() }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const page = { url: "https://demo-123.peko.page/", state: "live", bytes: 10 };
const check = { review: "Anyone with this link can read index.html", digest: "abc" };

describe("Static pages", () => {
  beforeEach(() => { invoke.mockReset(); openUrl.mockReset(); });

  it("sends only the selected file and confirms the exact review before returning the link", async () => {
    invoke.mockResolvedValueOnce({ pages: [], publishing: true })
      .mockResolvedValueOnce(check).mockResolvedValueOnce({ page });
    render(<PageManager path="/copy.html" close={vi.fn()} />);
    fireEvent.change(await screen.findByRole("textbox"), { target: { value: "demo" } });
    fireEvent.click(screen.getByText("Review files"));
    expect(await screen.findByText(check.review)).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith("page_publish", { path: "/copy.html", slug: "demo" });
    fireEvent.click(screen.getByRole("button", { name: "Put online" }));
    expect(await screen.findByText(page.url)).toBeInTheDocument();
    expect(invoke).toHaveBeenLastCalledWith("page_publish", { path: "/copy.html", slug: "demo", confirm: "abc" });
  });

  it("previews a ZIP locally without a publishing account and checks the preview URL", async () => {
    const url = "http://" + "b".repeat(32) + ".localhost:43210/";
    invoke.mockResolvedValueOnce({ preview: url });
    const { rerender } = render(<LocalPreview path="/files/game.zip" />);
    fireEvent.click(screen.getByText("Preview locally"));
    await waitFor(() => expect(openUrl).toHaveBeenCalledWith(url));
    expect(invoke).toHaveBeenCalledWith("page_preview", { path: "/files/game.zip", spa: false });
    rerender(<LocalPreview url="https://example.org/" />);
    fireEvent.click(screen.getByText("Preview locally"));
    await screen.findByRole("alert");
    expect(openUrl).toHaveBeenCalledTimes(1);
    rerender(<PageApproval reason={check.review + "\nLocal preview (10 min): " + url} />);
    fireEvent.click(screen.getByText("Preview locally"));
    expect(openUrl).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it("includes opt-in SPA routing when reviewing and confirming a ZIP", async () => {
    invoke.mockResolvedValueOnce({ pages: [], publishing: true })
      .mockResolvedValueOnce(check).mockResolvedValueOnce({ page });
    render(<PageManager path="/game.zip" close={vi.fn()} />);
    fireEvent.change(await screen.findByRole("textbox"), { target: { value: "demo" } });
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByText("Review files"));
    await screen.findByText(check.review);
    const args = { path: "/game.zip", slug: "demo", spa: true };
    expect(invoke).toHaveBeenLastCalledWith("page_publish", args);
    fireEvent.click(screen.getByRole("button", { name: "Put online" }));
    await screen.findByText(page.url);
    expect(invoke).toHaveBeenLastCalledWith("page_publish", { ...args, confirm: "abc" });
  });

  it("reviews the chosen version before making it public again", async () => {
    const version = { id: "old", bytes: 10, activatedAt: "2026-10-10" };
    invoke.mockResolvedValueOnce({ pages: [page], publishing: true })
      .mockResolvedValueOnce({ versions: [{ ...version, id: "new", current: true }, version] })
      .mockResolvedValueOnce(check).mockResolvedValueOnce({ page });
    render(<PageManager close={vi.fn()} />);
    fireEvent.click(await screen.findByText("History"));
    fireEvent.click(await screen.findByText("Restore"));
    await screen.findByText(check.review);
    expect(invoke).toHaveBeenLastCalledWith("page_restore", { address: page.url, version: "old" });
    fireEvent.click(screen.getByText("Restore"));
    await screen.findByText(page.url);
    expect(invoke).toHaveBeenLastCalledWith("page_restore", { address: page.url, version: "old", confirm: "abc" });
  });

  it("drops a stale review after a failed replacement", async () => {
    invoke.mockResolvedValueOnce({ pages: [page], publishing: true })
      .mockResolvedValueOnce(check).mockRejectedValueOnce("Changed");
    render(<PageManager path="/copy.html" close={vi.fn()} />);
    fireEvent.change(await screen.findByRole("combobox"), { target: { value: page.url } });
    fireEvent.click(screen.getByText("Review files"));
    await screen.findByText(check.review);
    fireEvent.click(screen.getByRole("button", { name: "Put online" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Changed");
    expect(invoke).toHaveBeenLastCalledWith("page_publish", { path: "/copy.html", replace: page.url, confirm: "abc" });
    expect(screen.queryByText(check.review)).toBeNull();
  });

  it("allows withdrawal after the pilot closes and lets the owner cancel", async () => {
    invoke.mockResolvedValueOnce({ pages: [page], publishing: false }).mockResolvedValueOnce(check);
    render(<PageManager close={vi.fn()} />);
    fireEvent.click(await screen.findByText("Take offline"));
    fireEvent.click(await screen.findByText("Back"));
    await waitFor(() => expect(screen.getByText(page.url)).toBeInTheDocument());
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith("page_remove", { address: page.url });
  });
});
