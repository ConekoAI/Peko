import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, fireEvent, act, waitFor } from "@testing-library/react";
import React from "react";

// Mutable signals for the hooks ProfileMenu consumes. Each test
// reassigns these to control the component's view of PekoHub state.
const usePekohubBundleMock = vi.fn();
const usePekohubLogoutMock = vi.fn();
const useLogOutMock = vi.fn();
const runOAuthFlowMock = vi.fn();
const afterSignInMock = vi.fn();
const useSettingsMock = vi.fn();

vi.mock("../hooks/useRuntimes", () => ({
  usePekohubBundle: () => usePekohubBundleMock(),
  usePekohubLogout: () => usePekohubLogoutMock(),
  useLogOut: () => useLogOutMock(),
  runOAuthFlow: (opts: unknown) => runOAuthFlowMock(opts),
  afterPekohubSignIn: (qc: unknown) => afterSignInMock(qc),
}));

const hubAccountMock = vi.fn();
const localPersonMock = vi.fn();
const accountSignInMock = vi.fn();
const accountSignInCodeMock = vi.fn();
const accountSignInCancelMock = vi.fn();
const personPlaceBackMock = vi.fn();
const accountSignInRecoveryMock = vi.fn();
const accountSignInWaitMock = vi.fn();
const accountSignInStartOverMock = vi.fn();
const deviceResetStopMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  accountSignInRecovery: (key: string) => accountSignInRecoveryMock(key),
  accountSignIn: (...args: unknown[]) => accountSignInMock(...args),
  accountSignInCode: (code: string) => accountSignInCodeMock(code),
  accountSignInCancel: () => accountSignInCancelMock(),
  accountSignInWait: (again: boolean) => accountSignInWaitMock(again),
  accountSignInStartOver: () => accountSignInStartOverMock(),
  deviceResetStop: () => deviceResetStopMock(),
  personPlaceBack: (before: unknown, created: string[]) => personPlaceBackMock(before, created),
  hubAccount: (hub: string) => hubAccountMock(hub),
  localPerson: () => localPersonMock(),
  // The spy resolves; a `{ reject }` answer is thrown here, the way Tauri's
  // `invoke` rejects (with the message string).
}));

vi.mock("../hooks/useSettings", () => ({
  useSettings: () => useSettingsMock(),
}));

// Mock useNavigate so the test doesn't need a real router.
const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
}));

import ProfileMenu from "../components/ProfileMenu";

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return ({ children }: { children: React.ReactNode }) =>
    React.createElement(QueryClientProvider, { client: qc }, children);
}

function defaultSettings() {
  return {
    data: [
      { key: "pekohub.base_url", value: "https://pekohub.org" },
      { key: "pekohub.oauth_scope", value: "runtimes:read" },
    ],
  };
}

/** What the browser step hands on, with the engine's answer. */
function signedInWith(state: string, extra: Record<string, unknown> = {}) {
  return {
    hub: "https://api.pekohub.ai",
    token: "tok",
    bundle: '{"access_token":"tok"}',
    state: { state, account: "acct", handle: "miz", ...extra },
    switched: false,
  };
}

function defaultBundle() {
  return { isPending: false, data: null };
}

