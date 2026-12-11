// src/__tests__/MemberList.test.tsx
//
// PR-1 / feature/desktop-channels: read-only member list. Validates:
//   • loading spinner while members are in-flight
//   • empty-state copy
//   • local section rendering (each member gets a runtime badge + testid)
//   • row uses the principal DID as the visible label

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor, fireEvent, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const useChannelMembersMock = vi.fn();
const infoState: { data: unknown } = { data: undefined };
const setWakeState = {
  mutate: vi.fn(),
  isPending: false,
  variables: undefined as unknown,
  error: null as Error | null,
};

const wakesState: { data: unknown } = { data: undefined };
const changeWakesState = {
  mutate: vi.fn(),
  isPending: false,
  error: null as Error | null,
};

const removeState = {
  mutate: vi.fn(),
  isPending: false,
  error: null as Error | null,
};

const adminState = {
  mutate: vi.fn(),
  reset: vi.fn(),
  isPending: false,
  error: null as Error | null,
};
const transferState = {
  mutate: vi.fn(),
  reset: vi.fn(),
  isPending: false,
  error: null as Error | null,
};

vi.mock("../hooks/useChannels", () => ({
  useSetGroupAdmin: () => adminState,
  useTransferGroup: () => transferState,
  useRemoveGroupMember: () => removeState,
  useChannelWakes: () => wakesState,
  useChangeChannelWakes: () => changeWakesState,
  useChannels: () => ({ data: [] }),
  useChannel: () => ({ data: undefined }),
  useChannelMembers: (...args: unknown[]) => useChannelMembersMock(...args),
  useChannelInfo: () => infoState,
  useSetChannelWake: () => setWakeState,
}));

// A peko's card (its own test covers it): here, what its usage card is given.
vi.mock("../components/modals/PekoProfileModal", () => ({
  default: ({
    open,
    principalName,
    usageExtra,
  }: {
    open: boolean;
    principalName: string;
    usageExtra?: (close: () => void) => React.ReactNode;
  }) =>
    open ? <div data-testid={`peko-card-${principalName}`}>{usageExtra?.(() => {})}</div> : null,
}));

import MemberList from "../components/MemberList";

/** A member's menu: a right-click on their row. Any menu open closes first. */
function openMenu(address: string) {
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.contextMenu(screen.getByTestId(`channel-member-${address}`));
}

function renderList() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <MemberList channelId="chan_alpha" runtimeId="local" />
    </QueryClientProvider>,
  );
}

