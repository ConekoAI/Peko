// In-app updates: a download icon in the title bar while a newer Peko
// Desktop exists, and a row under Settings → About to ask for one.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { QueryClient, QueryClientProvider, focusManager } from "@tanstack/react-query";
import type { ReactNode } from "react";

type Status = { current: string; available: string | null; canInstall: boolean };
const checkMock = vi.fn(async (): Promise<Status> => ({ current: "0.1.5", available: null, canInstall: true }));
const installMock = vi.fn((): Promise<void> => new Promise(() => {}));
vi.mock("../lib/api", () => ({
  DOWNLOAD_PAGE_URL: "https://pekohub.ai/download",
  updateCheck: () => checkMock(),
  updateInstall: () => installMock(),
}));
const openUrlMock = vi.fn();
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (url: string) => openUrlMock(url) }));
let progress: ((event: { payload: { downloaded: number; total: number | null } }) => void) | null = null;
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_name: string, handler: typeof progress) => {
    progress = handler;
    return () => {
      progress = null;
    };
  }),
}));

import UpdateButton, { UpdateRow } from "../components/AppUpdate";

function wrap(node: ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>);
}

const offer = (over: Partial<Status> = {}) =>
  checkMock.mockResolvedValue({ current: "0.1.5", available: "0.1.6", canInstall: true, ...over });

/** Hover the title bar's icon and read what its tooltip says. */
async function hoverButton() {
  const button = await screen.findByTestId("update-button");
  fireEvent.mouseEnter(button.parentElement!);
  return { button, tip: screen.getByTestId("update-tooltip") };
}

beforeEach(() => {
  localStorage.clear();
  checkMock.mockReset();
  checkMock.mockResolvedValue({ current: "0.1.5", available: null, canInstall: true });
  installMock.mockReset();
  installMock.mockImplementation(() => new Promise(() => {}));
  openUrlMock.mockClear();
  progress = null;
});

describe("UpdateButton (title bar)", () => {
  it("shows nothing when this is the newest version", async () => {
    wrap(<UpdateButton />);
    await waitFor(() => expect(checkMock).toHaveBeenCalled());
    expect(screen.queryByTestId("update-button")).toBeNull();
  });

  it("shows nothing when the check fails", async () => {
    checkMock.mockRejectedValue(new Error("Couldn't check for updates: offline"));
    wrap(<UpdateButton />);
    await waitFor(() => expect(checkMock).toHaveBeenCalled());
    expect(screen.queryByTestId("update-button")).toBeNull();
  });

  it("explains itself in a tooltip, without naming the engine", async () => {
    offer();
    wrap(<UpdateButton />);
    expect(screen.queryByTestId("update-tooltip")).toBeNull();
    const { button, tip } = await hoverButton();
    expect(button).toHaveAccessibleName("Update and restart");
    expect(tip).toHaveTextContent("Update and restart");
    expect(tip).toHaveTextContent("Peko Desktop 0.1.6 is available");
    expect(tip.textContent).not.toMatch(/runtime|daemon|engine|sidecar/i);
    expect(installMock).not.toHaveBeenCalled();

    fireEvent.mouseLeave(button.parentElement!);
    expect(screen.queryByTestId("update-tooltip")).toBeNull();
  });

  it("starts updating on the first click, and shows how far along it is", async () => {
    offer();
    wrap(<UpdateButton />);
    const { button, tip } = await hoverButton();
    fireEvent.click(button);
    expect(installMock).toHaveBeenCalledTimes(1);
    expect(button).toHaveAccessibleName("Downloading…");
    expect(tip).toHaveTextContent("Downloading…");

    // A second click while it runs starts nothing new.
    fireEvent.click(button);
    expect(installMock).toHaveBeenCalledTimes(1);

    await waitFor(() => expect(progress).not.toBeNull());
    act(() => progress?.({ payload: { downloaded: 250, total: 1000 } }));
    expect(button).toHaveAccessibleName("Downloading… 25%");
    act(() => progress?.({ payload: { downloaded: 1000, total: 1000 } }));
    expect(button).toHaveAccessibleName("Installing…");
  });

  it("points to the download page when the update doesn't go through", async () => {
    offer();
    installMock.mockRejectedValue(new Error("The update couldn't be installed"));
    wrap(<UpdateButton />);
    const { button } = await hoverButton();
    fireEvent.click(button);
    expect(await screen.findByText(/didn't go through/)).toBeInTheDocument();
    expect(button).toHaveAccessibleName("Open the download page");
    fireEvent.click(button);
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/download");
    expect(installMock).toHaveBeenCalledTimes(1);
  });

  it("shows a release made while the app was open once the window is back", async () => {
    const start = new Date("2026-12-04T09:00:00Z");
    vi.useFakeTimers({ toFake: ["Date"], now: start });
    try {
      wrap(<UpdateButton />);
      await waitFor(() => expect(checkMock).toHaveBeenCalledTimes(1));
      expect(screen.queryByTestId("update-button")).toBeNull();

      // The person comes back within the hour: no new check.
      offer();
      act(() => {
        focusManager.setFocused(false);
        focusManager.setFocused(true);
      });
      expect(checkMock).toHaveBeenCalledTimes(1);

      // Back after the Mac slept through a release: it is asked again.
      vi.setSystemTime(new Date(start.getTime() + 2 * 60 * 60 * 1000));
      act(() => {
        focusManager.setFocused(false);
        focusManager.setFocused(true);
      });
      expect(await screen.findByTestId("update-button")).toBeInTheDocument();
      expect(checkMock).toHaveBeenCalledTimes(2);
    } finally {
      focusManager.setFocused(undefined);
      vi.useRealTimers();
    }
  });

  it("opens the download page where the app can't replace itself", async () => {
    offer({ canInstall: false });
    wrap(<UpdateButton />);
    const { button, tip } = await hoverButton();
    expect(button).toHaveAccessibleName("Open the download page");
    expect(tip).toHaveTextContent("Peko Desktop 0.1.6 is available");
    fireEvent.click(button);
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/download");
    expect(installMock).not.toHaveBeenCalled();
  });
});

describe("Settings → About: updates", () => {
  it("says how a check went only once it was asked for", async () => {
    wrap(<UpdateRow />);
    await waitFor(() => expect(checkMock).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("update-row")).toHaveTextContent("Updates");
    expect(screen.queryByText("You have the newest version.")).toBeNull();

    fireEvent.click(await screen.findByRole("button", { name: "Check for updates" }));
    expect(await screen.findByText("You have the newest version.")).toBeInTheDocument();
    expect(checkMock).toHaveBeenCalledTimes(2);
  });

  it("says so when a check that was asked for fails", async () => {
    checkMock.mockRejectedValue(new Error("offline"));
    wrap(<UpdateRow />);
    await waitFor(() => expect(checkMock).toHaveBeenCalledTimes(1));
    expect(screen.queryByText(/Couldn't check for updates/)).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Check for updates" }));
    expect(await screen.findByText(/Couldn't check for updates/)).toBeInTheDocument();
  });

  it("offers the newer version and installs it", async () => {
    offer();
    wrap(<UpdateRow />);
    expect(await screen.findByText("Version 0.1.6 is available.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Update and restart" }));
    expect(installMock).toHaveBeenCalledTimes(1);
    expect(await screen.findByRole("button", { name: "Downloading…" })).toBeDisabled();
  });
});
