import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, fireEvent, act, waitFor } from "@testing-library/react";
import React from "react";

// Runtime ADR-151 §7 A3: the screen people log in from.
const runOAuthFlowMock = vi.fn();
vi.mock("../hooks/useRuntimes", () => ({
  runOAuthFlow: (opts: unknown) => runOAuthFlowMock(opts),
  afterPekohubSignIn: async () => undefined,
}));

const personUseLocalMock = vi.fn();
const accountDevicesMock = vi.fn();
const personLogOutMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  personUseLocal: () => personUseLocalMock(),
  personLogOut: () => personLogOutMock(),
  accountDevices: () => accountDevicesMock(),
  hubAccount: async () => null,
  localPerson: async () => null,
}));

vi.mock("../hooks/useSettings", () => ({
  useSettings: () => ({ data: [] }),
}));

vi.mock("../components/TitleBar", () => ({ default: () => null }));

import SignInScreen from "../components/setup/SignInScreen";

function show(onDone = vi.fn()) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    React.createElement(QueryClientProvider, { client: qc }, React.createElement(SignInScreen, { onDone })),
  );
  return onDone;
}

beforeEach(() => {
  runOAuthFlowMock.mockReset();
  personUseLocalMock.mockReset().mockResolvedValue("/u/.peko/people/local");
  personLogOutMock.mockReset().mockResolvedValue(undefined);
  accountDevicesMock.mockReset().mockResolvedValue(null);
  localStorage.clear();
});

describe("SignInScreen", () => {
  it("opens the app once signed in", async () => {
    runOAuthFlowMock.mockResolvedValue({
      hub: "https://api.pekohub.ai",
      token: "tok",
      bundle: "{}",
      state: { state: "signedIn", account: "acct", handle: "miz" },
      switched: true,
    });
    const onDone = show();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-screen-sign-in"));
    });
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(personLogOutMock).not.toHaveBeenCalled();
  });

  it("uses Peko without an account", async () => {
    const onDone = show();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-screen-local"));
    });
    expect(personUseLocalMock).toHaveBeenCalledTimes(1);
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it("leaves nobody logged in when a sign-in fails", async () => {
    runOAuthFlowMock.mockRejectedValue(new Error("PekoHub did not take the sign-in"));
    const onDone = show();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-screen-sign-in"));
    });
    expect(await screen.findByText(/did not take the sign-in/)).toBeInTheDocument();
    await waitFor(() => expect(personLogOutMock).toHaveBeenCalledTimes(1));
    expect(onDone).not.toHaveBeenCalled();
  });

  // A first sign-in is offered a recovery key; "Not now" closes the offer
  // and opens the app, the person still signed in.
  it("opens the app when the recovery key offer is put off", async () => {
    accountDevicesMock.mockResolvedValue({ onList: true, account: "acct", devices: [] });
    runOAuthFlowMock.mockResolvedValue({
      hub: "https://api.pekohub.ai",
      token: "tok",
      bundle: "{}",
      state: { state: "signedIn", account: "acct", handle: "miz" },
      switched: true,
    });
    const onDone = show();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-screen-sign-in"));
    });
    const notNow = await screen.findByRole("button", { name: "Not now" });
    expect(onDone).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(notNow);
    });
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(personLogOutMock).not.toHaveBeenCalled();
  });
});
