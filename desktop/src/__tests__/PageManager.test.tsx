import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import PageManager from "../components/PageManager";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const page = { url: "https://demo-123.peko.page/", state: "live", bytes: 10 };
const check = { review: "Anyone with this link can read index.html", digest: "abc" };

describe("Static pages", () => {
  beforeEach(() => { invoke.mockReset(); });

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