beforeEach(() => {
  usePekohubBundleMock.mockReturnValue(defaultBundle());
  usePekohubLogoutMock.mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  });
  useLogOutMock.mockReturnValue({ mutate: vi.fn(), isPending: false });
  runOAuthFlowMock.mockReset();
  afterSignInMock.mockReset();
  hubAccountMock.mockReset();
  hubAccountMock.mockResolvedValue(null);
  localPersonMock.mockReset();
  localPersonMock.mockRejectedValue(new Error("no runtime in this test"));
  navigateMock.mockReset();
  useSettingsMock.mockReturnValue(defaultSettings());
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("ProfileMenu", () => {
  it("renders skeleton in loading state", () => {
    usePekohubBundleMock.mockReturnValue({ isPending: true, data: null });
    const wrapper = makeWrapper();
    const { container } = render(<ProfileMenu />, { wrapper });
    const btn = screen.getByRole("button", { name: /PekoHub account menu/i });
    expect(btn).toBeDisabled();
    expect(container.querySelector(".animate-pulse")).not.toBeNull();
  });

  it("signed-out: avatar carries Sign-in title", () => {
    usePekohubBundleMock.mockReturnValue({ isPending: false, data: null });
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });
    const btn = screen.getByRole("button", { name: /PekoHub account menu/i });
    expect(btn).toHaveAttribute("title", "Sign in to PekoHub");
    expect(btn).not.toBeDisabled();
  });

  it("signed-out: clicking the avatar opens dropdown with Sign-in button", () => {
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    expect(screen.queryByTestId("pekohub-signin")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    expect(screen.getByTestId("pekohub-signin")).toBeInTheDocument();
    // Runtime ADR-151 §7 A3: the no-account person logs out too.
    expect(screen.getByTestId("log-out")).toBeInTheDocument();
    expect(screen.getByText("PekoHub · not signed in")).toBeInTheDocument();
  });

  it("clicking Sign in calls runOAuthFlow with the configured baseUrl/scope", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("signedIn"));
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
      // Allow the awaited runOAuthFlow to settle.
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(runOAuthFlowMock).toHaveBeenCalledTimes(1);
    // The configured website address (`pekohub.org`) reaches the API host.
    expect(runOAuthFlowMock).toHaveBeenCalledWith({
      baseUrl: "https://api.pekohub.ai",
      scope: "runtimes:read",
    });
    // The stored sign-in is re-read, so the menu shows it without a restart.
    expect(afterSignInMock).toHaveBeenCalledTimes(1);
  });

  // Runtime ADR-151 D1: the engine's refusal reaches the person as it is.
  it("says why the engine refused a sign-in", async () => {
    runOAuthFlowMock.mockRejectedValue(
      new Error("[other_account] This place belongs to @rlsn. Sign in as @rlsn here."),
    );
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(await screen.findByText(/This place belongs to @rlsn/)).toBeInTheDocument();
    expect(afterSignInMock).not.toHaveBeenCalled();
  });

  // Runtime ADR-151 D2: this computer joins the account's list on the spot.
  it("asks for a code from one of your devices, and is signed in once added", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsCode"));
    accountSignInCodeMock.mockRejectedValueOnce("No device answered. Check the code.");
    accountSignInCodeMock.mockResolvedValueOnce({ state: "signedIn", account: "acct", handle: "miz" });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    expect(await screen.findByText("Add this computer to @miz")).toBeInTheDocument();
    expect(afterSignInMock).not.toHaveBeenCalled();
    fireEvent.change(screen.getByTestId("sign-in-code"), { target: { value: "abcd-efgh-jkmn" } });
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-code-go"));
    });
    // A wrong code leaves the sign-in waiting, and says why.
    expect(await screen.findByText(/No device answered/)).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-code-go"));
    });
    expect(accountSignInCodeMock).toHaveBeenLastCalledWith("abcd-efgh-jkmn");
    await waitFor(() => expect(screen.queryByTestId("sign-in-code")).toBeNull());
    expect(afterSignInMock).toHaveBeenCalledTimes(1);
  });

  // Runtime ADR-151 D3: no device at hand, the recovery key adds this one.
  it("finishes with the recovery key in place of a code", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsCode"));
    accountSignInRecoveryMock.mockResolvedValue({ state: "signedIn", account: "acct", handle: "miz" });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    fireEvent.click(await screen.findByTestId("sign-in-use-recovery"));
    fireEvent.change(screen.getByTestId("sign-in-recovery-key"), { target: { value: "abcd efgh" } });
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-code-go"));
    });
    expect(accountSignInRecoveryMock).toHaveBeenCalledWith("abcd efgh");
    await waitFor(() => expect(afterSignInMock).toHaveBeenCalledTimes(1));
  });

  it("stopping at the code undoes the sign-in", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsCode"));
    accountSignInCancelMock.mockResolvedValue(undefined);
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    await screen.findByTestId("sign-in-code");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    });
    expect(accountSignInCancelMock).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("sign-in-code")).toBeNull();
    expect(afterSignInMock).not.toHaveBeenCalled();
  });

  // Runtime ADR-151 §7 A2: a sign-in that opened another place and stopped
  // goes back to the place it left, and the empty place it made goes.
  it("stopping at the code goes back to the place the sign-in left", async () => {
    runOAuthFlowMock.mockResolvedValue({
      ...signedInWith("needsCode"),
      switched: true,
      cameFrom: { before: { name: "acct-rlsn", loggedOut: false }, created: ["acct-miz"] },
    });
    accountSignInCancelMock.mockResolvedValue(undefined);
    personPlaceBackMock.mockReset().mockResolvedValue(undefined);
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    await screen.findByTestId("sign-in-code");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    });
    expect(accountSignInCancelMock).toHaveBeenCalled();
    expect(personPlaceBackMock).toHaveBeenCalledWith({ name: "acct-rlsn", loggedOut: false }, ["acct-miz"]);
  });

  // Runtime ADR-153: a computer not on the list shows a number to enter on a
  // device that is, and is signed in once that device approves it.
  it("shows the number to approve on another device, then signs in", async () => {
    runOAuthFlowMock.mockResolvedValue(
      signedInWith("needsApproval", { number: "47", devices: [{ name: "Maya's iPhone", kind: "phone" }] }),
    );
    let approve: (v: unknown) => void = () => {};
    accountSignInWaitMock.mockReset().mockReturnValueOnce(new Promise((resolve) => (approve = resolve)));
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    expect(await screen.findByTestId("sign-in-number")).toHaveTextContent("47");
    expect(screen.getByText(/Maya's iPhone/)).toBeInTheDocument();
    expect(afterSignInMock).not.toHaveBeenCalled();
    await act(async () => {
      approve({ state: "signedIn", account: "acct", handle: "miz" });
    });
    await waitFor(() => expect(afterSignInMock).toHaveBeenCalled());
    expect(accountSignInWaitMock).toHaveBeenCalledWith(false);
  });

  // Runtime ADR-151 §8 R2: none of the devices is left.
  it("starts over after saying what happens, and ends signed out", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsApproval", { number: "47" }));
    accountSignInWaitMock.mockReset().mockReturnValue(new Promise(() => {}));
    accountSignInCancelMock.mockReset().mockResolvedValue(undefined);
    accountSignInStartOverMock.mockReset().mockResolvedValue({ state: "startingOver", dueAt: "2026-12-19T10:00:00Z" });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    fireEvent.click(await screen.findByTestId("sign-in-no-devices"));
    expect(screen.getByText(/your contacts are told once/)).toBeInTheDocument();
    expect(screen.getByText(/not signed in here/)).toBeInTheDocument();
    expect(accountSignInStartOverMock).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-start-over-go"));
    });
    expect(accountSignInStartOverMock).toHaveBeenCalledTimes(1);
    // ADR-151 §8 R2: the date, and the sign-in ends: nothing in between.
    expect(await screen.findByTestId("sign-in-starting-over")).toBeInTheDocument();
    expect(screen.getByText(/start over on/)).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-starting-over-done"));
    });
    expect(accountSignInCancelMock).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("sign-in-starting-over")).toBeNull();
    expect(afterSignInMock).not.toHaveBeenCalled();
  });

  it("does not start over after all, and asks the devices again", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("startingOver", { dueAt: "2026-12-19T10:00:00Z" }));
    deviceResetStopMock.mockReset().mockResolvedValue(undefined);
    accountSignInWaitMock
      .mockReset()
      .mockResolvedValueOnce({ state: "needsApproval", number: "31" })
      .mockReturnValue(new Promise(() => {}));
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    await act(async () => {
      fireEvent.click(await screen.findByTestId("sign-in-starting-over-stop"));
    });
    expect(deviceResetStopMock).toHaveBeenCalledTimes(1);
    expect(accountSignInWaitMock).toHaveBeenCalledWith(true);
    expect(await screen.findByTestId("sign-in-number")).toHaveTextContent("31");
  });

  it("an ask that ended offers to ask again", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsApproval", { number: "47" }));
    accountSignInWaitMock
      .mockReset()
      .mockResolvedValueOnce({ state: "needsApproval", ended: "Declined on Office PC." })
      .mockResolvedValueOnce({ state: "needsApproval", number: "12" })
      .mockReturnValue(new Promise(() => {}));
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    expect(await screen.findByText("Declined on Office PC.")).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-ask-again"));
    });
    expect(accountSignInWaitMock).toHaveBeenCalledWith(true);
    expect(await screen.findByTestId("sign-in-number")).toHaveTextContent("12");
  });

  // Runtime ADR-151 D5: a local folder's pekos come along only if you say so.
  it("asks before a local folder's pekos come along", async () => {
    runOAuthFlowMock.mockResolvedValue(signedInWith("needsDecision", { pekos: 2 }));
    accountSignInMock.mockResolvedValue({ state: "signedIn", account: "acct", handle: "miz" });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    await act(async () => {
      fireEvent.click(screen.getByTestId("pekohub-signin"));
    });
    expect(await screen.findByText("Bring your pekos to @miz?")).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByTestId("sign-in-bring"));
    });
    expect(accountSignInMock).toHaveBeenCalledWith(
      "https://api.pekohub.ai",
      "tok",
      '{"access_token":"tok"}',
      true,
    );
    await waitFor(() => expect(afterSignInMock).toHaveBeenCalledTimes(1));
  });

  it("shows signing-in indicator while runOAuthFlow is pending", () => {
    // Never-resolving promise — keeps the component in signing-in state.
    runOAuthFlowMock.mockReturnValue(new Promise(() => {}));
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    fireEvent.click(screen.getByTestId("pekohub-signin"));

    expect(
      screen.getByText(/Waiting for PekoHub to redirect you back/),
    ).toBeInTheDocument();
  });

  it("a sign-in that waits can be started again; the old attempt's end says nothing", async () => {
    let rejectFirst: (e: unknown) => void = () => {};
    runOAuthFlowMock
      .mockReturnValueOnce(new Promise((_, reject) => { rejectFirst = reject; }))
      .mockResolvedValueOnce(signedInWith("signedIn"));
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    fireEvent.click(screen.getByTestId("pekohub-signin"));
    const again = screen.getByTestId("pekohub-signin");
    expect(again).not.toBeDisabled();
    expect(again).toHaveTextContent("Start sign-in again");

    await act(async () => {
      fireEvent.click(again);
      rejectFirst("a newer sign-in started");
      await Promise.resolve();
    });

    expect(runOAuthFlowMock).toHaveBeenCalledTimes(2);
    expect(afterSignInMock).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/Sign-in failed/)).toBeNull();
  });

  it("a request from elsewhere in the app opens the menu and starts signing in", async () => {
    runOAuthFlowMock.mockReturnValue(new Promise(() => {}));
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });
    await act(async () => {
      window.dispatchEvent(new Event("peko:pekohub-sign-in"));
    });
    expect(runOAuthFlowMock).toHaveBeenCalledTimes(1);
    expect(screen.getByText(/Waiting for PekoHub to redirect you back/)).toBeInTheDocument();
  });

  it("signed-in: the button shows the account's picture, else its initial", async () => {
    usePekohubBundleMock.mockReturnValue({ isPending: false, data: { access_token: "abc" } });
    hubAccountMock.mockResolvedValue({
      handle: "rlsn",
      displayName: null,
      avatar: "data:image/png;base64,iVBORw0KGgo=",
    });
    const { unmount } = render(<ProfileMenu />, { wrapper: makeWrapper() });
    const face = screen.getByTestId("your-face");
    await waitFor(() =>
      expect(face.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,iVBORw0KGgo="),
    );
    expect(screen.getByRole("button", { name: /PekoHub account menu/i })).toHaveAttribute(
      "title",
      "PekoHub · signed in as @rlsn",
    );
    expect(hubAccountMock).toHaveBeenCalledWith("https://api.pekohub.ai");
    unmount();

    hubAccountMock.mockResolvedValue({ handle: "yumo1996", displayName: "Yumo", avatar: null });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    await waitFor(() => expect(screen.getByTestId("your-face")).toHaveTextContent("Y"));
  });

  it("signed-in: the card is the PekoHub profile, with its preset and bio", async () => {
    usePekohubBundleMock.mockReturnValue({ isPending: false, data: { access_token: "abc" } });
    localPersonMock.mockResolvedValue({ name: "Here", handle: null, avatar: "garden:moss", bio: "Local bio" });
    hubAccountMock.mockResolvedValue({
      handle: "rlsn",
      displayName: "Ray",
      avatar: null,
      preset: "garden:fern",
      bio: "Hub bio\nsecond line",
    });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    await waitFor(() =>
      expect(screen.getByTestId("your-face").querySelector("[data-preset]")).toHaveAttribute(
        "data-preset",
        "garden:fern",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    const card = screen.getByTestId("your-profile-card");
    expect(card).toHaveTextContent("Ray");
    expect(card).toHaveTextContent("@rlsn");
    expect(card).toHaveTextContent("Hub bio");
    expect(card).not.toHaveTextContent("Local bio");
  });

  it("signed-out: you have a face and a card from this computer, and can edit it", async () => {
    localPersonMock.mockResolvedValue({
      name: "Mira",
      handle: null,
      avatar: "garden:tortoise",
      avatarChosen: false,
      bio: null,
    });
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    await waitFor(() =>
      expect(screen.getByTestId("your-face").querySelector("[data-preset]")).toHaveAttribute(
        "data-preset",
        "garden:tortoise",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    expect(screen.getByTestId("your-profile-card")).toHaveTextContent("Mira");
    fireEvent.click(screen.getByTestId("edit-your-profile"));
    expect(screen.getByTestId("your-profile-modal")).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveValue("Mira");
    expect(screen.getByRole("button", { name: "Use Tortoise" })).toHaveAttribute("aria-pressed", "true");
    // No sign-in picture to go back to while signed out.
    expect(screen.queryByTestId("use-sign-in-picture")).toBeNull();
  });

  it("in the profile bar, your name stands beside your face; alone it is only the face", async () => {
    localPersonMock.mockResolvedValue({
      name: "Mira",
      handle: null,
      avatar: "garden:tortoise",
      avatarChosen: false,
      bio: null,
    });
    const { unmount } = render(<ProfileMenu variant="bar" />, { wrapper: makeWrapper() });
    await waitFor(() => expect(screen.getByTestId("your-bar-name")).toHaveTextContent("Mira"));
    expect(screen.getByTestId("your-bar-name")).toHaveTextContent("Not on PekoHub");
    unmount();
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    await waitFor(() =>
      expect(screen.getByTestId("your-face").querySelector("[data-preset]")).not.toBeNull(),
    );
    expect(screen.queryByTestId("your-bar-name")).toBeNull();
  });

  it("signed-out: no account is fetched", () => {
    render(<ProfileMenu />, { wrapper: makeWrapper() });
    expect(hubAccountMock).not.toHaveBeenCalled();
  });

  it("signed-in: dropdown has Log out, no pekohub-signin", () => {
    usePekohubBundleMock.mockReturnValue({
      isPending: false,
      data: { access_token: "abc" },
    });
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    const btn = screen.getByRole("button", { name: /PekoHub account menu/i });
    expect(btn).toHaveAttribute("title", "PekoHub · signed in");

    fireEvent.click(btn);
    expect(screen.getByTestId("log-out")).toBeInTheDocument();
    expect(screen.queryByTestId("pekohub-signin")).toBeNull();
    expect(screen.getByText("PekoHub · signed in")).toBeInTheDocument();
  });

  // Runtime ADR-151 §7 A3: Log out signs the account out, then leaves for
  // the sign-in screen.
  it("clicking Log out logs the person out and closes the menu", () => {
    const mutate = vi.fn();
    useLogOutMock.mockReturnValue({ mutate, isPending: false });
    usePekohubBundleMock.mockReturnValue({
      isPending: false,
      data: { access_token: "abc" },
    });
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    fireEvent.click(screen.getByTestId("log-out"));

    expect(mutate).toHaveBeenCalledWith({ signedIn: true, baseUrl: "https://api.pekohub.ai" });
    expect(screen.queryByTestId("log-out")).toBeNull();
  });

  it("outside click closes the dropdown", async () => {
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    expect(screen.getByText("PekoHub · not signed in")).toBeInTheDocument();

    fireEvent.mouseDown(document.body);

    await waitFor(() =>
      expect(screen.queryByText("PekoHub · not signed in")).toBeNull(),
    );
  });

  it("Escape closes the dropdown", async () => {
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    expect(screen.getByText("PekoHub · not signed in")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });

    await waitFor(() =>
      expect(screen.queryByText("PekoHub · not signed in")).toBeNull(),
    );
  });

  it("is the account menu only: Settings has its own button beside it", () => {
    const wrapper = makeWrapper();
    render(<ProfileMenu />, { wrapper });

    fireEvent.click(screen.getByRole("button", { name: /PekoHub account menu/i }));
    expect(screen.queryByRole("menuitem", { name: /Settings/i })).toBeNull();
  });

  // Runtime ADR-091 D5: disconnecting this computer, then signing out.
});
