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

function show(onDone = vi.fn(), because: string | null = null) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    React.createElement(
      QueryClientProvider,
      { client: qc },
      React.createElement(SignInScreen, { onDone, because }),
    ),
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
  // Runtime ADR-151 §9: the engine signed the person out; the screen says why.
  it("says why the person was signed out", () => {
    show(vi.fn(), "not_on_list");
    expect(screen.getByTestId("sign-in-screen-because")).toHaveTextContent(
      "this computer isn't on your account's devices",
    );
  });

  it("says nothing when the person logged out themselves", () => {
    show();
    expect(screen.queryByTestId("sign-in-screen-because")).toBeNull();
  });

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

  // Runtime ADR-151 §8 R1: no recovery-key step after signing in; the key is in Settings.
  it("opens the app once signed in, offering no recovery key", async () => {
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
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("button", { name: "Not now" })).toBeNull();
    expect(personLogOutMock).not.toHaveBeenCalled();
  });
});
