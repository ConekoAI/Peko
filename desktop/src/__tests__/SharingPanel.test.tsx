import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const api = vi.hoisted(() => ({
  principalAccess: vi.fn(),
  principalSetAccess: vi.fn(),
  pickSharedPath: vi.fn(),
}));
vi.mock("../lib/api", () => api);
// Being found in the Hub's search has tests of its own (HubListing.test.tsx).
vi.mock("../components/peko/HubListing", () => ({ default: () => null }));

import SharingPanel, { personLabel } from "../components/peko/SharingPanel";
import type { PekoAccess } from "../types";

const everyone = {
  tools: ["Read", "Glob", "Fetch"],
  mcp: [],
  read: ["public/", "kb/CONVENTIONS.md"],
  write: [],
  ask_owner: false,
};

function access(overrides: Partial<PekoAccess> = {}): PekoAccess {
  return {
    visitors: everyone,
    people: [],
    known: [{ address: "visitor:local:+15550100", display_name: "Ada" }],
    servers: ["orders"],
    workspace: "/home/me/.peko/pekos/desk",
    revision: "r1",
    ...overrides,
  };
}

function wrap(node: React.ReactNode, staleTime = 0) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime } } });
  const tree = (shown: React.ReactNode) => (
    <QueryClientProvider client={client}>{shown}</QueryClientProvider>
  );
  const view = render(tree(node));
  return { client, show: (next: React.ReactNode) => view.rerender(tree(next)) };
}

