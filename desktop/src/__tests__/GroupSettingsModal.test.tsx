// A group's profile card and its settings: everything that changes the
// group is in the settings, not in its header.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const infoState: { data: unknown } = { data: undefined };
const renameState = {
  mutate: vi.fn(),
  reset: vi.fn(),
  isPending: false,
  error: null as Error | null,
};
const detail = {
  channelId: "chan_alpha",
  name: "design",
  creator: "principal:local:prin_alice",
  createdAt: "2026-08-05T12:00:00Z",
  memberCount: 3,
  runtimeId: "local",
};
vi.mock("../hooks/useChannels", () => ({
  useChannel: () => ({ data: detail }),
  useChannelInfo: () => infoState,
  useRenameGroup: () => renameState,
}));
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => ({ data: [{ name: "alice", localId: "prin_alice", runtimeId: "local" }] }),
}));
vi.mock("../components/GroupSharePanel", () => ({ default: () => <div data-testid="group-share" /> }));

import GroupProfileModal from "../components/modals/GroupProfileModal";
import GroupSettingsModal from "../components/modals/GroupSettingsModal";

const you = { address: "user:hub:6666", aliases: [], kind: "user", name: "maya", you: true, here: true };
const gina = { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false };
const info = (group: Record<string, unknown>, name = "design") => ({
  kind: "group",
  name,
  pekos: [],
  people: [you, gina],
  group: { homeHere: true, owner: you.address, hubId: null, page: null, visibility: null, admins: [], signed: true, ...group },
});

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

function renderSettings(props: Partial<React.ComponentProps<typeof GroupSettingsModal>> = {}) {
  return wrap(
    <GroupSettingsModal open channelId="chan_alpha" onClose={vi.fn()} onInvite={vi.fn()} onLeave={vi.fn()} {...props} />,
  );
}

describe("GroupProfileModal", () => {
  beforeEach(() => {
    infoState.data = info({});
  });

  it("shows the group's name, how many are in it and who made it, and goes on to its settings", () => {
    const onSettings = vi.fn();
    wrap(<GroupProfileModal open channelId="chan_alpha" isMember onClose={vi.fn()} onSettings={onSettings} />);
    expect(screen.getByRole("dialog", { name: "design's profile" })).toBeInTheDocument();
    expect(screen.getByTestId("group-profile-card")).toHaveTextContent("design");
    expect(screen.getByText("Members").parentElement).toHaveTextContent("2");
    expect(screen.getByText(/Created by/)).toHaveTextContent("alice");
    fireEvent.click(screen.getByRole("button", { name: "Group settings" }));
    expect(onSettings).toHaveBeenCalled();
  });

  it("offers no settings to someone only reading along", () => {
    wrap(<GroupProfileModal open channelId="chan_alpha" isMember={false} onClose={vi.fn()} />);
    expect(screen.getByText("View only")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Group settings" })).toBeNull();
  });
});

// Runtime ADR-150 D2: the owner or an admin renames a group that has a
// signed member list.
describe("GroupSettingsModal", () => {
  beforeEach(() => {
    renameState.mutate.mockReset();
    renameState.error = null;
    infoState.data = info({});
  });

  it("lets the owner rename it", () => {
    renderSettings();
    const field = screen.getByTestId("group-rename-name");
    expect(field).toHaveValue("design");
    // The same name is nothing to save.
    expect(screen.getByTestId("group-rename-save")).toBeDisabled();
    fireEvent.change(field, { target: { value: "  design team " } });
    fireEvent.click(screen.getByTestId("group-rename-save"));
    expect(renameState.mutate).toHaveBeenCalledWith({ name: "design team" });
  });

  it("lets an admin rename it", () => {
    infoState.data = info({ owner: gina.address, admins: [you.address] });
    renderSettings();
    expect(screen.getByTestId("group-rename-name")).toBeEnabled();
  });

  it("shows the name without a way to change it to a plain member, or in an older group", () => {
    infoState.data = info({ homeHere: false, owner: gina.address });
    const { unmount } = renderSettings();
    expect(screen.getByTestId("group-rename-name")).toBeDisabled();
    expect(screen.queryByTestId("group-rename-save")).toBeNull();
    unmount();
    // No signed member list: the engine would refuse.
    infoState.data = info({ signed: false });
    renderSettings();
    expect(screen.getByTestId("group-rename-name")).toBeDisabled();
  });

  it("shows why a rename was refused", () => {
    renameState.error = new Error("only the group's owner or an admin renames the group");
    renderSettings();
    expect(screen.getByRole("alert")).toHaveTextContent("only the group's owner or an admin renames the group");
  });

  it("has inviting and sharing on one page, and leaving in the danger zone", () => {
    const onInvite = vi.fn();
    const onLeave = vi.fn();
    renderSettings({ onInvite, onLeave });
    expect(screen.queryByTestId("channel-invite-button")).toBeNull();
    fireEvent.click(screen.getByTestId("settings-tab-sharing"));
    expect(screen.getByTestId("group-share")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("channel-invite-button"));
    expect(onInvite).toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("settings-tab-danger"));
    fireEvent.click(screen.getByTestId("channel-leave-button"));
    expect(onLeave).toHaveBeenCalled();
  });
});
