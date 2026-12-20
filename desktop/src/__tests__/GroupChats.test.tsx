// Standalone groups share the real Chats list and New chat menu with DMs.
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const useChannelsMock = vi.fn();
const usePrincipalsMock = vi.fn();
const navigateMock = vi.fn();
const groupNames: Record<string, string> = {};
const leftGroups = new Set<string>();

vi.mock("../hooks/useChannels", () => ({
  LOCAL_USER: "user:local",
  useChannels: (...args: unknown[]) => useChannelsMock(...args),
  useChannelInfo: (id: string) => ({
    data: groupNames[id]
      ? { name: groupNames[id], members: leftGroups.has(id) ? ["principal:prin_a"] : ["user:local"] }
      : undefined,
  }),
  useChannel: () => ({ data: undefined }),
  useChannelMembers: () => ({ data: undefined }),
  channelInfoQuery: (id: string) => ({
    queryKey: ["channel-info", id],
    queryFn: async () => ({
      name: groupNames[id],
      group: { homeHere: id === "chan_alpha" },
      members: leftGroups.has(id) ? ["principal:prin_a"] : ["user:local"],
    }),
  }),
  hasLeftGroup: (info: { members?: string[] } | undefined) =>
    !!info?.members && !info.members.includes("user:local"),
}));

const groupInvitationsMock = vi.fn();
const personGroupsMock = vi.fn();
const groupInvitationAnswerMock = vi.fn();
const groupJoinMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  groupJoin: (link: string) => groupJoinMock(link),
  groupInvitations: () => groupInvitationsMock(),
  personGroups: () => personGroupsMock(),
  groupInvitationAnswer: (id: string, accept: boolean) => groupInvitationAnswerMock(id, accept),
}));

// Signed in to PekoHub unless a test says otherwise.
const bundleState: { data: unknown } = { data: { access_token: "t" } };
vi.mock("../hooks/useRuntimes", () => ({ usePekohubBundle: () => ({ data: bundleState.data, isPending: false }) }));

vi.mock("../hooks/usePrincipals", () => ({
  isGenesisPending: () => false,
  useLocalUserAccount: () => ({}),
  usePrincipals: (...args: unknown[]) => usePrincipalsMock(...args),
}));

vi.mock("@tanstack/react-router", () => ({
  useRouterState: () => ({}),
  useNavigate: () => navigateMock,
  useParams: () => ({ channelId: "chan_alpha" }),
}));

import PrincipalSidebar from "../components/PrincipalSidebar";
import { groupMonogram } from "../lib/format";
import { useGroupActions } from "../lib/groupActions";

function openNewChat() {
  fireEvent.click(screen.getByRole("button", { name: "New chat" }));
}

function renderSidebar(onCreateGroup = vi.fn()) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <PrincipalSidebar onCreateGroup={onCreateGroup} />
    </QueryClientProvider>,
  );
}

const sampleRows = [
  {
    channelId: "chan_alpha",
    runtimeId: "local",
    memberPrincipals: ["alice"],
  },
  {
    channelId: "chan_bravo",
    runtimeId: "hub:https://hub.example.com",
    memberPrincipals: ["alice", "bob"],
  },
];

