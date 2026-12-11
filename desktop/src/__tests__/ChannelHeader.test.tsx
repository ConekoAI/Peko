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
      <ChannelHeader channelId="chan_alpha" {...props} />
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

  it("shows the name and nothing to change the group with", () => {
    useChannelMock.mockReturnValue({ data: detail });
    renderHeader({ isMember: true });
    expect(screen.getByRole("heading", { name: /design/ })).toBeInTheDocument();
    // Who made it and when are on its card; renaming, sharing, inviting
    // and leaving are in its settings.
    expect(screen.queryByText(/Created by/)).toBeNull();
    for (const id of ["channel-rename-button", "channel-share-button", "channel-invite-button", "channel-leave-button"]) {
      expect(screen.queryByTestId(id)).toBeNull();
    }
  });

  it("opens the group's card from its name", () => {
    useChannelMock.mockReturnValue({ data: detail });
    const onOpenProfile = vi.fn();
    renderHeader({ onOpenProfile });
    fireEvent.click(screen.getByTestId("channel-header-identity"));
    expect(onOpenProfile).toHaveBeenCalled();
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

  it("shows the name the group has now, not the one it was made with", () => {
    useChannelMock.mockReturnValue({ data: detail });
    infoState.data = { kind: "group", name: "design team", pekos: [] };
    renderHeader();
    expect(screen.getByRole("heading", { name: "design team" })).toBeInTheDocument();
  });

  it("falls back to the bare channelId row when detail is still loading", () => {
    useChannelMock.mockReturnValue({ data: undefined });
    renderHeader();
    expect(screen.getByText(/chan_alpha/)).toBeInTheDocument();
  });
});