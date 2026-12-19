// The chat list: pekos on this runtime and pekos reached through a hub
// sit in one list, look the same, and open their own profile; DMs with
// people and requests to message you sit above them (runtime ADR-095 D6).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render as rtlRender, screen, fireEvent, within, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

function render(ui: React.ReactElement) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return rtlRender(<QueryClientProvider client={qc}>{ui}</QueryClientProvider>);
}

const personDmsMock = vi.fn();
const dmRequestsMock = vi.fn();
const dmRequestAnswerMock = vi.fn();
const personDmOpenMock = vi.fn();
const hubPersonMock = vi.fn();
const blockedPeopleMock = vi.fn();
const setPersonBlockedMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  blockedPeople: () => blockedPeopleMock(),
  setPersonBlocked: (account: string, blocked: boolean) => setPersonBlockedMock(account, blocked),
  personDms: () => personDmsMock(),
  dmRequests: () => dmRequestsMock(),
  dmRequestAnswer: (id: string, answer: string) => dmRequestAnswerMock(id, answer),
  personDmOpen: (account: string, name?: string) => personDmOpenMock(account, name),
  hubPerson: (hub: string, handle: string) => hubPersonMock(hub, handle),
}));

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
  useParams: () => ({}),
  useRouterState: ({ select }: { select: (s: unknown) => unknown }) =>
    select({ location: { pathname: "/chat", search: {} } }),
}));

vi.mock("../hooks/usePrincipals", () => ({
  usePrincipals: () => ({
    data: [
      {
        name: "omni",
        owner: "user:local",
        runtimeId: "local",
        avatar: "🦉",
        localId: "prin_omni",
        hubId: "hub-omni",
      },
    ],
    isLoading: false,
  }),
  isGenesisPending: () => false,
  useLocalUserAccount: () => linkedMock(),
}));

// The account the app is signed in as, and the one this computer is
// linked to: the same unless a test says otherwise.
const hubAccountMock = vi.fn(() => ({ data: { id: "acct-a", handle: "tester" } as unknown }));
const linkedMock = vi.fn(() => ({ data: { id: "acct-a", name: "Tester" } as unknown }));
// Your account's device list (runtime ADR-111), as this computer holds it.
const devicesMock = vi.fn(() => ({ data: undefined as unknown }));
vi.mock("../hooks/useAccountDevices", () => ({
  useAccountDevices: () => devicesMock(),
}));
vi.mock("../hooks/useYourProfile", () => ({
  useHubAccount: () => hubAccountMock(),
}));

const bundleMock = vi.fn(() => ({ data: null as { access_token: string } | null }));
vi.mock("../hooks/useRuntimes", () => ({
  usePekohubBundle: () => bundleMock(),
}));

vi.mock("../hooks/useSettings", () => ({
  useSettings: () => ({ data: [] }),
}));

vi.mock("../hooks/usePrincipalStatus", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../hooks/usePrincipalStatus")>();
  return {
    ...actual,
    usePrincipalStatus: () => ({ data: { status: "online", lastSeenAt: null, source: "local" } }),
  };
});

const HUB = "hub:http://localhost:3000";
// What PekoHub says of the remote pekos' computers.
const remoteStatus = { value: "online" };
const accessibleMock = vi.fn(() => ({ data: undefined as unknown, isSuccess: false }));
const adoptMock = vi.fn();
const removeMock = vi.fn();
const REMY = {
  hubUrl: "http://localhost:3000",
  owner: "tester",
  principalName: "remy",
  displayName: "remy",
  exposure: "public",
  status: "online",
  runtimeId: "hub:http://localhost:3000",
  addedAtUnixMs: 0,
  hasInviteToken: false,
};
// The pekos on other computers this desktop keeps; a test adds more.
const remoteList: { data: unknown[] } = { data: [REMY] };

