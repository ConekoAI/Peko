// Being found in the Hub's search is a choice (pekohub ADR-016 D1, D2):
// a switch for you in Settings → Account, and one for each public peko
// in its Sharing page, where a peko may also say it answers for a
// business. Both are the signed-in person's own settings on PekoHub.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

type Answer = { status: number; body: string };
const ok = (body: unknown): Answer => ({ status: 200, body: JSON.stringify(body) });
const invokeMock = vi.fn<(cmd: string, args: Record<string, unknown>) => Promise<Answer | null>>();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args: Record<string, unknown>) => invokeMock(cmd, args),
}));

const signedIn = { value: true };
vi.mock("../hooks/useRuntimes", () => ({
  usePekohubBundle: () => ({ data: signedIn.value ? { access_token: "t" } : null }),
}));
vi.mock("../hooks/useSettings", () => ({ useSettings: () => ({ data: [] }) }));
const pekos: { name: string; exposure: string; hubId: string | null }[] = [];
vi.mock("../hooks/usePrincipals", () => ({
  usePrincipals: () => ({ data: pekos }),
  useLocalPerson: () => ({ data: { name: "Mira", handle: "mira" } }),
}));

import HubListingSetting from "../components/HubListingSetting";
import PekoHubListing from "../components/peko/HubListing";
import { topicsOf } from "../lib/hubListing";

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={qc}>{node}</QueryClientProvider>);
}

/** What PekoHub has for the peko, as its public page data. */
let onHub: { listed?: boolean; service?: Record<string, unknown> | null } | null;

beforeEach(() => {
  signedIn.value = true;
  pekos.splice(0, pekos.length, { name: "ada", exposure: "public", hubId: "hub-ada" });
  onHub = { listed: false, service: null };
  invokeMock.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd === "hub_look") return onHub ? ok({ liveInstance: { publicName: "ada", ...onHub } }) : { status: 404, body: "{}" };
    if (cmd === "hub_peko_listing_set") {
      onHub = {
        listed: !!args.listed,
        service: args.keepService ? (onHub?.service ?? null) : ((args.service as Record<string, unknown>) ?? null),
      };
      return ok(onHub);
    }
    if (cmd === "hub_listing_get") return ok({ listed: false });
    if (cmd === "hub_listing_set") return ok({ listed: args.listed });
    return null;
  });
});

