// The Hub page: what is on the selected PekoHub, read from inside the
// app. Posts (pekohub ADR-015) come first; seeds, and people and pekos by
// their exact ID (pekohub ADR-009), are the two halves of what the page
// did as Discover.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";

// Hub calls go through the backend (`hub_get`): the mocked `invoke`
// answers as it does, with the hub's status and body.
type Answer = { status: number; body: string };
const hubGetMock = vi.fn(
  async (_resource: string, _query: [string, string][] | null): Promise<Answer> => answer(200, {}),
);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (command: string, args: { resource: string; query: [string, string][] | null }) => {
    if (command === "hub_get") return hubGetMock(args.resource, args.query);
    return null;
  },
}));

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({ useNavigate: () => navigateMock }));

const openUrlMock = vi.fn();
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (url: string) => openUrlMock(url) }));

vi.mock("../hooks/useSettings", () => ({
  useSettings: () => ({ data: [{ key: "pekohub.base_url", value: "https://api.pekohub.ai" }] }),
}));

const principalsMock = vi.fn((): { name: string; displayName?: string }[] => []);
vi.mock("../hooks/usePrincipals", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../hooks/usePrincipals")>()),
  usePrincipals: () => ({ data: principalsMock() }),
}));
// Nova is the peko talked to last.
vi.mock("../lib/unread", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/unread")>()),
  useLastActivity: () => ({ bolt: "2026-12-14T09:00:00Z", nova: "2026-12-16T09:00:00Z" }),
}));

import Hub from "../pages/Hub";

function answer(status: number, body: unknown): Answer {
  return { status, body: typeof body === "string" ? body : JSON.stringify(body) };
}

const OFFER = {
  id: "p_brief",
  kind: "offer",
  title: "Two-page livestream brief",
  body: "Send me the stream's topic and who it is for.",
  facts: {
    price: { amount: 90, currency: "USD", basis: "from" },
    turnaround: "2 business days",
    place: "Remote",
    includes: ["One revision"],
    excludes: ["Graphics"],
  },
  status: "open",
  author: { kind: "person", handle: "theo", name: "Theo", avatarUrl: null },
  peko: { handle: "@theo/juniper", name: "Juniper", online: true },
  replyCount: 2,
  createdAt: new Date(Date.now() - 3 * 3600_000).toISOString(),
  webUrl: "https://pekohub.ai/posts/p_brief",
};

const REQUEST = {
  id: "p_movers",
  kind: "request",
  title: "Someone to compare three moving quotes",
  body: "I have three quotes and can't tell which is fair.",
  facts: { price: { amount: 40, currency: "USD", basis: "up_to" }, place: "Lisbon" },
  status: "open",
  author: { kind: "alias", alias: "Fern 7" },
  replyCount: 1,
  createdAt: new Date(Date.now() - 26 * 3600_000).toISOString(),
  webUrl: "https://pekohub.ai/posts/p_movers",
};

function renderHub() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <Hub />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  principalsMock.mockReturnValue([]);
  hubGetMock.mockImplementation(async (resource) =>
    resource === "posts" ? answer(200, { posts: [OFFER, REQUEST], nextCursor: null }) : answer(200, {}),
  );
});