vi.mock("../hooks/useRemotePrincipals", async (importOriginal) => ({
  longAway: (await importOriginal<typeof import("../hooks/useRemotePrincipals")>()).longAway,
  AWAY_AFTER_DAYS: 3,
  ownPekosToAdopt: (await importOriginal<typeof import("../hooks/useRemotePrincipals")>())
    .ownPekosToAdopt,
  ownPekosToForget: (await importOriginal<typeof import("../hooks/useRemotePrincipals")>())
    .ownPekosToForget,
  signedInHere: (await importOriginal<typeof import("../hooks/useRemotePrincipals")>())
    .signedInHere,
  pekosOnUnlistedComputers: (await importOriginal<typeof import("../hooks/useRemotePrincipals")>())
    .pekosOnUnlistedComputers,
  useAdoptPekoDms: () => ({ data: 0 }),
  useThisRuntimeDid: () => ({ data: undefined }),
  useRemotePrincipalRemove: () => ({ mutate: removeMock, isPending: false }),
  useRemotePrincipals: () => remoteList,
  useRemotePeko: (_runtimeId: string, name: string) => ({
    record: undefined,
    status: { data: { status: remoteStatus.value, lastSeenAt: null, source: "remote" } },
    identity: { name, avatar: "🦊", initials: "R", accent: "sky" },
    description: "Finds things",
  }),
  // Asked for no hub (not signed in, or not yours here): nothing listed.
  useAccessiblePrincipals: (hubUrl?: string) =>
    hubUrl ? accessibleMock() : { data: undefined, isSuccess: false },
  useRemotePrincipalAdopt: () => ({ mutate: adoptMock, isPending: false }),
}));

// Who is answering (runtime ADR-140), as the engine would tell it.
const answeringState: { list: { channel: string; actor: string; phase: string; since: string }[] } = {
  list: [],
};
vi.mock("../hooks/useAnswering", () => {
  const word: Record<string, string> = { thinking: "Thinking", working: "Working", writing: "Writing" };
  const inChannel = (channel?: string | null) => answeringState.list.filter((a) => a.channel === channel);
  return {
    useAnswering: () => answeringState.list,
    useAnsweringIn: inChannel,
    useAnsweringLine: (channel?: string | null) => {
      const first = inChannel(channel)[0];
      return first ? word[first.phase] : null;
    },
  };
});

// When each chat last had a message; a test sets it.
const lastActivity = vi.hoisted(() => ({ times: {} as Record<string, string> }));
const markSeenMock = vi.hoisted(() => vi.fn());
const copyTextMock = vi.hoisted(() => vi.fn());
vi.mock("../components/chat/copy", () => ({ copyText: (text: string) => copyTextMock(text) }));
vi.mock("../lib/unread", async (importOriginal) => ({
  byRecency: (await importOriginal<typeof import("../lib/unread")>()).byRecency,
  useLastActivity: () => lastActivity.times,
  // No peko reads a chat's new messages here.
  useSitInMark: () => null,
  markSeen: (key: string) => markSeenMock(key),
  // Each chat's conversation is known by its key.
  channelOf: (key: string) => `dm:${key}`,
  // A reply from the remote peko landed while you were elsewhere.
  useGroupUnread: () => ({}),
  useUnreadCounts: () => ({ "hub:http://localhost:3000#remy": 2 }),
  unreadKey: (name: string, runtimeId?: string | null) =>
    runtimeId && runtimeId !== "local" ? `${runtimeId}#${name}` : name,
}));

vi.mock("../components/modals/PekoProfileModal", () => ({
  default: (props: { principalName: string; runtimeId?: string }) => (
    <div data-testid="profile">
      {props.principalName} @ {props.runtimeId}
    </div>
  ),
}));

import PrincipalSidebar from "../components/PrincipalSidebar";

