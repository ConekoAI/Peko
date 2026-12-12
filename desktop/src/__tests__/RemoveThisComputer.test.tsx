// Runtime ADR-152 D3: the danger zone removes this computer in one action.
import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const computerRemoveMock = vi.fn();
const personLogOutMock = vi.fn();
const accountDevicesMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  computerRemove: (hub: string, discard: boolean) => computerRemoveMock(hub, discard),
  personLogOut: () => personLogOutMock(),
  accountDevices: () => accountDevicesMock(),
}));
vi.mock("../hooks/useSettings", () => ({ useSettings: () => ({ data: [] }) }));

import RemoveThisComputer from "../components/RemoveThisComputer";

function show() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <RemoveThisComputer />
    </QueryClientProvider>,
  );
}

describe("RemoveThisComputer", () => {
  beforeEach(() => {
    computerRemoveMock.mockReset();
    personLogOutMock.mockReset().mockResolvedValue(undefined);
    accountDevicesMock.mockReset().mockResolvedValue({
      account: "user:hub:maya",
      runtime: "did:key:zDesk",
      onList: true,
      devices: [],
      security: [],
    });
  });

  it("is shown only for a computer on an account", async () => {
    accountDevicesMock.mockResolvedValue({ runtime: "did:key:zDesk", onList: false, devices: [], security: [] });
    show();
    await waitFor(() => expect(accountDevicesMock).toHaveBeenCalled());
    expect(screen.queryByTestId("danger-zone")).toBeNull();
  });

  it("removes this computer after asking, and ends signed out", async () => {
    computerRemoveMock.mockResolvedValue({ done: true, unsent: null, localOnly: ["ada"] });
    show();
    fireEvent.click(await screen.findByTestId("remove-this-computer"));
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    await waitFor(() => expect(computerRemoveMock).toHaveBeenCalledWith("https://api.pekohub.ai", false));
    await waitFor(() => expect(personLogOutMock).toHaveBeenCalledTimes(1));
  });

  it("names undelivered messages and goes on only when asked", async () => {
    computerRemoveMock
      .mockResolvedValueOnce({ done: false, unsent: 2, localOnly: [] })
      .mockResolvedValueOnce({ done: true, unsent: null, localOnly: [] });
    show();
    fireEvent.click(await screen.findByTestId("remove-this-computer"));
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    expect(await screen.findByText(/2 message\(s\)/)).toBeInTheDocument();
    expect(personLogOutMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Remove anyway" }));
    await waitFor(() => expect(computerRemoveMock).toHaveBeenLastCalledWith("https://api.pekohub.ai", true));
    await waitFor(() => expect(personLogOutMock).toHaveBeenCalledTimes(1));
  });

  it("says why it could not remove this computer", async () => {
    computerRemoveMock.mockRejectedValue(new Error("[not_signed_in] Sign in to PekoHub first"));
    show();
    fireEvent.click(await screen.findByTestId("remove-this-computer"));
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    expect(await screen.findByTestId("remove-this-computer-error")).toHaveTextContent("Sign in to PekoHub first");
    expect(personLogOutMock).not.toHaveBeenCalled();
  });
});
