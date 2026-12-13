// Runtime ADR-151 §8/§9: the only device-list banner is another device's
// start-over. Signed in means on the account's devices, so nothing else
// about the list shows above the pages.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const accountDevicesMock = vi.fn();
const identityCodeMock = vi.fn();
const deviceResetStopMock = vi.fn();
vi.mock("../lib/api", () => ({
  accountDevices: () => accountDevicesMock(),
  deviceResetStop: () => deviceResetStopMock(),
  identityCode: (of: string) => identityCodeMock(of),
}));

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
  });

  // Runtime ADR-151 §8 R2: a reset waits; any device stops it.
  it("warns of a reset another device asked for, and stops it", async () => {
    deviceResetStopMock.mockResolvedValue(undefined);
    accountDevicesMock.mockResolvedValue({
      ...base,
      account: "user:hub:a",
      onList: true,
      reset: { name: "Laptop", requestedAt: "2026-12-12T10:00:00Z", dueAt: "2026-12-19T10:00:00Z", mine: false },
    });
    wrap(<DeviceListBanner />);
    expect(await screen.findByText(/being started over from Laptop/)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("device-reset-stop"));
    await vi.waitFor(() => expect(deviceResetStopMock).toHaveBeenCalledTimes(1));
  });

  it("says nothing else about the list", async () => {
    for (const view of [
      { ...base, account: "user:hub:a", onList: true },
      { ...base, account: "user:hub:a", onList: false },
      { ...base, account: null, onList: false },
      { ...base, account: "user:hub:a", onList: true, removed: { how: "forgotten", at: "2026-12-12T10:00:00Z" } },
      {
        ...base,
        account: "user:hub:a",
        onList: false,
        reset: { name: "Laptop", requestedAt: "2026-12-12T10:00:00Z", dueAt: "2026-12-19T10:00:00Z", mine: true },
      },
    ]) {
      accountDevicesMock.mockReset().mockResolvedValue(view);
      const { container, unmount } = wrap(<DeviceListBanner />);
      await vi.waitFor(() => expect(accountDevicesMock).toHaveBeenCalled());
      expect(container).toBeEmptyDOMElement();
      unmount();
    }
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
