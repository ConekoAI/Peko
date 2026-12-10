// src/__tests__/ChannelHeader.test.tsx
//
// P1.10 polish: render coverage for the "View only" chip on the
// channel header when the viewer isn't a member. Also pins the
// member / invite button visibility rules.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const useChannelMock = vi.fn();
const infoState: { data: unknown } = { data: undefined };

const renameState = {
  mutate: vi.fn(),
  reset: vi.fn(),
  isPending: false,
  error: null as Error | null,
};

vi.mock("../hooks/useChannels", () => ({
  useChannel: (...args: unknown[]) => useChannelMock(...args),
  useChannelInfo: () => infoState,
  useRenameGroup: () => renameState,
}));
vi.mock("../hooks/usePrincipals", () => ({
  useLocalUserAccount: () => ({ data: null }),
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: null }),
  usePrincipals: () => ({ data: [{ name: "alice", localId: "prin_alice", runtimeId: "local" }] }),
}));

import ChannelHeader from "../components/ChannelHeader";
import type { Answering } from "../lib/api";

function renderHeader(
  props: Partial<React.ComponentProps<typeof ChannelHeader>> = {},
  answering: Answering[] = [],
) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  qc.setQueryData(["answering"], answering);
  return render(
    <QueryClientProvider client={qc}>
      <ChannelHeader channelId="chan_alpha" onInviteClick={() => {}} onLeaveClick={() => {}} {...props} />
    </QueryClientProvider>,
  );
}

const detail = {
  channelId: "chan_alpha",
  name: "design",
  creator: "prin_alice",
  createdAt: "2026-08-05T12:00:00Z",
  memberCount: 3,
  runtimeId: "local",
};

describe("ChannelHeader", () => {
  beforeEach(() => {
    useChannelMock.mockReset();
    infoState.data = undefined;
  });

  it("badges a group, or a direct message, from the channel's kind", () => {
    useChannelMock.mockReturnValue({ data: detail });
    infoState.data = { kind: "group", pekos: [] };
    const { unmount } = renderHeader();
    expect(screen.getByTestId("channel-kind-badge")).toHaveTextContent("Group");
    unmount();
    infoState.data = { kind: "dm", pekos: [] };
    renderHeader();
    expect(screen.getByTestId("channel-kind-badge")).toHaveTextContent("Direct message");
  });

  // Runtime ADR-140: the header names who is answering in the group.
  it("names the pekos answering here, each with one word", () => {
    useChannelMock.mockReturnValue({ data: detail });
    infoState.data = { kind: "group", pekos: [] };
    renderHeader({}, [
      { channel: "chan_alpha", actor: "principal:local:prin_alice", phase: "writing", since: "2026-12-03T10:00:00Z" },
      { channel: "chan_other", actor: "principal:local:prin_alice", phase: "working", since: "2026-12-03T10:00:00Z" },
    ]);
    expect(screen.getByTestId("channel-answering")).toHaveTextContent("alice · Writing");
    expect(screen.queryByText(/Created by/)).toBeNull();
  });

  it("names the creator", () => {
    useChannelMock.mockReturnValue({
      data: { ...detail, creator: "principal:local:prin_alice" },
    });
    renderHeader();
    expect(screen.getByText("alice")).toHaveAttribute("title", "principal:local:prin_alice");
  });

  it("renders the channel name + creator line when detail is loaded", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader();
    expect(screen.getByRole("heading", { name: /design/ })).toBeInTheDocument();
    // A local peko's id resolves to its name.
    expect(screen.getByText("alice")).toBeInTheDocument();
  });

  it("shows the View only chip when isMember === false (P1.10)", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader({ isMember: false });
    expect(screen.getByTestId("channel-guest-chip")).toBeInTheDocument();
    expect(screen.getByTestId("channel-guest-chip")).toHaveTextContent(/View only/);
  });

  it("hides the View only chip when isMember === true", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader({ isMember: true });
    expect(screen.queryByTestId("channel-guest-chip")).toBeNull();
  });

  it("hides Invite / Leave buttons when isMember === false", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader({ isMember: false });
    expect(screen.queryByTestId("channel-invite-button")).toBeNull();
    expect(screen.queryByTestId("channel-leave-button")).toBeNull();
  });

  it("shows Invite / Leave buttons when isMember === true", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader({ isMember: true });
    expect(screen.getByTestId("channel-invite-button")).toBeInTheDocument();
    expect(screen.getByTestId("channel-leave-button")).toBeInTheDocument();
  });

  // Runtime ADR-150 D2: the owner or an admin renames a group that has a
  // signed member list; everyone sees the name it has now.
  describe("renaming the group", () => {
    const you = { address: "user:hub:6666", aliases: [], kind: "user", name: "maya", you: true, here: true };
    const gina = { address: "user:hub:7777", aliases: [], kind: "user", name: "Gina", you: false, here: false };
    const info = (group: Record<string, unknown>, name = "design") => ({
      kind: "group",
      name,
      pekos: [],
      people: [you, gina],
      group: { homeHere: true, owner: you.address, hubId: null, page: null, visibility: null, admins: [], signed: true, ...group },
    });

    beforeEach(() => {
      renameState.mutate.mockReset();
      renameState.error = null;
      useChannelMock.mockReturnValue({ data: detail });
    });

    it("shows the name the group has now, not the one it was made with", () => {
      infoState.data = info({}, "design team");
      renderHeader();
      expect(screen.getByRole("heading", { name: "design team" })).toBeInTheDocument();
    });

    it("lets the owner rename it", () => {
      infoState.data = info({});
      renderHeader();
      fireEvent.click(screen.getByTestId("channel-rename-button"));
      const field = screen.getByTestId("group-rename-name");
      expect(field).toHaveValue("design");
      // The same name is nothing to save.
      expect(screen.getByTestId("group-rename-save")).toBeDisabled();
      fireEvent.change(field, { target: { value: "  design team " } });
      fireEvent.click(screen.getByTestId("group-rename-save"));
      expect(renameState.mutate).toHaveBeenCalledWith({ name: "design team" }, expect.anything());
    });

    it("lets an admin rename it", () => {
      infoState.data = info({ owner: gina.address, admins: [you.address] });
      renderHeader();
      expect(screen.getByTestId("channel-rename-button")).toBeInTheDocument();
    });

    it("offers no rename to a plain member, a viewer, or in an older group", () => {
      infoState.data = info({ homeHere: false, owner: gina.address });
      const { unmount } = renderHeader();
      expect(screen.queryByTestId("channel-rename-button")).toBeNull();
      unmount();
      infoState.data = info({});
      const viewer = renderHeader({ isMember: false });
      expect(screen.queryByTestId("channel-rename-button")).toBeNull();
      viewer.unmount();
      // No signed member list: the engine would refuse.
      infoState.data = info({ signed: false });
      renderHeader();
      expect(screen.queryByTestId("channel-rename-button")).toBeNull();
    });

    it("keeps the dialog open and shows why a rename was refused", () => {
      renameState.error = new Error("only the group's owner or an admin renames the group");
      infoState.data = info({});
      renderHeader();
      fireEvent.click(screen.getByTestId("channel-rename-button"));
      expect(screen.getByRole("alert")).toHaveTextContent(
        "only the group's owner or an admin renames the group",
      );
      expect(screen.getByTestId("group-rename-name")).toBeInTheDocument();
    });
  });

  it("falls back to the bare channelId row when detail is still loading", () => {
    useChannelMock.mockReturnValue({ data: undefined });
    renderHeader();
    expect(screen.getByText(/chan_alpha/)).toBeInTheDocument();
  });
});