describe("a peko in the Hub's search", () => {
  it("is off until its owner shows it, and the switch alone keeps what the peko says", async () => {
    wrap(<PekoHubListing name="ada" />);
    const show = await screen.findByRole("switch", { name: /Show in Hub search/ });
    expect(show).not.toBeChecked();
    // Read from its public page, by your handle and its name.
    expect(invokeMock).toHaveBeenCalledWith("hub_look", {
      baseUrl: "https://api.pekohub.ai",
      look: { kind: "peko", owner: "mira", name: "ada" },
    });
    // Not listed: nothing about a business yet.
    expect(screen.queryByRole("switch", { name: /It answers for a business/ })).toBeNull();

    fireEvent.click(show);
    await waitFor(() => expect(show).toBeChecked());
    expect(invokeMock).toHaveBeenCalledWith("hub_peko_listing_set", {
      hub: "https://api.pekohub.ai",
      hubId: "hub-ada",
      listed: true,
      service: null,
      keepService: true,
    });
    expect(screen.getByRole("switch", { name: /It answers for a business/ })).not.toBeChecked();
  });

  it("says what a business's peko does: one line, topics, a place and a website", async () => {
    onHub = { listed: true, service: null };
    wrap(<PekoHubListing name="ada" />);
    fireEvent.click(await screen.findByRole("switch", { name: /It answers for a business/ }));
    // Nothing is sent until it says what it does.
    const save = screen.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalledWith("hub_peko_listing_set", expect.anything());

    fireEvent.change(screen.getByLabelText("What it does"), { target: { value: " Outages and meter readings. " } });
    fireEvent.change(screen.getByLabelText("Topics"), { target: { value: "electricity, moving; Electricity,a,b,c" } });
    fireEvent.change(screen.getByLabelText("Place"), { target: { value: "Tokyo" } });
    fireEvent.change(screen.getByLabelText("Website"), { target: { value: "https://desk.example" } });
    expect(screen.getByText("Up to 4, separated by commas.")).toBeInTheDocument();
    fireEvent.click(save);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("hub_peko_listing_set", {
        hub: "https://api.pekohub.ai",
        hubId: "hub-ada",
        listed: true,
        service: {
          about: "Outages and meter readings.",
          // Trimmed, no repeats, four at most.
          topics: ["electricity", "moving", "a", "b"],
          place: "Tokyo",
          site: "https://desk.example",
        },
        keepService: false,
      }),
    );
    expect(await screen.findByTestId("peko-listing-saved")).toBeInTheDocument();
    // Its one button is not the page's teal one.
    expect(save).toHaveClass("btn-secondary");

    // No longer a business: it says so at once.
    fireEvent.click(screen.getByRole("switch", { name: /It answers for a business/ }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenLastCalledWith("hub_peko_listing_set", {
        hub: "https://api.pekohub.ai",
        hubId: "hub-ada",
        listed: true,
        service: null,
        keepService: false,
      }),
    );
  });

  it("shows what PekoHub already has", async () => {
    onHub = { listed: true, service: { about: "Livestream briefs.", topics: ["livestream"], place: "Remote", site: null } };
    wrap(<PekoHubListing name="ada" />);
    expect(await screen.findByLabelText("What it does")).toHaveValue("Livestream briefs.");
    expect(screen.getByLabelText("Topics")).toHaveValue("livestream");
    expect(screen.getByRole("switch", { name: /It answers for a business/ })).toBeChecked();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("says why PekoHub refused", async () => {
    invokeMock.mockImplementation(async (cmd) =>
      cmd === "hub_look"
        ? ok({ liveInstance: { listed: false, service: null } })
        : { status: 409, body: JSON.stringify({ error: "Only a public peko can be listed." }) },
    );
    wrap(<PekoHubListing name="ada" />);
    fireEvent.click(await screen.findByRole("switch", { name: /Show in Hub search/ }));
    expect(await screen.findByTestId("peko-listing-error")).toHaveTextContent("Only a public peko can be listed.");
  });

  it("has no switch for a peko that is not public, signed out, or on a PekoHub from before listing", async () => {
    pekos[0] = { name: "ada", exposure: "private", hubId: "hub-ada" };
    const { unmount } = wrap(<PekoHubListing name="ada" />);
    expect(screen.queryByTestId("peko-listing")).toBeNull();
    expect(invokeMock).not.toHaveBeenCalled();
    unmount();

    pekos[0] = { name: "ada", exposure: "public", hubId: "hub-ada" };
    signedIn.value = false;
    const out = wrap(<PekoHubListing name="ada" />);
    expect(screen.queryByTestId("peko-listing")).toBeNull();
    expect(invokeMock).not.toHaveBeenCalled();
    out.unmount();

    // An older PekoHub's page data says nothing of listing.
    signedIn.value = true;
    onHub = {};
    wrap(<PekoHubListing name="ada" />);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("hub_look", expect.anything()));
    expect(screen.queryByTestId("peko-listing")).toBeNull();
  });

  it("reads topics as written: commas or semicolons, no repeats, four at most", () => {
    expect(topicsOf(" a, b ;c\n d, e")).toEqual(["a", "b", "c", "d"]);
    expect(topicsOf("Tea, tea, , TEA")).toEqual(["Tea"]);
    expect(topicsOf("")).toEqual([]);
  });
});

describe("you in the Hub's search", () => {
  it("is a switch in your account, off until you turn it on", async () => {
    wrap(<HubListingSetting />);
    const show = await screen.findByRole("switch", { name: /Show me in Hub search/ });
    expect(show).not.toBeChecked();
    expect(screen.getByText("People find you on PekoHub by your name. Off, only @mira finds you.")).toBeInTheDocument();
    fireEvent.click(show);
    await waitFor(() => expect(show).toBeChecked());
    expect(invokeMock).toHaveBeenCalledWith("hub_listing_set", { hub: "https://api.pekohub.ai", listed: true });
  });

  it("is not shown signed out, or on a PekoHub from before listing", async () => {
    signedIn.value = false;
    const { unmount } = wrap(<HubListingSetting />);
    expect(screen.queryByTestId("hub-listing-setting")).toBeNull();
    expect(invokeMock).not.toHaveBeenCalled();
    unmount();

    signedIn.value = true;
    invokeMock.mockResolvedValue({ status: 404, body: "{}" });
    wrap(<HubListingSetting />);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("hub_listing_get", expect.anything()));
    expect(screen.queryByTestId("hub-listing-setting")).toBeNull();
  });
});
