// The browser you share with your pekos (runtime ADR-163), in Settings.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const sharedBrowser = vi.fn();
const principalBrowser = vi.fn();
vi.mock("../lib/api", () => ({
  sharedBrowser: (...args: unknown[]) => sharedBrowser(...args),
  principalBrowser: (...args: unknown[]) => principalBrowser(...args),
}));

import SharedBrowserSetting from "../components/SharedBrowserSetting";
import type { SharedBrowser } from "../types";

const NOW: SharedBrowser = {
  available: true,
  pekos: [
    { name: "ada", shared: true },
    { name: "nova", shared: false },
  ],
  kept_sites: ["mybank.com"],
  windows: true,
  open: false,
  signing_in: false,
};

const show = () =>
  render(
    <QueryClientProvider client={new QueryClient()}>
      <SharedBrowserSetting />
    </QueryClientProvider>,
  );

beforeEach(() => {
  sharedBrowser.mockReset().mockResolvedValue(NOW);
  principalBrowser.mockReset().mockResolvedValue({ shared: true });
});

describe("SharedBrowserSetting", () => {
  it("opens the browser, and keeps a site back or lets it go", async () => {
    show();
    fireEvent.click(await screen.findByTestId("shared-browser-show"));
    await waitFor(() => expect(sharedBrowser).toHaveBeenCalledWith("show"));

    const site = screen.getByTestId("shared-browser-site");
    await waitFor(() => expect(screen.getByRole("button", { name: "Remove" })).toBeEnabled());
    fireEvent.change(site, { target: { value: " mail.example " } });
    fireEvent.submit(site);
    await waitFor(() =>
      expect(sharedBrowser).toHaveBeenCalledWith("keep_site", { site: "mail.example", keep: true }),
    );
    await waitFor(() => expect(site).toHaveValue(""));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() =>
      expect(sharedBrowser).toHaveBeenCalledWith("keep_site", { site: "mybank.com", keep: false }),
    );
  });

  it("has a peko share it", async () => {
    show();
    const nova = await screen.findByRole("switch", { name: "nova" });
    expect(screen.getByRole("switch", { name: "ada" })).toBeChecked();
    expect(nova).not.toBeChecked();
    fireEvent.click(nova);
    await waitFor(() => expect(principalBrowser).toHaveBeenCalledWith("nova", "local", "share", { shared: true }));
  });

  it("downloads a browser when there is none", async () => {
    const install = { running: false, error: null };
    sharedBrowser.mockResolvedValue({ ...NOW, available: false, install });
    const { unmount } = show();
    fireEvent.click(await screen.findByTestId("shared-browser-download"));
    await waitFor(() => expect(sharedBrowser).toHaveBeenCalledWith("install"));
    expect(screen.queryByTestId("shared-browser-show")).toBeNull();
    unmount();

    const running = { running: true, done_bytes: 50, total_bytes: 200 };
    sharedBrowser.mockResolvedValue({ ...NOW, available: false, install: running });
    show();
    expect(await screen.findByText(/25/)).toBeInTheDocument();
  });

  it("offers only Done while you sign in, and no window without a screen", async () => {
    sharedBrowser.mockResolvedValue({ ...NOW, signing_in: true });
    const { unmount } = show();
    fireEvent.click(await screen.findByTestId("shared-browser-done"));
    expect(screen.queryByTestId("shared-browser-show")).toBeNull();
    await waitFor(() => expect(sharedBrowser).toHaveBeenCalledWith("sign_in_done"));
    unmount();

    sharedBrowser.mockResolvedValue({ ...NOW, windows: false });
    show();
    await screen.findByTestId("shared-browser-kept");
    expect(screen.queryByTestId("shared-browser-show")).toBeNull();
  });
});
