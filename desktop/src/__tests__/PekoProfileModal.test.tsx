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
vi.mock("../components/IdentityCode", () => ({ IdentityCodeRow: () => null }));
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
  });

  it("opens the profile of a peko on another computer as before", () => {
    render(
      <PekoProfileModal open principalName="remy" runtimeId="hub:https://pekohub.org" onClose={vi.fn()} />,
    );
    expect(screen.getByTestId("peko-settings")).toHaveAttribute("data-runtime", "hub:https://pekohub.org");
    expect(screen.queryByTestId("peko-profile-card")).toBeNull();
  });
});
