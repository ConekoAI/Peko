import { describe, it, expect, vi, beforeEach } from "vitest";

// The stored sign-in records the hub that issued it; the backend sends its
// tokens to that hub only (a share link may name another hub).
const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

import { exchangeOAuthCode, refreshStoredToken, writeActiveFlow } from "../hooks/useRuntimes";

const answer = (status: number, body: unknown) => ({ status, body: JSON.stringify(body) });

describe("the stored sign-in belongs to its hub", () => {
  let stored: string | null;

  beforeEach(() => {
    sessionStorage.clear();
    stored = null;
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      switch (cmd) {
        case "hub_oauth_token":
          return answer(200, { access_token: "a2", refresh_token: "r2", expires_in: 3600 });
        case "credential_set_raw":
          stored = args.rawValue as string;
          return undefined;
        case "credential_get_raw":
          return stored;
        // Runtime ADR-151 §7 A2: the account's place opens first.
        case "person_place_for":
          return { home: "/p/people/acct", switched: false, handle: "maya" };
        // Runtime ADR-151 D2: the engine keeps the sign-in once signed in.
        case "account_sign_in":
          stored = args.bundle as string;
          return { state: "signedIn", account: "acct", handle: "maya" };
        default:
          throw new Error(`unexpected ${cmd}`);
      }
    });
  });

  it("records the hub a sign-in came from", async () => {
    writeActiveFlow({
      verifier: "v",
      state: "s",
      redirectUri: "http://localhost:0/callback",
      baseUrl: "https://pekohub.ai/",
    });
    const result = await exchangeOAuthCode("code", "s");
    expect(JSON.parse(stored!).hub).toBe("https://api.pekohub.ai");
    expect(result.state.state).toBe("signedIn");
    // Nothing was stored by the app itself.
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === "credential_set_raw")).toBe(false);
  });

  it("refreshes at the hub that issued the refresh token, whatever is asked", async () => {
    stored = JSON.stringify({ access_token: "a", refresh_token: "r", hub: "https://hub.example" });
    await refreshStoredToken("https://evil.example");
    const call = invokeMock.mock.calls.find(([cmd]) => cmd === "hub_oauth_token")!;
    expect(call[1].baseUrl).toBe("https://hub.example");
    expect(JSON.parse(stored!).hub).toBe("https://hub.example");
  });
});