describe("Group chats", () => {
  beforeEach(() => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockResolvedValue([]);
    useChannelsMock.mockReset();
    usePrincipalsMock.mockReset();
    navigateMock.mockReset();
    usePrincipalsMock.mockReturnValue({
      data: [{ name: "alice" }, { name: "bob" }],
    });
  });

  it("shows no group rows when there are none, but still offers Join", () => {
    useChannelsMock.mockReturnValue({ data: [], isLoading: false });
    renderSidebar();
    expect(screen.queryByTestId(/^channel-row-/)).toBeNull();
    openNewChat();
    expect(screen.getByTestId("group-join-open")).toBeInTheDocument();
  });

  it("stands for a group by up to two letters of its name", () => {
    expect(groupMonogram("launch-plan")).toBe("LP");
    expect(groupMonogram("Reading")).toBe("RE");
    expect(groupMonogram("book club 2")).toBe("BC");
    expect(groupMonogram("—")).toBe("#");
  });

  it("marks a group that has something unread, except the one you are in", async () => {
    const { resetUnread, setReadState } = await import("../lib/unread");
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    setReadState(
      [
        { channel: "chan_alpha", kind: "group", unread: 2, marked: true },
        { channel: "chan_bravo", kind: "group", unread: 1, marked: true },
      ],
      [],
    );
    renderSidebar();
    const tile = (id: string) => screen.getByTestId(`channel-row-${id}`);
    // chan_alpha is the group on screen: nothing to point at.
    expect(tile("chan_alpha")).not.toHaveAttribute("data-unread");
    expect(tile("chan_bravo")).toHaveAttribute("data-unread", "true");
    resetUnread();
  });

  it("renders a row per group", () => {
    useChannelsMock.mockReturnValue({
      data: sampleRows,
      isLoading: false,
    });
    renderSidebar();
    expect(screen.getByTestId("channel-row-chan_alpha")).toBeInTheDocument();
    expect(screen.getByTestId("channel-row-chan_bravo")).toBeInTheDocument();
  });

  it("shows the invitation action only for a group managed here", async () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    groupNames.chan_alpha = "Owner group";
    groupNames.chan_bravo = "Member group";
    try {
      renderSidebar();
      await screen.findByText("Owner group");
      await screen.findByText("Member group");
      fireEvent.contextMenu(screen.getByTestId("channel-row-chan_alpha"));
      expect(screen.getByRole("menuitem", { name: "Invite people" })).toBeVisible();
      fireEvent.contextMenu(screen.getByTestId("channel-row-chan_bravo"));
      const memberMenu = screen.getByTestId("group-menu-chan_bravo");
      expect(memberMenu).toBeVisible();
      expect(within(memberMenu).queryByRole("menuitem", { name: "Invite people" })).toBeNull();
    } finally {
      delete groupNames.chan_alpha;
      delete groupNames.chan_bravo;
    }
  });

  it("opens a group's menu on a right-click, and its page opens what was chosen", () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    renderSidebar();
    fireEvent.contextMenu(screen.getByTestId("channel-row-chan_bravo"));
    const menu = screen.getByTestId("group-menu-chan_bravo");
    // Words only, in a messenger's order.
    expect(Array.from(menu.querySelectorAll("[role=menuitem]")).map((i) => i.textContent)).toEqual([
      "Mark as read",
      // Your peko, by its name.
      "Open alice beside this chat",
      "Group profile",
      "Group settings",
      "Leave group",
    ]);
    expect(menu.querySelector("svg")).toBeNull();
    // Nothing unread here: greyed out.
    expect(screen.getByRole("menuitem", { name: "Mark as read" })).toBeDisabled();
    const asked: string[] = [];
    function Page() {
      useGroupActions("chan_bravo", (action) => asked.push(action));
      return null;
    }
    fireEvent.click(screen.getByRole("menuitem", { name: "Group settings" }));
    // It goes to the group, and the menu is gone.
    expect(navigateMock).toHaveBeenCalledWith(
      expect.objectContaining({ to: "/channels/$channelId", params: { channelId: "chan_bravo" } }),
    );
    expect(screen.queryByTestId("group-menu-chan_bravo")).toBeNull();
    // The group's page takes the request when it is on screen, once.
    const { rerender } = render(<Page />);
    rerender(<Page />);
    expect(asked).toEqual(["settings"]);
  });

  it("keeps DMs visible while groups load", () => {
    useChannelsMock.mockReturnValue({ data: undefined, isLoading: true });
    renderSidebar();
    expect(screen.getByTestId("peko-row-alice")).toBeInTheDocument();
    expect(screen.queryByTestId("channel-row-chan_alpha")).toBeNull();
  });

  it("starts a group from New chat", () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    const onCreate = vi.fn();
    renderSidebar(onCreate);
    openNewChat();
    fireEvent.click(screen.getByRole("menuitem", { name: "New group" }));
    expect(onCreate).toHaveBeenCalledTimes(1);
  });

  it("sorts groups with DMs and opens an unread search match with its sender", async () => {
    const { resetUnread, setReadState } = await import("../lib/unread");
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    groupNames.chan_bravo = "Book club";
    setReadState([
      { channel: "chan_alpha", kind: "group", unread: 0, marked: true, lastAt: "2026-12-01T10:00:00Z" },
      { channel: "dm_a", kind: "dm", peerKind: "principal", peerLocalId: "a", unread: 0, marked: true, lastAt: "2026-12-02T10:00:00Z" },
      { channel: "chan_bravo", kind: "group", unread: 5, marked: true, lastAt: "2026-12-03T10:00:00Z" },
    ], [{ key: "alice", localId: "a" }]);
    try {
      renderSidebar();
      await screen.findByText("Book club");
      expect(Array.from(screen.getByTestId("chat-list").children, (el) => el.getAttribute("data-testid")))
        .toEqual(["channel-row-chan_bravo", "peko-row-alice", "channel-row-chan_alpha", "peko-row-bob"]);
      expect(screen.getByTestId("channel-row-chan_alpha")).toHaveAttribute("aria-current", "page");
      fireEvent.click(screen.getByRole("button", { name: "Show unread chats" }));
      expect(screen.getByTestId("chat-list").children).toHaveLength(1);
      expect(screen.getByLabelText("5 unread")).toBeInTheDocument();
      const input = screen.getByRole("textbox", { name: /Search chats/ });
      fireEvent.change(input, { target: { value: "other" } });
      expect(screen.queryByText("Book club")).toBeNull();
      fireEvent.change(input, { target: { value: "BOOK" } });
      fireEvent.keyDown(input, { key: "Enter" });
      expect(navigateMock).toHaveBeenCalledWith({
        to: "/channels/$channelId", params: { channelId: "chan_bravo" },
        search: { runtimeId: sampleRows[1].runtimeId, sender: "alice" },
      });
    } finally {
      delete groupNames.chan_bravo;
      resetUnread();
    }
  });

  it("shows each group's name, not its id, once the name loads", async () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    groupNames.chan_alpha = "Launch crew";
    renderSidebar();
    await screen.findByText("Launch crew");
    expect(screen.getByTestId("channel-row-chan_alpha")).toHaveTextContent("LC");
    // Still loading: the id stands in.
    expect(screen.getByTestId("channel-row-chan_bravo")).toHaveAccessibleName(/chan_bravo/);
    delete groupNames.chan_alpha;
  });

  it("never points at the CLI", () => {
    useChannelsMock.mockReturnValue({ data: [], isLoading: false });
    renderSidebar();
    expect(screen.queryByText(/peko channel/)).toBeNull();
  });

  it("hides a group you left", async () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    groupNames.chan_alpha = "Launch crew";
    leftGroups.add("chan_alpha");
    renderSidebar();
    await waitFor(() => expect(screen.queryByTestId("channel-row-chan_alpha")).toBeNull());
    expect(screen.getByTestId("channel-row-chan_bravo")).toBeInTheDocument();
    leftGroups.clear();
    delete groupNames.chan_alpha;
  });

  it("shows no rows when you have left every group", async () => {
    useChannelsMock.mockReturnValue({ data: sampleRows, isLoading: false });
    for (const row of sampleRows) leftGroups.add(row.channelId);
    renderSidebar();
    await waitFor(() => expect(screen.queryByTestId(/^channel-row-/)).toBeNull());
    leftGroups.clear();
  });
});