describe("PrincipalSidebar", () => {
  beforeEach(() => {
    navigateMock.mockReset();
    personDmsMock.mockReset().mockResolvedValue([]);
    dmRequestsMock.mockReset().mockResolvedValue([]);
    dmRequestAnswerMock.mockReset();
    personDmOpenMock.mockReset();
    blockedPeopleMock.mockReset().mockResolvedValue([]);
    setPersonBlockedMock.mockReset().mockResolvedValue([]);
    markSeenMock.mockReset();
    copyTextMock.mockReset().mockResolvedValue(true);
    bundleMock.mockReset().mockReturnValue({ data: null });
    accessibleMock.mockReset().mockReturnValue({ data: undefined, isSuccess: false });
    hubAccountMock.mockReset().mockReturnValue({ data: { id: "acct-a", handle: "tester" } });
    linkedMock.mockReset().mockReturnValue({ data: { id: "acct-a", name: "Tester" } });
    devicesMock.mockReset().mockReturnValue({ data: undefined });
    remoteList.data = [REMY];
    answeringState.list = [];
    adoptMock.mockReset();
    removeMock.mockReset();
  });

  it("combines unread filtering with display name search and opens the match on Enter", () => {
    remoteList.data = [{ ...REMY, displayName: "Research partner" }];
    render(<PrincipalSidebar />);
    const unread = screen.getByRole("button", { name: "Show unread chats" });
    fireEvent.click(unread);
    expect(unread).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: /omni/ })).toBeNull();
    const field = screen.getByPlaceholderText("Search chats…");
    fireEvent.change(field, { target: { value: "  PARTNER " } });
    expect(screen.getByTestId("unread-remy")).toHaveTextContent("2");
    fireEvent.keyDown(field, { key: "Enter" });
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName", params: { pekoName: "remy" }, search: { runtimeId: HUB },
    });
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(field).toHaveFocus();
    fireEvent.click(unread);
    expect(screen.getByRole("button", { name: /omni/ })).toBeInTheDocument();
  });

  /** One of your pekos as your PekoHub account lists it. */
  const own = (principalName: string, hubId: string, localId: string) => ({
    id: `inst-${principalName}`,
    hubId,
    owner: "alice",
    ownerName: "Alice",
    principalName,
    publicName: principalName,
    status: "online",
    avatar: "🦊",
    localId,
    description: null,
    exposure: "private",
  });

  it("saves your pekos on other computers into the list, with nothing to connect", () => {
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    accessibleMock.mockReturnValue({
      isSuccess: true,
      data: [
        // On this computer already: listed once, as itself.
        own("omni", "hub-omni", "prin_omni"),
        // On your other computer: saved, so it lists like omni.
        own("nova", "hub-nova", "prin_nova"),
      ],
    });
    render(<PrincipalSidebar />);
    expect(adoptMock).toHaveBeenCalledTimes(1);
    expect(adoptMock.mock.calls[0][0].peko.principalName).toBe("nova");
    expect(screen.queryByText(/accessible pekos/i)).toBeNull();
    expect(screen.queryByRole("button", { name: /^connect$/i })).toBeNull();
    // remy is someone else's peko (not from your account): it stays.
    expect(removeMock).not.toHaveBeenCalled();
  });

  // 2026-12-11: signed in as @miz on a computer @rlsn has, the list
  // showed @miz's pekos as yours.
  it("lists no account's pekos as yours when this computer is linked to another", () => {
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    hubAccountMock.mockReturnValue({ data: { id: "acct-miz", handle: "miz" } });
    const nova = { ...REMY, owner: "miz", principalName: "nova", hubId: "hub-nova", fromAccount: true };
    remoteList.data = [REMY, nova];
    accessibleMock.mockReturnValue({ isSuccess: true, data: [own("kit", "hub-kit", "prin_kit")] });
    render(<PrincipalSidebar />);
    expect(adoptMock).not.toHaveBeenCalled();
  });

  it("hides your pekos on a computer not yet on your device list", () => {
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    devicesMock.mockReturnValue({
      data: { onList: true, devices: [{ id: "did:key:zMac", kind: "computer" }] },
    });
    const nova = { ...REMY, owner: "alice", principalName: "nova", hubId: "hub-nova", fromAccount: true };
    remoteList.data = [REMY, nova];
    accessibleMock.mockReturnValue({
      isSuccess: true,
      data: [
        { ...own("nova", "hub-nova", "prin_nova"), runtimeId: "did:key:zYumo" },
        { ...own("kit", "hub-kit", "prin_kit"), runtimeId: "did:key:zYumo" },
      ],
    });
    render(<PrincipalSidebar />);
    expect(screen.queryByRole("button", { name: /nova/ })).toBeNull();
    expect(screen.getByRole("button", { name: /remy/ })).toBeInTheDocument();
    // Not saved while hidden, and the saved one is kept for when it joins.
    expect(adoptMock).not.toHaveBeenCalled();
    expect(removeMock).not.toHaveBeenCalled();
  });

  // Runtime ADR-140: the row says what the peko is doing in your
  // conversation with it, in place of its dot.
  it("says what a peko is doing in its row while it answers you", () => {
    answeringState.list = [
      {
        channel: "dm:hub:http://localhost:3000#remy",
        actor: "principal:hub:remy",
        phase: "thinking",
        since: "2026-12-03T10:00:00Z",
      },
    ];
    render(<PrincipalSidebar />);
    expect(screen.getByTestId("principal-answering-remy")).toHaveTextContent("Thinking");
  });

  // A peko whose computer is offline: a grey ring on a greyed face and a
  // greyed name, in place of the word.
  it("greys a peko whose computer is offline", () => {
    remoteStatus.value = "offline";
    try {
      render(<PrincipalSidebar />);
      const remy = screen.getByRole("button", { name: /remy/ });
      expect(within(remy).getByTestId("presence-dot")).toHaveAttribute("data-presence", "offline");
      expect(within(remy).getByTestId("peko-avatar").className).toMatch(/grayscale/);
      expect(within(remy).getByText("remy").className).toMatch(/text-fg-subtle/);
      const omni = screen.getByRole("button", { name: /omni/ });
      expect(within(omni).getByTestId("peko-avatar").className).not.toMatch(/grayscale/);
    } finally {
      remoteStatus.value = "online";
    }
  });

  it("lists local and remote pekos together, with no Remote heading", () => {
    render(<PrincipalSidebar />);
    expect(screen.queryByText(/^remote$/i)).toBeNull();
    const omni = screen.getByRole("button", { name: /omni/ });
    const remy = screen.getByRole("button", { name: /remy/ });
    expect(omni.parentElement).toBe(remy.parentElement);
    // Each shows its own avatar; the remote one comes from the hub.
    expect(within(omni).getByTestId("peko-avatar").textContent).toBe("🦉");
    expect(within(remy).getByTestId("peko-avatar").textContent).toBe("🦊");
    // Neither row says where the peko runs, nor its bio: whose it is,
    // and its dot on its face.
    expect(remy.textContent).not.toMatch(/localhost|Finds things/);
    expect(within(omni).getByTestId("presence-dot")).toHaveAttribute("data-presence", "online");
    expect(within(remy).getByTestId("presence-dot")).toHaveAttribute("data-presence", "online");
    expect(omni).toHaveTextContent("Your peko");
    // A remote peko's unread replies show like a local peko's.
    expect(within(remy).getByTestId("unread-remy").textContent).toBe("2");
    expect(within(omni).queryByTestId("unread-omni")).toBeNull();
  });

  // 2026-11-09 field test: pekos of computers that never came back sat
  // beside the live one. Away for days, they fold into their own group.
  it("folds your pekos whose computer has been away for days", () => {
    const kit = {
      ...REMY,
      principalName: "kit",
      displayName: "kit",
      owner: "maya",
      hubId: "h-kit",
      fromAccount: true,
      runtimeId: "hub:http://localhost:3000",
    };
    remoteList.data = [REMY, kit];
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    accessibleMock.mockReturnValue({
      data: [
        {
          hubId: "h-kit",
          principalName: "kit",
          owner: "maya",
          status: "offline",
          lastSeenAt: new Date(Date.now() - 5 * 24 * 3_600_000).toISOString(),
        },
      ],
      isSuccess: false,
    });
    render(<PrincipalSidebar />);
    expect(screen.getByRole("button", { name: /remy/ })).toBeInTheDocument();
    const kitRows = () =>
      screen.queryAllByRole("button").filter((b) => /kit/.test(b.textContent ?? ""));
    expect(kitRows()).toHaveLength(0);
    const toggle = screen.getByTestId("away-pekos-toggle");
    expect(toggle).toHaveTextContent("Not seen for 3+ days (1)");
    fireEvent.click(toggle);
    expect(kitRows()).toHaveLength(1);
  });

  // Runtime ADR-142 D7: a peko elsewhere is listed by the name it shows.
  it("lists a remote peko by its display name", () => {
    remoteList.data = [{ ...REMY, displayName: "Remy the Reader" }];
    render(<PrincipalSidebar />);
    expect(screen.getByRole("button", { name: /Remy the Reader/ })).toBeInTheDocument();
  });

  it("opens a remote peko's chat and profile on its hub runtime", () => {
    render(<PrincipalSidebar />);
    const remy = screen.getByRole("button", { name: /remy/ });
    fireEvent.click(remy);
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName",
      params: { pekoName: "remy" },
      search: { runtimeId: HUB },
    });
    fireEvent.contextMenu(remy);
    fireEvent.click(screen.getByRole("menuitem", { name: "Profile" }));
    expect(screen.getByTestId("profile").textContent).toBe(`remy @ ${HUB}`);
  });

  it("gives a peko's chat a words-only menu: no Open Chat, Mark as read when something is unread", () => {
    render(<PrincipalSidebar />);
    const remy = screen.getByRole("button", { name: /remy/ });
    fireEvent.contextMenu(remy);
    const menu = screen.getByTestId("chat-menu");
    expect(within(menu).getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
      "Mark as read",
      "Profile",
    ]);
    // A left-click opens the chat; the menu doesn't offer it again.
    expect(menu).not.toHaveTextContent(/open chat/i);
    expect(menu.querySelector("svg")).toBeNull();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Mark as read" }));
    expect(markSeenMock).toHaveBeenCalledWith(`${HUB}#remy`);
    expect(screen.queryByTestId("chat-menu")).toBeNull();
    // Nothing unread in omni's chat: the choice is there, greyed out.
    fireEvent.contextMenu(screen.getByRole("button", { name: /omni/ }));
    expect(screen.getByRole("menuitem", { name: "Mark as read" })).toBeDisabled();
  });

  it("blocks a person from their chat's menu once you confirm, and copies their account ID", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "dm_bob", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
    ]);
    render(<PrincipalSidebar />);
    const bob = await screen.findByTestId("person-dm-row-dm_bob");
    fireEvent.contextMenu(bob);
    expect(within(screen.getByTestId("chat-menu")).getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
      "Mark as read",
      "Profile",
      // Your peko, by its name.
      "Open omni beside this chat",
      "Block",
      "Copy account ID",
    ]);
    // It opens the chat; the chat's page then opens your peko beside it.
    fireEvent.click(screen.getByRole("menuitem", { name: "Open omni beside this chat" }));
    expect(navigateMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ to: "/people/$channelId", params: { channelId: "dm_bob" } }),
    );
    fireEvent.contextMenu(bob);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy account ID" }));
    expect(copyTextMock).toHaveBeenCalledWith("bob-id");

    fireEvent.contextMenu(bob);
    fireEvent.click(screen.getByRole("menuitem", { name: "Block" }));
    // Nothing happens before you say so.
    expect(setPersonBlockedMock).not.toHaveBeenCalled();
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toHaveTextContent("Block Bob?");
    fireEvent.click(within(dialog).getByRole("button", { name: "Block" }));
    await waitFor(() => expect(setPersonBlockedMock).toHaveBeenCalledWith("bob-id", true));
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("offers Unblock for a person you already blocked", async () => {
    personDmsMock.mockResolvedValue([
      { channelId: "dm_bob", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: false },
    ]);
    blockedPeopleMock.mockResolvedValue([{ account: "bob-id", name: "Bob" }]);
    render(<PrincipalSidebar />);
    fireEvent.contextMenu(await screen.findByTestId("person-dm-row-dm_bob"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Unblock" }));
    await waitFor(() => expect(setPersonBlockedMock).toHaveBeenCalledWith("bob-id", false));
  });

  it("lists people and pekos in one list, newest message first, marking chats not yet accepted", async () => {
    // Bob wrote last, then omni; Eve has no message yet.
    lastActivity.times = { dm_bob: "2026-12-10T10:00:00Z", omni: "2026-12-09T10:00:00Z" };
    personDmsMock.mockResolvedValue([
      { channelId: "dm_bob", peer: "user:hub:bob-id", account: "bob-id", name: "Bob", waiting: true },
      { channelId: "dm_eve", peer: "user:hub:eve-id", account: "eve-id", name: null, waiting: false },
    ]);
    render(<PrincipalSidebar />);
    const bob = await screen.findByTestId("person-dm-row-dm_bob");
    expect(bob).toHaveTextContent("Bob");
    expect(bob).toHaveTextContent("invited");
    const eve = screen.getByTestId("person-dm-row-dm_eve");
    expect(eve).toHaveTextContent("eve-id");
    expect(eve).not.toHaveTextContent("invited");
    // No headings tell a person from a peko: the order is by recency.
    expect(screen.queryByText("People")).toBeNull();
    expect(screen.queryByText("Pekos")).toBeNull();
    const order = (el: HTMLElement) =>
      Array.from(document.querySelectorAll("button")).indexOf(el as HTMLButtonElement);
    const omni = screen.getByRole("button", { name: /omni/ });
    expect(order(bob)).toBeLessThan(order(omni));
    expect(order(omni)).toBeLessThan(order(eve));
    lastActivity.times = {};
    fireEvent.click(eve);
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/people/$channelId",
      params: { channelId: "dm_eve" },
      search: { runtimeId: "local" },
    });
  });

  it("titles the list Chats, with no heading over the pekos", async () => {
    render(<PrincipalSidebar />);
    await waitFor(() => expect(personDmsMock).toHaveBeenCalled());
    expect(screen.queryByText("Pekos")).toBeNull();
    expect(screen.getByText("Chats")).toBeInTheDocument();
  });

  it("accepts a message request and opens the DM with the chats", async () => {
    dmRequestsMock.mockResolvedValue([
      { channelId: "dm_alice", from: "user:hub:alice-id", account: "alice-id", name: "Alice", receivedAt: "" },
    ]);
    dmRequestAnswerMock.mockResolvedValue("dm_alice");
    render(<PrincipalSidebar />);
    const request = await screen.findByTestId("dm-request-dm_alice");
    expect(request).toHaveTextContent("Alice");
    expect(request).toHaveTextContent(/once you accept/);
    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    await waitFor(() => expect(dmRequestAnswerMock).toHaveBeenCalledWith("dm_alice", "accept"));
    await waitFor(() =>
      expect(navigateMock).toHaveBeenCalledWith(
        expect.objectContaining({ to: "/people/$channelId", params: { channelId: "dm_alice" } }),
      ),
    );
  });

  it("blocks a person from their request", async () => {
    dmRequestsMock.mockResolvedValue([
      { channelId: "dm_eve", from: "user:hub:eve-id", account: "eve-id", name: null, receivedAt: "" },
    ]);
    dmRequestAnswerMock.mockResolvedValue(null);
    render(<PrincipalSidebar />);
    await screen.findByTestId("dm-request-dm_eve");
    fireEvent.click(screen.getByRole("button", { name: "Block" }));
    await waitFor(() => expect(dmRequestAnswerMock).toHaveBeenCalledWith("dm_eve", "block"));
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("offers to sign in, signed out, where messaging a person needs PekoHub", () => {
    const asked = vi.fn();
    window.addEventListener("peko:pekohub-sign-in", asked);
    render(<PrincipalSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "New chat" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Message a person" }));
    expect(screen.queryByTestId("person-dm-account")).toBeNull();
    expect(screen.getByTestId("person-dm-sign-in")).toHaveTextContent(
      "Sign in to PekoHub to chat with other people.",
    );
    fireEvent.click(screen.getByRole("button", { name: "Sign in with PekoHub" }));
    expect(asked).toHaveBeenCalledTimes(1);
    window.removeEventListener("peko:pekohub-sign-in", asked);
  });

  it("messages a person by their handle, and says when no one has it", async () => {
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    personDmOpenMock.mockReset();
    personDmOpenMock.mockResolvedValue("dm_maya");
    hubPersonMock.mockResolvedValueOnce(null);
    render(<PrincipalSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "New chat" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Message a person" }));
    fireEvent.change(screen.getByTestId("person-dm-account"), { target: { value: "@nobody" } });
    fireEvent.click(screen.getByRole("button", { name: "Message" }));
    expect(await screen.findByTestId("person-dm-error")).toHaveTextContent(
      "No one on PekoHub goes by @nobody.",
    );
    expect(personDmOpenMock).not.toHaveBeenCalled();

    hubPersonMock.mockResolvedValueOnce({ id: "acct-maya", handle: "maya", displayName: "Maya" });
    fireEvent.change(screen.getByTestId("person-dm-account"), { target: { value: "@maya" } });
    fireEvent.click(screen.getByRole("button", { name: "Message" }));
    await waitFor(() => expect(personDmOpenMock).toHaveBeenCalledWith("acct-maya", "Maya"));
    expect(hubPersonMock.mock.calls[1][1]).toBe("maya");
  });

  it("messages a person from New chat", async () => {
    bundleMock.mockReturnValue({ data: { access_token: "tok" } });
    personDmOpenMock.mockResolvedValue("dm_bob");
    render(<PrincipalSidebar />);
    fireEvent.click(screen.getByRole("button", { name: "New chat" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Message a person" }));
    fireEvent.change(screen.getByTestId("person-dm-account"), {
      target: { value: " user:hub:bob-id " },
    });
    fireEvent.change(screen.getByTestId("person-dm-name"), { target: { value: "Bob" } });
    fireEvent.click(screen.getByRole("button", { name: "Message" }));
    await waitFor(() => expect(personDmOpenMock).toHaveBeenCalledWith("bob-id", "Bob"));
    await waitFor(() =>
      expect(navigateMock).toHaveBeenCalledWith(
        expect.objectContaining({ to: "/people/$channelId", params: { channelId: "dm_bob" } }),
      ),
    );
    expect(screen.queryByTestId("person-dm-form")).toBeNull();
  });
});
