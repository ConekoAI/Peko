// Runtime ADR-111: a computer signed in but not on its account's devices
// says so above every page, and opens Settings where it joins.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const accountDevicesMock = vi.fn();
const identityCodeMock = vi.fn();
vi.mock("../lib/api", () => ({
  accountDevices: () => accountDevicesMock(),
  identityCode: (of: string) => identityCodeMock(of),
}));
const openSettingsMock = vi.fn();
vi.mock("../lib/settingsModal", () => ({ openSettings: (tab: string) => openSettingsMock(tab) }));

import DeviceListBanner from "../components/DeviceListBanner";
import { IdentityCodeRow } from "../components/IdentityCode";

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

const base = { runtime: "did:key:zDesk", devices: [], security: [] };

describe("DeviceListBanner", () => {
  beforeEach(() => {
    accountDevicesMock.mockReset();
    openSettingsMock.mockClear();
  });

  it("asks a signed-in computer that is not on the list to join, and goes there", async () => {
    accountDevicesMock.mockResolvedValue({ ...base, account: "user:hub:a", onList: false });
    wrap(<DeviceListBanner />);
    fireEvent.click(await screen.findByTestId("device-list-banner-join"));
    expect(openSettingsMock).toHaveBeenCalledWith("devices");
  });

  // Runtime ADR-152 D8: PekoHub no longer knows this computer.
  it("asks a computer PekoHub forgot to sign in again or be removed here", async () => {
    accountDevicesMock.mockResolvedValue({
      ...base,
      account: "user:hub:maya",
      onList: true,
      removed: { how: "forgotten", at: "2026-12-12T10:00:00Z" },
    });
    const signIn = vi.fn();
    window.addEventListener("peko:pekohub-sign-in", signIn);
    wrap(<DeviceListBanner />);
    const banner = await screen.findByTestId("computer-removed-banner");
    expect(banner).toHaveTextContent("PekoHub removed this computer");
    fireEvent.click(screen.getByTestId("computer-removed-remove"));
    expect(openSettingsMock).toHaveBeenCalledWith("devices");
    fireEvent.click(screen.getByTestId("computer-removed-sign-in"));
    window.removeEventListener("peko:pekohub-sign-in", signIn);
  });

  it("says a code is needed when another device removed this computer", async () => {
    accountDevicesMock.mockResolvedValue({
      ...base,
      account: "user:hub:maya",
      onList: false,
      removed: { how: "off_list", at: "2026-12-12T10:00:00Z" },
    });
    wrap(<DeviceListBanner />);
    expect(await screen.findByTestId("computer-removed-banner")).toHaveTextContent("with a code");
    expect(screen.queryByTestId("device-list-banner")).toBeNull();
  });

  it("says nothing once it is on the list, or before it signs in", async () => {
    accountDevicesMock.mockResolvedValue({ ...base, account: "user:hub:a", onList: true });
    const { unmount } = wrap(<DeviceListBanner />);
    await vi.waitFor(() => expect(accountDevicesMock).toHaveBeenCalled());
    expect(screen.queryByTestId("device-list-banner")).toBeNull();
    unmount();
    accountDevicesMock.mockResolvedValue({ ...base, account: null, onList: false });
    wrap(<DeviceListBanner />);
    await vi.waitFor(() => expect(accountDevicesMock).toHaveBeenCalledTimes(2));
    expect(screen.queryByTestId("device-list-banner")).toBeNull();
  });
});

describe("IdentityCodeRow (runtime ADR-112)", () => {
  it("shows the code this computer holds, or says it has met none", async () => {
    identityCodeMock.mockResolvedValueOnce({ of: "peko:hub:h1", code: "10000 20000 30000 40000 50000 60000" });
    const { unmount } = wrap(<IdentityCodeRow of="peko:hub:h1" label="Code" testId="c" />);
    expect(await screen.findByTestId("c-value")).toHaveTextContent("10000 20000 30000 40000 50000 60000");
    expect(identityCodeMock).toHaveBeenCalledWith("peko:hub:h1");
    unmount();
    identityCodeMock.mockResolvedValueOnce({ of: "peko:hub:h2" });
    wrap(<IdentityCodeRow of="peko:hub:h2" label="Code" unknown="Not met yet" testId="d" />);
    expect(await screen.findByTestId("d")).toHaveTextContent("Not met yet");
  });
});