describe("SharingPanel", () => {
  beforeEach(() => {
    api.principalAccess.mockReset();
    api.principalSetAccess.mockReset();
    api.pickSharedPath.mockReset();
  });

  it("shows what everyone reaches", async () => {
    api.principalAccess.mockResolvedValue(access());
    wrap(<SharingPanel name="desk" />);
    expect(await screen.findByText("public/")).toBeInTheDocument();
    expect(screen.getByText("kb/CONVENTIONS.md")).toBeInTheDocument();
    expect(screen.getByTestId("sharing-everyone-web")).toBeChecked();
    expect(screen.getByTestId("sharing-everyone-service-orders")).not.toBeChecked();
    expect(screen.getByLabelText("When they ask for more")).toHaveValue("refuse");
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
  });

  it("adds a shared folder and a service, then saves", async () => {
    api.principalAccess.mockResolvedValue(access());
    api.pickSharedPath.mockResolvedValue("menu/");
    api.principalSetAccess.mockImplementation(async (_n, visitors, people) =>
      access({ visitors, people }),
    );
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-read-folder"));
    expect(await screen.findByText("menu/")).toBeInTheDocument();
    expect(api.pickSharedPath).toHaveBeenCalledWith("/home/me/.peko/pekos/desk", true);
    fireEvent.click(screen.getByTestId("sharing-everyone-service-orders"));
    fireEvent.change(screen.getByLabelText("When they ask for more"), { target: { value: "ask" } });

    fireEvent.click(screen.getByTestId("sharing-save"));
    await waitFor(() => expect(api.principalSetAccess).toHaveBeenCalled());
    const [name, visitors, people] = api.principalSetAccess.mock.calls[0];
    expect(name).toBe("desk");
    expect(visitors.read).toEqual(["public/", "kb/CONVENTIONS.md", "menu/"]);
    expect(visitors.mcp).toEqual(["orders"]);
    expect(visitors.ask_owner).toBe(true);
    expect(people).toEqual([]);
    expect(await screen.findByTestId("sharing-saved")).toBeInTheDocument();
  });

  it("says when a picked file is outside the peko's folder", async () => {
    api.principalAccess.mockResolvedValue(access());
    api.pickSharedPath.mockResolvedValue("outside");
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-read-file"));
    expect(await screen.findByText("Choose something inside desk's folder.")).toBeInTheDocument();
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
  });

  it("gives someone their own rules, starting from everyone's", async () => {
    api.principalAccess.mockResolvedValue(access());
    api.principalSetAccess.mockImplementation(async (_n, visitors, people) =>
      access({ visitors, people }),
    );
    wrap(<SharingPanel name="desk" />);
    fireEvent.change(await screen.findByTestId("sharing-add-person"), {
      target: { value: "visitor:local:+15550100" },
    });
    const person = await screen.findByTestId("sharing-person");
    expect(within(person).getByText("Ada")).toBeInTheDocument();
    expect(within(person).getByText("public/")).toBeInTheDocument();
    fireEvent.click(within(person).getByTestId("sharing-person-0-web"));

    fireEvent.click(screen.getByTestId("sharing-save"));
    await waitFor(() => expect(api.principalSetAccess).toHaveBeenCalled());
    const calls = api.principalSetAccess.mock.calls;
    const [, visitors, people] = calls[calls.length - 1];
    expect(visitors).toEqual(everyone);
    expect(people).toHaveLength(1);
    expect(people[0].address).toBe("visitor:local:+15550100");
    expect(people[0].rule.tools).toEqual(["Read", "Glob"]);
  });

  it("shows the runtime's refusal and keeps the change", async () => {
    api.principalAccess.mockResolvedValue(access());
    api.pickSharedPath.mockResolvedValue("contacts/");
    api.principalSetAccess.mockRejectedValue(
      new Error("the change would not be valid: `contacts/` holds each conversation's own folder"),
    );
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-read-folder"));
    fireEvent.click(await screen.findByTestId("sharing-save"));
    expect(await screen.findByTestId("sharing-save-error")).toHaveTextContent("would not be valid");
    expect(screen.getByText("contacts/")).toBeInTheDocument();
  });

  // The rules as they are once the peko changed them, asked in its chat.
  const elsewhere = () =>
    access({
      visitors: { ...everyone, tools: ["Read", "Glob"] },
      people: [{ address: "visitor:local:+15550100", display_name: "Ada", rule: everyone }],
      revision: "r2",
    });
  const web = () => screen.findByTestId("sharing-everyone-web");

  it("shows the current rules when it opens again, with nothing to save", async () => {
    api.principalAccess.mockResolvedValueOnce(access()).mockResolvedValue(elsewhere());
    // Even when the app keeps answers a while.
    const { show } = wrap(<SharingPanel name="desk" />, 60_000);
    expect(await web()).toBeChecked();
    show(null);
    show(<SharingPanel name="desk" />);
    await waitFor(() => expect(screen.getByTestId("sharing-everyone-web")).not.toBeChecked());
    expect(screen.getByTestId("sharing-person")).toBeInTheDocument();
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
    expect(screen.queryByText("Discard changes")).not.toBeInTheDocument();
  });

  it("follows the rules while it is open and nothing is edited", async () => {
    api.principalAccess.mockResolvedValueOnce(access()).mockResolvedValue(elsewhere());
    const { client } = wrap(<SharingPanel name="desk" />);
    expect(await web()).toBeChecked();
    await client.invalidateQueries();
    await waitFor(() => expect(screen.getByTestId("sharing-everyone-web")).not.toBeChecked());
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
  });

  it("does not save an edit onto rules that changed meanwhile", async () => {
    api.principalAccess.mockResolvedValueOnce(access()).mockResolvedValue(elsewhere());
    api.principalSetAccess.mockRejectedValue("[access_changed] these rules changed");
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-service-orders"));
    fireEvent.click(screen.getByTestId("sharing-save"));
    expect(await screen.findByTestId("sharing-save-error")).toHaveTextContent(
      "These rules changed after you started",
    );
    expect(api.principalSetAccess.mock.calls[0][3]).toBe("r1");
    // The edit is still there to look at, but cannot be saved.
    await waitFor(() => expect(screen.getByTestId("sharing-save")).toBeDisabled());
    expect(screen.getByTestId("sharing-everyone-service-orders")).toBeChecked();
    expect(screen.getByTestId("sharing-everyone-web")).toBeChecked();

    fireEvent.click(screen.getByText("Discard changes"));
    expect(screen.queryByTestId("sharing-save-error")).not.toBeInTheDocument();
    expect(screen.getByTestId("sharing-everyone-web")).not.toBeChecked();
    expect(screen.getByTestId("sharing-everyone-service-orders")).not.toBeChecked();

    // Made again on the current rules, it is saved with their revision.
    api.principalSetAccess.mockImplementation(async (_n, visitors, people) =>
      access({ visitors, people, revision: "r3" }),
    );
    fireEvent.click(screen.getByTestId("sharing-everyone-service-orders"));
    fireEvent.click(screen.getByTestId("sharing-save"));
    expect(await screen.findByTestId("sharing-saved")).toBeInTheDocument();
    const [, visitors, people, revision] = api.principalSetAccess.mock.calls[1];
    expect(revision).toBe("r2");
    expect(visitors.tools).not.toContain("Fetch");
    expect(people).toHaveLength(1);
  });

  it("says so as soon as the rules change under an edit", async () => {
    api.principalAccess.mockResolvedValueOnce(access()).mockResolvedValue(elsewhere());
    const { client } = wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-service-orders"));
    await client.invalidateQueries();
    expect(await screen.findByTestId("sharing-save-error")).toHaveTextContent("changed after you");
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
    expect(api.principalSetAccess).not.toHaveBeenCalled();
  });

  it("keeps the form and the edit while the engine does not answer", async () => {
    api.principalAccess.mockResolvedValueOnce(access()).mockRejectedValue(new Error("no engine"));
    api.principalSetAccess.mockRejectedValue(new Error("no engine"));
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-service-orders"));
    fireEvent.click(screen.getByTestId("sharing-save"));
    expect(await screen.findByTestId("sharing-save-error")).toHaveTextContent("no engine");
    await waitFor(() => expect(api.principalAccess).toHaveBeenCalledTimes(2));
    await new Promise((done) => setTimeout(done, 20));
    expect(screen.queryByTestId("sharing-error")).not.toBeInTheDocument();
    expect(screen.getByTestId("sharing-everyone-service-orders")).toBeChecked();
    expect(screen.getByTestId("sharing-save")).toBeEnabled();

    // Taken back by hand, the edit leaves no refusal behind.
    fireEvent.click(screen.getByTestId("sharing-everyone-service-orders"));
    await waitFor(() =>
      expect(screen.queryByTestId("sharing-save-error")).not.toBeInTheDocument(),
    );
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
  });

  it("takes no edit while a save is on its way", async () => {
    let answer: (a: PekoAccess) => void = () => {};
    api.principalAccess.mockResolvedValue(access());
    api.principalSetAccess.mockReturnValue(new Promise((done) => (answer = done)));
    wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-service-orders"));
    fireEvent.click(screen.getByTestId("sharing-save"));
    await waitFor(() => expect(api.principalSetAccess).toHaveBeenCalled());
    fireEvent.click(screen.getByTestId("sharing-everyone-web"));
    expect(screen.getByTestId("sharing-everyone-web")).toBeChecked();
    answer(access({ visitors: { ...everyone, mcp: ["orders"] }, revision: "r2" }));
    expect(await screen.findByTestId("sharing-saved")).toBeInTheDocument();
    expect(screen.getByTestId("sharing-everyone-web")).toBeChecked();
  });

  it("starts anew for another peko", async () => {
    api.principalAccess.mockImplementation(async (name: string) =>
      name === "desk" ? access() : elsewhere(),
    );
    const { show } = wrap(<SharingPanel name="desk" />);
    fireEvent.click(await screen.findByTestId("sharing-everyone-service-orders"));
    show(<SharingPanel name="shop" />);
    await waitFor(() => expect(screen.getByTestId("sharing-everyone-web")).not.toBeChecked());
    expect(screen.getByTestId("sharing-everyone-service-orders")).not.toBeChecked();
    expect(screen.getByTestId("sharing-save")).toBeDisabled();
  });

  it("names the people whose rules it does not show", async () => {
    api.principalAccess.mockResolvedValue(
      access({
        unshown: [
          { address: "user:hub:3f2a", display_name: "Bo", cleared: true },
          { address: "visitor:local:+15550100", display_name: "Ada", cleared: false },
        ],
      }),
    );
    wrap(<SharingPanel name="desk" />);
    expect(await screen.findByTestId("sharing-cleared")).toHaveTextContent(/your own access: Bo\./);
    expect(screen.getByTestId("sharing-unshown")).toHaveTextContent(/doesn't show: Ada\./);
  });

  it("explains a rules file it cannot edit", async () => {
    api.principalAccess.mockResolvedValue(access({ problem: "expected `]`" }));
    wrap(<SharingPanel name="desk" />);
    expect(await screen.findByTestId("sharing-problem")).toHaveTextContent("expected `]`");
    expect(screen.queryByTestId("sharing-save")).not.toBeInTheDocument();
  });

  it("names people by their name, else their address", () => {
    expect(personLabel({ address: "visitor:local:+15550100", display_name: "Ada" })).toBe("Ada");
    expect(personLabel({ address: "visitor:local:+15550100" })).toBe("+15550100");
    expect(personLabel({ address: "user:hub:3f2a" })).toBe("hub:3f2a");
  });
});

describe("relativeTo", () => {
  it("makes a picked path relative to the peko's folder", async () => {
    const actual = await vi.importActual<typeof import("../lib/api")>("../lib/api");
    expect(actual.relativeTo("/w/desk", "/w/desk/menu", true)).toBe("menu/");
    expect(actual.relativeTo("/w/desk/", "/w/desk/public/faq.md", false)).toBe("public/faq.md");
    expect(actual.relativeTo("C:\\w\\desk", "C:\\w\\desk\\menu", true)).toBe("menu/");
    expect(actual.relativeTo("/w/desk", "/w/desk-other/x", false)).toBe("outside");
    expect(actual.relativeTo("/w/desk", "/w/desk", true)).toBe("outside");
  });
});