// Runtime ADR-092 D2: invitations from groups on other computers, and the
// groups you joined, sit beside your pekos' groups.
describe("Group chats — groups on other computers", () => {
  beforeEach(() => {
    useChannelsMock.mockReturnValue({ data: [], isLoading: false });
    usePrincipalsMock.mockReturnValue({ data: [] });
    groupInvitationAnswerMock.mockReset().mockResolvedValue(undefined);
  });

  it("offers Join and Decline for an invitation", async () => {
    groupInvitationsMock.mockResolvedValue([
      { channelId: "chan_book", name: "book club", inviter: "principal:hub:x", members: 3 },
    ]);
    personGroupsMock.mockResolvedValue([]);
    renderSidebar();
    fireEvent.click(await screen.findByTestId("invitation-tile-chan_book"));
    const card = await screen.findByTestId("invitation-chan_book");
    expect(card).toHaveTextContent("book club");
    expect(card).toHaveTextContent("3 members");
    fireEvent.click(screen.getByRole("button", { name: "Decline" }));
    await waitFor(() => expect(groupInvitationAnswerMock).toHaveBeenCalledWith("chan_book", false));
    // Declining closes it; open it again to join.
    await waitFor(() => expect(screen.queryByTestId("invitation-chan_book")).toBeNull());
    fireEvent.click(screen.getByTestId("invitation-tile-chan_book"));
    fireEvent.click(await screen.findByRole("button", { name: "Join" }));
    await waitFor(() => expect(groupInvitationAnswerMock).toHaveBeenCalledWith("chan_book", true));
  });

  it("lists a group you joined from another computer", async () => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockResolvedValue([{ channelId: "chan_book", name: "book club", home: "did:key:zH" }]);
    groupNames["chan_book"] = "book club";
    renderSidebar();
    await screen.findByText("book club");
    expect(screen.queryByTestId("group-invitations")).toBeNull();
    fireEvent.click(screen.getByTestId("channel-row-chan_book"));
    expect(navigateMock).toHaveBeenCalledWith(
      expect.objectContaining({ to: "/channels/$channelId", params: { channelId: "chan_book" } }),
    );
  });

  // Runtime ADR-092 D5: joining by invite link.
  it("offers to sign in, signed out, where joining needs PekoHub", () => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockResolvedValue([]);
    bundleState.data = null;
    const asked = vi.fn();
    window.addEventListener("peko:pekohub-sign-in", asked);
    try {
      renderSidebar();
      openNewChat();
      fireEvent.click(screen.getByTestId("group-join-open"));
      expect(screen.queryByTestId("group-join-input")).toBeNull();
      expect(screen.getByTestId("group-join-sign-in")).toHaveTextContent(
        "Sign in to PekoHub to join a group from another computer.",
      );
      fireEvent.click(screen.getByRole("button", { name: "Sign in with PekoHub" }));
      expect(asked).toHaveBeenCalledTimes(1);
    } finally {
      bundleState.data = { access_token: "t" };
      window.removeEventListener("peko:pekohub-sign-in", asked);
    }
  });

  it("joins a group by its invite link", async () => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockResolvedValue([]);
    groupJoinMock.mockReset().mockResolvedValue({ channelId: "chan_book", name: "book club" });
    renderSidebar();
    openNewChat();
    fireEvent.click(screen.getByTestId("group-join-open"));
    fireEvent.change(screen.getByTestId("group-join-input"), {
      target: { value: " https://pekohub.ai/g/123?invite=tok " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Join" }));
    await waitFor(() => expect(groupJoinMock).toHaveBeenCalledWith("https://pekohub.ai/g/123?invite=tok"));
    expect(await screen.findByTestId("group-join-asked")).toHaveTextContent("book club");
  });

  // Found live: the group arrives a moment after the home lets you in;
  // the list picks it up then and opens it, with no navigating away.
  it("opens a joined group as soon as admission succeeds", async () => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockReset().mockResolvedValue([]);
    groupJoinMock.mockReset().mockResolvedValue({ channelId: "chan_book", name: "book club" });
    navigateMock.mockReset();
    renderSidebar();
    openNewChat();
    fireEvent.click(screen.getByTestId("group-join-open"));
    fireEvent.change(screen.getByTestId("group-join-input"), { target: { value: "123" } });
    fireEvent.click(screen.getByRole("button", { name: "Join" }));
    expect(await screen.findByTestId("group-join-asked")).toBeInTheDocument();
    personGroupsMock.mockResolvedValue([{ channelId: "chan_book", name: "book club", home: null }]);
    await waitFor(
      () =>
        expect(navigateMock).toHaveBeenCalledWith(
          expect.objectContaining({ to: "/channels/$channelId", params: { channelId: "chan_book" } }),
        ),
      { timeout: 4000 },
    );
    expect(screen.queryByTestId("group-join")).toBeNull();
  });

  it("says why a group can't be joined", async () => {
    groupInvitationsMock.mockResolvedValue([]);
    personGroupsMock.mockResolvedValue([]);
    groupJoinMock.mockReset().mockRejectedValue(new Error("No group 123 is open to you"));
    renderSidebar();
    openNewChat();
    fireEvent.click(screen.getByTestId("group-join-open"));
    fireEvent.change(screen.getByTestId("group-join-input"), { target: { value: "123" } });
    fireEvent.click(screen.getByRole("button", { name: "Join" }));
    expect(await screen.findByText("No group 123 is open to you")).toBeInTheDocument();
  });
});