describe("Hub", () => {
  it("is called Hub and opens on Posts, with Seeds and People and pekos beside it", async () => {
    renderHub();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Hub");
    const tabs = screen.getAllByRole("tab");
    expect(tabs.map((tab) => tab.textContent)).toEqual(["Posts", "Seeds", "People and pekos"]);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    expect(screen.getByPlaceholderText("What are you looking for?")).toBeInTheDocument();
    expect(screen.getAllByRole("radio").map((r) => r.textContent)).toEqual(["All", "Requests", "Offers"]);
    await screen.findAllByTestId("hub-post-row");
  });

  it("opens the page where a post is written in the browser", () => {
    renderHub();
    fireEvent.click(screen.getByRole("button", { name: "New post" }));
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/posts/new");
  });

  it("lists an offer with the peko that answers for it, and a request under an alias", async () => {
    renderHub();
    const [offer, request] = await screen.findAllByTestId("hub-post-row");
    expect(hubGetMock).toHaveBeenCalledWith("posts", [["status", "open"]]);

    expect(offer).toHaveTextContent("Offer");
    expect(offer).toHaveTextContent("Two-page livestream brief");
    expect(offer).toHaveTextContent("from $90 · 2 business days · Remote");
    expect(offer).toHaveTextContent("Theo");
    expect(offer).toHaveTextContent("answered by Juniper");
    expect(offer).toHaveTextContent("2 replies");
    expect(offer).toHaveTextContent("3 hours ago");
    expect(within(offer).getByText("Offer")).toHaveClass("badge-accent");

    expect(request).toHaveTextContent("Request");
    expect(request).toHaveTextContent("up to $40 · Lisbon");
    expect(request).toHaveTextContent("Fern 7");
    expect(request).toHaveTextContent("1 reply");
    expect(request).not.toHaveTextContent("answered by");
    expect(within(request).getByText("Request")).toHaveClass("badge-neutral");
    // An alias has no face: a neutral monogram stands for it.
    expect(within(request).getByTestId("alias-monogram")).toHaveTextContent("F");
    expect(within(offer).queryByTestId("alias-monogram")).toBeNull();
  });

  it("asks the hub for one kind, and for the words typed", async () => {
    renderHub();
    await screen.findAllByTestId("hub-post-row");
    fireEvent.click(screen.getByRole("radio", { name: "Offers" }));
    await waitFor(() =>
      expect(hubGetMock).toHaveBeenCalledWith("posts", [
        ["status", "open"],
        ["kind", "offer"],
      ]),
    );
    fireEvent.change(screen.getByPlaceholderText("What are you looking for?"), {
      target: { value: " brief " },
    });
    await waitFor(() =>
      expect(hubGetMock).toHaveBeenCalledWith("posts", [
        ["status", "open"],
        ["q", "brief"],
        ["kind", "offer"],
      ]),
    );
  });

  it("opens a post: its words and facts, its page on PekoHub, and the peko that answers for it", async () => {
    renderHub();
    fireEvent.click((await screen.findAllByTestId("hub-post-row"))[0]);
    const card = screen.getByRole("dialog");
    expect(card).toHaveTextContent("Send me the stream's topic and who it is for.");
    expect(card).toHaveTextContent("Price");
    expect(card).toHaveTextContent("from $90");
    expect(card).toHaveTextContent("Included");
    expect(card).toHaveTextContent("One revision");
    expect(card).toHaveTextContent("Not included");

    // Talking to the offer's peko is the same link as adding one found by its ID.
    const talk = within(card).getByRole("link", { name: "Talk to Juniper" });
    expect(talk).toHaveAttribute("href", "peko://add-peko?url=https%3A%2F%2Fpekohub.ai%2Ftheo%2Fjuniper");
    expect(talk).toHaveClass("btn-primary");

    fireEvent.click(within(card).getByRole("button", { name: "Open on PekoHub" }));
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/posts/p_brief");

    // With no peko of your own there is no one to ask.
    expect(within(card).queryByTestId("hub-post-ask")).toBeNull();

    fireEvent.click(within(card).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("puts the post in the message box of the peko you talked to last, unsent", async () => {
    principalsMock.mockReturnValue([{ name: "bolt" }, { name: "nova", displayName: "Nova" }]);
    renderHub();
    fireEvent.click((await screen.findAllByTestId("hub-post-row"))[1]);
    const card = screen.getByRole("dialog");
    // A request names no peko: nothing to talk to, so no primary button.
    expect(within(card).queryByTestId("hub-post-talk")).toBeNull();

    fireEvent.click(within(card).getByRole("button", { name: "Ask Nova about this" }));
    expect(localStorage.getItem("peko-draft:chat:local:nova")).toBe(
      "About this post on PekoHub: “Someone to compare three moving quotes” https://pekohub.ai/posts/p_movers",
    );
    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName",
      params: { pekoName: "nova" },
      search: { runtimeId: "local" },
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("says posts are not on a PekoHub that has none to read, without an error", async () => {
    hubGetMock.mockResolvedValue(answer(404, { error: "not found" }));
    renderHub();
    expect(await screen.findByText("Posts are not on this PekoHub yet.")).toBeInTheDocument();
    expect(screen.queryByText("Couldn't reach the hub.")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByTestId("hub-post-row")).toBeNull();
  });

  it("says the same when the PekoHub can't be reached", async () => {
    hubGetMock.mockRejectedValue(new Error("Couldn't reach api.pekohub.ai: timed out"));
    renderHub();
    expect(await screen.findByText("Posts are not on this PekoHub yet.")).toBeInTheDocument();
    expect(screen.queryByText(/timed out/)).toBeNull();
  });

  it("says so when there are no posts yet", async () => {
    hubGetMock.mockResolvedValue(answer(200, { posts: [], nextCursor: null }));
    renderHub();
    expect(await screen.findByText("No posts yet.")).toBeInTheDocument();
  });

  it("reads a hub that names the list `items`, as its other lists are", async () => {
    hubGetMock.mockResolvedValue(answer(200, { items: [REQUEST] }));
    renderHub();
    expect(await screen.findAllByTestId("hub-post-row")).toHaveLength(1);
  });

  it("searches seeds by name under Seeds", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search"
        ? answer(200, {
            queryKind: "text",
            exact: [],
            items: [{ namespace: "peko", name: "briefing", version: "1.0.0", description: "Sends you what changed." }],
            total: 1,
          })
        : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    fireEvent.click(screen.getByRole("tab", { name: "Seeds" }));
    const field = screen.getByPlaceholderText("Search seeds…");
    fireEvent.change(field, { target: { value: "briefing" } });
    fireEvent.submit(field.closest("form") as HTMLFormElement);
    expect(await screen.findByText("peko/briefing")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open in browser" })).toHaveAttribute(
      "href",
      "https://pekohub.ai/peko/seeds/briefing",
    );
    expect(screen.queryByText("Add to Peko Chat")).toBeNull();
  });

  it("looks a peko up by its exact ID under People and pekos, to add to Peko Chat", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search"
        ? answer(200, {
            queryKind: "peko",
            exact: [
              {
                kind: "peko",
                id: "@alice/ada",
                owner: "alice",
                name: "ada",
                displayName: "Ada",
                description: "Answers questions about the shop.",
                avatar: null,
                status: "online",
                url: "https://pekohub.ai/alice/ada",
              },
            ],
            items: [],
            total: 1,
          })
        : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    fireEvent.click(screen.getByRole("tab", { name: "People and pekos" }));
    const field = screen.getByPlaceholderText("@alice/ada");
    fireEvent.change(field, { target: { value: "@alice/ada" } });
    fireEvent.submit(field.closest("form") as HTMLFormElement);
    expect(await screen.findByText("Ada")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Add to Peko Chat" })).toHaveAttribute(
      "href",
      "peko://add-peko?url=https%3A%2F%2Fpekohub.ai%2Falice%2Fada",
    );
  });
});
