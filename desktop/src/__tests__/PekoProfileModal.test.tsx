// A peko's profile card, opened from its chat header or the chat list.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";

const principalState: { data: unknown } = { data: undefined };
vi.mock("../hooks/usePrincipals", () => ({
  usePrincipal: () => ({ data: principalState.data, isLoading: false }),
  useLocalUserAccount: () => ({ data: null }),
  useYou: () => ({ name: "Mei", handle: null }),
}));
vi.mock("../hooks/useModels", () => ({
  useModels: () => ({ data: [{ id: "fast", displayName: "Fast model", enabled: true }] }),
}));
vi.mock("../hooks/usePrincipalStatus", () => ({
  usePrincipalStatus: () => ({ data: { status: "online" } }),
  statusBadge: () => ({ label: "Online", color: "text-lime" }),
}));
const remoteState: { record: Record<string, unknown> | undefined; status: string } = {
  record: undefined,
  status: "online",
};
const removeMutate = vi.fn((_args: unknown, opts?: { onSuccess?: () => void }) => opts?.onSuccess?.());
vi.mock("../hooks/useRemotePrincipals", () => ({
  useRemotePeko: (_runtimeId: string, name: string) => ({
    record: remoteState.record,
    status: { data: { status: remoteState.status } },
    identity: { name, avatar: "🦊", initials: "R", accent: "sky" },
    description: "Finds things",
    title: "Remy",
  }),
  useRemotePrincipalRemove: () => ({ mutate: removeMutate, isPending: false, error: null }),
}));
vi.mock("../components/peko/ReportPicture", () => ({ default: () => null }));
vi.mock("../components/IdentityCode", () => ({ IdentityCodeRow: () => null }));
vi.mock("../components/peko/UsageMeter", () => ({
  default: ({ runtimeId, setOn }: { runtimeId?: string; setOn?: string }) => (
    <button type="button" data-testid="usage-meter" data-runtime={runtimeId ?? "local"} data-set-on={setOn} />
  ),
}));
vi.mock("../components/modals/PrincipalProfileModal", () => ({
  default: ({ open, runtimeId }: { open: boolean; runtimeId?: string }) =>
    open ? <div data-testid="peko-settings" data-runtime={runtimeId ?? "local"} /> : null,
  effectiveRegistration: (p: { exposure?: string }) => p.exposure ?? "",
  ownerLabel: () => "Mei",
  registrationLabel: (e: string) => e,
}));

import PekoProfileModal from "../components/modals/PekoProfileModal";

const HELPER = {
  name: "helper",
  displayName: "Helper Bot",
  description: "personal assistant",
  exposure: "public",
  preferredModelId: "fast",
  owner: "user:local",
  runtimeId: "local",
};

