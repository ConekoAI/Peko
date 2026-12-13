// Runtime ADR-151 §9: signed in with this computer on the account's
// devices, or logged out. When the engine signs the person out, the app
// logs them out to the sign-in screen.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const accountMock = vi.fn();
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => accountMock(),
}));
const personLogOutMock = vi.fn();
vi.mock("../lib/api", () => ({ personLogOut: () => personLogOutMock() }));

import SignedOutWatch from "../components/SignedOutWatch";

function wrap() {
  const qc = new QueryClient();
  const spy = vi.spyOn(qc, "invalidateQueries");
  render(
    <QueryClientProvider client={qc}>
      <SignedOutWatch />
    </QueryClientProvider>,
  );
  return spy;
}

describe("SignedOutWatch", () => {
  beforeEach(() => {
    personLogOutMock.mockReset().mockResolvedValue(undefined);
  });

  it("logs the person out once the engine signed them out", async () => {
    accountMock.mockReturnValue({ data: { id: "a", name: "Maya", signedOut: true } });
    const invalidate = wrap();
    await waitFor(() => expect(personLogOutMock).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ["app-setup"] }));
  });

  it("leaves a signed-in person, and the no-account person, alone", async () => {
    accountMock.mockReturnValue({ data: { id: "a", name: "Maya", signedOut: false } });
    wrap();
    accountMock.mockReturnValue({ data: null });
    wrap();
    await new Promise((r) => setTimeout(r, 20));
    expect(personLogOutMock).not.toHaveBeenCalled();
  });
});