describe("MemberList", () => {
  beforeEach(() => {
    useChannelMembersMock.mockReset();
    infoState.data = undefined;
    setWakeState.mutate.mockReset();
    setWakeState.isPending = false;
    setWakeState.error = null;
    wakesState.data = undefined;
    changeWakesState.mutate.mockReset();
    changeWakesState.error = null;
    removeState.mutate.mockReset();
    removeState.error = null;
    adminState.error = null;
    transferState.error = null;
  });

  // Runtime ADR-128: how often other pekos may wake one of yours here.
  it("shows a peko's wake limit and saves the two numbers", () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["principal:prin_a", "user:local"] },
      isLoading: false,
    });
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
    };
    wakesState.data = { perHour: "60", perDay: "none", spentHour: 12, spentDay: 40, held: 0, freeAt: null };
    renderList();
    // It is in the usage card of the peko's profile, not in its menu or on its row.
    openMenu("principal:prin_a");
    expect(screen.queryByTestId("wake-limit-alice")).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.click(within(screen.getByTestId("channel-member-principal:prin_a")).getAllByRole("button")[0]);
    const button = screen.getByTestId("wake-limit-alice");
    expect(button).toHaveTextContent("12/60 an hour");
    fireEvent.click(button);
    // Opening the limit closes the profile.
    expect(screen.queryByTestId("peko-card-alice")).toBeNull();
    const hour = screen.getByRole("textbox", { name: "Per hour" });
    const day = screen.getByRole("textbox", { name: "Per day" });
    expect(hour).toHaveValue("60");
    // No limit shows as an empty field.
    expect(day).toHaveValue("");
    expect(screen.getByTestId("wake-limit-form-alice")).toHaveTextContent("Used: 12 this hour, 40 today");
    fireEvent.change(hour, { target: { value: "" } });
    fireEvent.change(day, { target: { value: "200" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(changeWakesState.mutate).toHaveBeenCalledWith(
      { pekoName: "alice", perHour: "none", perDay: "200" },
      expect.anything(),
    );
    // Not a whole number: nothing is saved.
    changeWakesState.mutate.mockReset();
    fireEvent.change(day, { target: { value: "lots" } });
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("shows no wake limit on an engine that does not know it", () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["principal:prin_a"] },
      isLoading: false,
    });
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
    };
    renderList();
    fireEvent.click(within(screen.getByTestId("channel-member-principal:prin_a")).getAllByRole("button")[0]);
    expect(screen.getByTestId("peko-card-alice")).toBeEmptyDOMElement();
    openMenu("principal:prin_a");
    expect(screen.queryByTestId("wake-limit-alice")).toBeNull();
    expect(screen.getByText("When alice replies")).toBeInTheDocument();
  });

  // Found live: members on other computers showed as raw ids.
  it("lists everyone once by name, here and elsewhere", () => {
    useChannelMembersMock.mockReturnValue({ data: { members: [] }, isLoading: false });
    infoState.data = {
      kind: "group",
      pekos: [],
      people: [
        { address: "user:local:local", aliases: ["user:hub:6666"], kind: "user", name: "Frank", you: true, here: true },
        { address: "principal:hub:b1ec", aliases: ["did:key:z6Mk"], kind: "principal", name: "ada", you: false, here: false },
        { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", handle: "gina-r", you: false, here: false },
      ],
    };
    renderList();
    // No engine to name you in this test: the old "You" stands in.
    expect(screen.getByTestId("channel-members-local")).toHaveTextContent("You");
    const elsewhere = screen.getByTestId("channel-members-remote");
    expect(elsewhere).toHaveTextContent("ada");
    expect(elsewhere).toHaveTextContent("Gina");
    // Runtime ADR-124: a person's handle beside their name.
    expect(screen.getByTestId("member-handle")).toHaveTextContent("@gina-r");
    expect(elsewhere).not.toHaveTextContent("did:key");
  });

  // Runtime ADR-133 D11: you take members out of a group you manage here.
  it("lets you remove a member from a group your peko owns here, after asking", () => {
    useChannelMembersMock.mockReturnValue({ data: { members: [] }, isLoading: false });
    const people = [
      { address: "user:local:local", aliases: [], kind: "user", name: "Frank", you: true, here: true },
      { address: "principal:local:prin_a", aliases: [], kind: "principal", name: "alice", you: false, here: true },
      { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false },
    ];
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
      group: { homeHere: true, owner: "principal:local:prin_a", hubId: null, page: null, visibility: null },
      people,
    };
    renderList();
    // Not you, and not the group's owner.
    expect(screen.queryByTestId("remove-member-user:local:local")).toBeNull();
    expect(screen.queryByTestId("remove-member-principal:local:prin_a")).toBeNull();
    openMenu("user:local:local");
    expect(screen.queryByTestId("remove-member-user:local:local")).toBeNull();
    openMenu("principal:local:prin_a");
    expect(screen.queryByTestId("remove-member-principal:local:prin_a")).toBeNull();
    openMenu("user:hub:7777");
    fireEvent.click(screen.getByTestId("remove-member-user:hub:7777"));
    expect(removeState.mutate).not.toHaveBeenCalled();
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Remove Gina from this group?");
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    expect(removeState.mutate).toHaveBeenCalledWith({ member: "user:hub:7777" });
  });

  it("offers no removal where the group's home is another computer", () => {
    useChannelMembersMock.mockReturnValue({ data: { members: [] }, isLoading: false });
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
      group: { homeHere: false, owner: "principal:hub:other", hubId: null, page: null, visibility: null },
      people: [
        { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false },
      ],
    };
    renderList();
    openMenu("user:hub:7777");
    expect(screen.queryByTestId("remove-member-user:hub:7777")).toBeNull();
  });

  // Runtime ADR-150: who owns a group, who its admins are, and what the
  // owner and an admin may change, as the engine would allow it.
  describe("who runs the group", () => {
    const frank = { address: "user:hub:6666", aliases: ["user:local:local"], kind: "user", name: "Frank", you: true, here: true };
    const gina = { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false };
    const hal = { address: "user:hub:8888", aliases: [], kind: "user", name: "Hal", you: false, here: false };
    const ada = { address: "principal:hub:b1ec", aliases: ["did:key:z6Mk"], kind: "principal", name: "ada", you: false, here: false };
    function group(over: Record<string, unknown>, people = [frank, gina, hal, ada]) {
      useChannelMembersMock.mockReturnValue({ data: { members: [] }, isLoading: false });
      infoState.data = {
        kind: "group",
        pekos: [],
        group: { homeHere: true, owner: frank.address, hubId: null, page: null, visibility: null, admins: [], signed: true, ...over },
        people,
      };
      renderList();
    }
    /** Open a member's menu; what it offers about who runs the group, if anything. */
    const menu = (address: string) => {
      openMenu(address);
      return (
        screen.queryByTestId(`make-admin-${address}`) ??
        screen.queryByTestId(`remove-admin-${address}`) ??
        screen.queryByTestId(`hand-over-${address}`)
      );
    };
    const open = openMenu;

    beforeEach(() => {
      adminState.mutate.mockReset();
      adminState.error = null;
      transferState.mutate.mockReset();
      transferState.error = null;
    });

    it("marks the owner and the admins for everyone", () => {
      // A plain member sees who runs the group and can change nothing.
      group({ homeHere: false, owner: gina.address, admins: [ada.address] });
      expect(screen.getByTestId(`member-rank-${gina.address}`)).toHaveTextContent("Owner");
      expect(screen.getByTestId(`member-rank-${ada.address}`)).toHaveTextContent("Admin");
      expect(screen.queryByTestId(`member-rank-${hal.address}`)).toBeNull();
      expect(screen.queryByTestId(`member-rank-${frank.address}`)).toBeNull();
      for (const p of [frank, gina, hal, ada]) {
        expect(menu(p.address)).toBeNull();
        expect(screen.queryByTestId(`remove-member-${p.address}`)).toBeNull();
      }
      // The rows show nothing to press but the member.
      expect(screen.queryByRole("combobox")).toBeNull();
    });

    it("names an admin by any form the engine knows them as", () => {
      group({ admins: ["did:key:z6Mk"] });
      expect(screen.getByTestId(`member-rank-${ada.address}`)).toHaveTextContent("Admin");
    });

    it("lets the owner make an admin, unmake one, and hand the group over", () => {
      group({ admins: [gina.address] });
      // Nothing to change about yourself, the owner.
      expect(menu(frank.address)).toBeNull();
      open(hal.address);
      expect(screen.queryByTestId(`remove-admin-${hal.address}`)).toBeNull();
      expect(screen.getByTestId(`hand-over-${hal.address}`)).toBeInTheDocument();
      fireEvent.click(screen.getByTestId(`make-admin-${hal.address}`));
      expect(adminState.mutate).toHaveBeenCalledWith({ member: hal.address, remove: false });

      open(gina.address);
      expect(screen.queryByTestId(`make-admin-${gina.address}`)).toBeNull();
      fireEvent.click(screen.getByTestId(`remove-admin-${gina.address}`));
      expect(adminState.mutate).toHaveBeenCalledWith({ member: gina.address, remove: true });
      // The owner removes anyone else, an admin too.
      open(gina.address);
      expect(screen.getByTestId(`remove-member-${gina.address}`)).toBeInTheDocument();
    });

    it("asks before handing the group over, and says it cannot be taken back", () => {
      group({});
      open(gina.address);
      fireEvent.click(screen.getByTestId(`hand-over-${gina.address}`));
      expect(transferState.mutate).not.toHaveBeenCalled();
      const dialog = screen.getByRole("alertdialog");
      expect(dialog).toHaveTextContent("Hand this group over to Gina?");
      expect(dialog).toHaveTextContent("you can't take it back");
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(transferState.mutate).not.toHaveBeenCalled();

      open(gina.address);
      fireEvent.click(screen.getByTestId(`hand-over-${gina.address}`));
      fireEvent.click(screen.getByRole("button", { name: "Hand over" }));
      expect(transferState.mutate).toHaveBeenCalledWith({ to: gina.address });
    });

    it("lets an admin choose admins and remove members, not hand over or touch the owner", () => {
      group({ owner: gina.address, admins: [frank.address, ada.address] });
      expect(menu(gina.address)).toBeNull();
      expect(screen.queryByTestId(`remove-member-${gina.address}`)).toBeNull();
      open(hal.address);
      expect(screen.getByTestId(`make-admin-${hal.address}`)).toBeInTheDocument();
      expect(screen.queryByTestId(`hand-over-${hal.address}`)).toBeNull();
      expect(screen.getByTestId(`remove-member-${hal.address}`)).toBeInTheDocument();
      // Another admin: no longer an admin, yes; out of the group, the owner's call.
      open(ada.address);
      expect(screen.getByTestId(`remove-admin-${ada.address}`)).toBeInTheDocument();
      expect(screen.queryByTestId(`remove-member-${ada.address}`)).toBeNull();
      // An admin may step down, and nobody removes themself.
      open(frank.address);
      expect(screen.getByTestId(`remove-admin-${frank.address}`)).toBeInTheDocument();
      expect(screen.queryByTestId(`remove-member-${frank.address}`)).toBeNull();
    });

    it("owns the group through a peko of yours that owns it", () => {
      useChannelMembersMock.mockReturnValue({ data: { members: [] }, isLoading: false });
      const alice = { address: "principal:local:prin_a", aliases: [], kind: "principal", name: "alice", you: false, here: true };
      infoState.data = {
        kind: "group",
        pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
        group: { homeHere: true, owner: alice.address, hubId: null, page: null, visibility: null, admins: [], signed: true },
        people: [frank, alice, gina],
      };
      renderList();
      expect(screen.getByTestId(`member-rank-${alice.address}`)).toHaveTextContent("Owner");
      expect(menu(alice.address)).toBeNull();
      open(gina.address);
      expect(screen.getByTestId(`hand-over-${gina.address}`)).toBeInTheDocument();
      // The peko can make you an admin of its group.
      open(frank.address);
      expect(screen.getByTestId(`make-admin-${frank.address}`)).toBeInTheDocument();
    });

    it("offers an older group's owner admins only: it cannot be handed over", () => {
      group({ signed: false });
      open(gina.address);
      expect(screen.getByTestId(`make-admin-${gina.address}`)).toBeInTheDocument();
      expect(screen.queryByTestId(`hand-over-${gina.address}`)).toBeNull();
    });

    it("offers an older group's admin nothing: its owner runs it, at its home", () => {
      group({ signed: undefined, homeHere: false, owner: gina.address, admins: [frank.address] });
      for (const p of [frank, gina, hal, ada]) {
        expect(menu(p.address)).toBeNull();
        expect(screen.queryByTestId(`remove-member-${p.address}`)).toBeNull();
      }
    });

    it("shows the engine's own words when a change is refused", () => {
      adminState.error = new Error("only the group's owner or an admin makes admins");
      group({});
      expect(screen.getAllByRole("alert")[0]).toHaveTextContent(
        "only the group's owner or an admin makes admins",
      );
    });
  });

  it("lets you choose when each of your pekos replies in a group", () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["principal:prin_a", "user:local"] },
      isLoading: false,
    });
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
    };
    renderList();
    openMenu("principal:prin_a");
    expect(screen.getByText("When alice replies")).toBeInTheDocument();
    expect(screen.getByTestId("wake-mention-alice")).toHaveAttribute("aria-checked", "true");
    expect(screen.getByTestId("wake-off-alice")).toHaveAttribute("aria-checked", "false");
    fireEvent.click(screen.getByTestId("wake-off-alice"));
    expect(setWakeState.mutate).toHaveBeenCalledWith({ pekoName: "alice", wake: "off" });
    // Only your pekos have it; a person does not.
    openMenu("user:local");
    expect(screen.queryByRole("menuitemradio")).toBeNull();
  });

  it("offers no picker in a DM, which always wakes", () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["principal:prin_a", "user:local"] },
      isLoading: false,
    });
    infoState.data = {
      kind: "dm",
      pekos: [{ name: "alice", localId: "prin_a", wake: "human" }],
    };
    renderList();
    openMenu("principal:prin_a");
    expect(screen.queryByRole("menuitemradio")).toBeNull();
  });

  it("shows why a change was refused", () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["principal:prin_a"] },
      isLoading: false,
    });
    infoState.data = {
      kind: "group",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
    };
    setWakeState.error = new Error("[forbidden] only alice's owner can change how it wakes");
    renderList();
    expect(screen.getByRole("alert")).toHaveTextContent("only alice's owner");
  });

  it("renders the loading spinner while members are in-flight", () => {
    useChannelMembersMock.mockReturnValue({ data: undefined, isLoading: true });
    renderList();
    expect(screen.getByText(/Loading members/)).toBeInTheDocument();
  });

  it("renders the empty-state copy when no members exist", async () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: [] },
      isLoading: false,
    });
    renderList();
    await waitFor(() => {
      expect(screen.getByText(/No members yet/)).toBeInTheDocument();
    });
  });

  it("renders one row per member under the Local section with testid", async () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["alice", "bob"] },
      isLoading: false,
    });
    renderList();
    await waitFor(() => {
      expect(screen.getByTestId("channel-member-alice")).toBeInTheDocument();
      expect(screen.getByTestId("channel-member-bob")).toBeInTheDocument();
    });
    // A member here is a face and a name, nothing more.
    expect(screen.queryByTestId("runtime-badge-local")).toBeNull();
  });

  // PR-3b / P1.2 attribution: when the IPC surfaces `memberProvenance`,
  // principals whose `runtimeId !== null` render under the Remote
  // section with a Globe icon + a per-runtime badge. Local rows keep
  // the Monitor icon + "local" badge. Pre-PR-3b runtimes omit the
  // field and fall back to the all-local rendering.
  it("splits local and remote members when memberProvenance is present", async () => {
    useChannelMembersMock.mockReturnValue({
      data: {
        members: ["alice", "bob", "carol"],
        memberProvenance: [
          { principal: "alice", runtimeId: null },
          { principal: "bob", runtimeId: "did:key:zRuntimeB" },
          { principal: "carol", runtimeId: "did:key:zRuntimeC" },
        ],
      },
      isLoading: false,
    });
    renderList();

    await waitFor(() => {
      expect(screen.getByTestId("channel-members-local")).toBeInTheDocument();
      expect(screen.getByTestId("channel-members-remote")).toBeInTheDocument();
    });

    // Local section: only the principal with runtimeId === null.
    const localSection = screen.getByTestId("channel-members-local");
    expect(localSection).toHaveTextContent("alice");
    expect(localSection).not.toHaveTextContent("bob");
    expect(localSection).not.toHaveTextContent("carol");

    // Remote section: every principal with a non-null runtimeId.
    const remoteSection = screen.getByTestId("channel-members-remote");
    expect(remoteSection).toHaveTextContent("bob");
    expect(remoteSection).toHaveTextContent("carol");
    expect(remoteSection).not.toHaveTextContent("alice");

    // Per-runtime badges present; the local badge appears once.
    expect(
      screen.getByTestId("runtime-badge-did:key:zRuntimeB"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("runtime-badge-did:key:zRuntimeC"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("runtime-badge-local")).toBeNull();
  });

  // Back-compat: pre-PR-3b runtimes don't surface `memberProvenance`,
  // so the list still renders all members as local.
  it("falls back to all-local rendering when memberProvenance is missing", async () => {
    useChannelMembersMock.mockReturnValue({
      data: { members: ["alice", "bob"] },
      isLoading: false,
    });
    renderList();
    await waitFor(() => {
      expect(screen.getByTestId("channel-members-local")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("channel-members-remote")).not.toBeInTheDocument();
  });
});