describe("PekoProfileModal", () => {
  beforeEach(() => {
    principalState.data = HELPER;
    remoteState.record = undefined;
    remoteState.status = "online";
  });

  it("shows a peko's card, and its owner goes on to its settings", () => {
    const onClose = vi.fn();
    render(<PekoProfileModal open principalName="helper" onClose={onClose} />);
    expect(screen.getByRole("dialog", { name: "Helper Bot's profile" })).toBeInTheDocument();
    const card = screen.getByTestId("peko-profile-card");
    expect(card).toHaveTextContent("Helper Bot");
    expect(card).toHaveTextContent("@helper");
    expect(card).toHaveTextContent("Online");
    expect(card).toHaveTextContent("personal assistant");
    expect(screen.getByText("Fast model")).toBeInTheDocument();
    expect(screen.getByText("Owner").parentElement).toHaveTextContent("Mei");

    // Its spend shows in the card's header, to its owner.
    expect(screen.getByTestId("usage-meter")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Peko settings" }));
    expect(screen.getByTestId("peko-settings")).toBeInTheDocument();
    expect(screen.queryByTestId("peko-profile-card")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("closes from its button and from a click outside", () => {
    const onClose = vi.fn();
    render(<PekoProfileModal open principalName="helper" onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    fireEvent.click(screen.getByTestId("peko-profile-modal"));
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("offers its settings only to its owner", () => {
    principalState.data = { ...HELPER, owner: "user:hub:9a2f0000-0000-4000-8000-000000000000" };
    render(<PekoProfileModal open principalName="helper" onClose={vi.fn()} />);
    expect(screen.queryByRole("button", { name: "Peko settings" })).toBeNull();
    expect(screen.queryByTestId("usage-meter")).toBeNull();
  });

  it("opens beside what it was opened from, and closes from a click elsewhere", () => {
    const onClose = vi.fn();
    const face = document.createElement("button");
    document.body.appendChild(face);
    render(<PekoProfileModal open principalName="helper" anchor={face} onClose={onClose} />);
    expect(screen.getByRole("dialog", { name: "Helper Bot's profile" })).toBeInTheDocument();
    // No close button and no backdrop: a card, not a window.
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    fireEvent.mouseDown(screen.getByTestId("peko-profile-card"));
    fireEvent.mouseDown(face);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.mouseDown(document.body);
    expect(onClose).toHaveBeenCalledTimes(1);
    face.remove();
  });

  const REMY = {
    hubUrl: "https://pekohub.org",
    owner: "tester",
    principalName: "remy",
    displayName: "Remy",
    exposure: "public",
    status: "online",
    runtimeId: "hub:https://pekohub.org",
    addedAtUnixMs: 0,
    hasInviteToken: false,
  };

  // One of yours on another computer has the card a peko of this computer
  // has, and one line more: the computer it runs on.
  it("shows your peko on another computer in the same card, naming its computer", () => {
    remoteState.record = { ...REMY, exposure: "private", fromAccount: true, runtimeName: "Maya's Mac mini" };
    remoteState.status = "offline";
    render(<PekoProfileModal open principalName="remy" runtimeId={REMY.runtimeId} onClose={vi.fn()} />);
    expect(screen.getByRole("dialog", { name: "Remy's profile" })).toBeInTheDocument();
    const card = screen.getByTestId("peko-profile-card");
    expect(card).toHaveTextContent("Remy");
    expect(card).toHaveTextContent("@remy");
    expect(card).toHaveTextContent("Finds things");
    expect(screen.getByTestId("presence-dot")).toHaveAttribute("data-presence", "offline");
    expect(screen.getByText("Runs on").parentElement).toHaveTextContent("Maya's Mac mini");
    expect(screen.getByText("Owner").parentElement).toHaveTextContent("Mei");
    // Its spend is read from that computer, where its limits are set.
    const meter = screen.getByTestId("usage-meter");
    expect(meter).toHaveAttribute("data-runtime", REMY.runtimeId);
    expect(meter).toHaveAttribute("data-set-on", "Maya's Mac mini");
    // Its settings stay on the computer it runs on.
    expect(screen.queryByTestId("open-peko-settings")).toBeNull();
    // It follows your account: nothing to remove by hand, no page to link.
    expect(screen.queryByRole("button", { name: /remove from your list/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /copy share link/i })).toBeNull();
    expect(screen.queryByText(/pekohub\.org/)).toBeNull();
  });

  it("says 'Your other computer' while PekoHub hasn't named it", () => {
    remoteState.record = { ...REMY, fromAccount: true };
    render(<PekoProfileModal open principalName="remy" runtimeId={REMY.runtimeId} onClose={vi.fn()} />);
    expect(screen.getByTestId("peko-computer")).toHaveTextContent("Your other computer");
  });

  it("shows someone else's peko with its page's link, and takes it off your list", () => {
    remoteState.record = REMY;
    const onClose = vi.fn();
    const onRemoved = vi.fn();
    render(
      <PekoProfileModal open principalName="remy" runtimeId={REMY.runtimeId} onClose={onClose} onRemoved={onRemoved} />,
    );
    expect(screen.getByText("Owner").parentElement).toHaveTextContent("@tester");
    expect(screen.getByText("pekohub.org")).toBeInTheDocument();
    expect(screen.getByText(/^https:\/\/.+\/tester\/remy$/)).toBeInTheDocument();
    expect(screen.queryByText("Runs on")).toBeNull();
    expect(screen.queryByTestId("open-peko-settings")).toBeNull();
    // Its spend is its owner's to see.
    expect(screen.queryByTestId("usage-meter")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /remove from your list/i }));
    fireEvent.click(screen.getByRole("button", { name: /^remove$/i }));
    expect(removeMutate).toHaveBeenCalledWith(
      { hubUrl: "https://pekohub.org", owner: "tester", principalName: "remy" },
      expect.anything(),
    );
    expect(onClose).toHaveBeenCalled();
    expect(onRemoved).toHaveBeenCalled();
  });

  it("offers no link for someone's private peko, and says when one left your list", () => {
    remoteState.record = { ...REMY, exposure: "private" };
    const { unmount } = render(
      <PekoProfileModal open principalName="remy" runtimeId={REMY.runtimeId} onClose={vi.fn()} />,
    );
    expect(screen.queryByRole("button", { name: /copy share link/i })).toBeNull();
    unmount();
    remoteState.record = undefined;
    render(<PekoProfileModal open principalName="remy" runtimeId={REMY.runtimeId} onClose={vi.fn()} />);
    expect(screen.getByText("This peko is no longer in your list.")).toBeInTheDocument();
  });
});
