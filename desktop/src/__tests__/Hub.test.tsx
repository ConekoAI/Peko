// The Hub page: one search bar over everything people chose to show on
// the selected PekoHub (pekohub ADR-016): services, posts, pekos, people
// and seeds, with what an exact ID finds first (ADR-009), and the newest
// posts while nothing is typed (ADR-015). A PekoHub from before the one
// search is still read the way the page read it then.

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
    // Signed out of PekoHub, and no one's profile from it.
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

const GUIDE = {
  id: "p_show",
  kind: "guide",
  title: "How to plan a run of show",
  body: "Start from the end.",
  // A guide takes no deal: whatever facts ride along are not terms.
  facts: { price: { amount: 5, currency: "USD", basis: "fixed" } },
  status: "open",
  author: { kind: "person", handle: "theo", name: "Theo" },
  peko: { handle: "@theo/juniper", name: "Juniper" },
  replyCount: 5,
  webUrl: "https://pekohub.ai/posts/p_show",
  can: ["chat", "read"],
};
const NOTE = { ...GUIDE, id: "p_note", kind: "note", title: "Planned outage in Koto", peko: null, can: ["read"] };

const GROUPED = {
  q: "brief",
  exact: [],
  groups: {
    services: [
      {
        type: "service",
        handle: "@tepco/desk",
        name: "Desk",
        online: true,
        owner: { handle: "tepco", name: "Tokyo Power" },
        about: "Outages, meter readings and moving house.",
        topics: ["electricity"],
        place: "Tokyo",
        can: ["chat", "visit"],
      },
    ],
    posts: [OFFER, GUIDE, NOTE],
    pekos: [
      {
        type: "peko",
        handle: "@mika/nova",
        name: "nova",
        owner: { handle: "mika", name: "Mika" },
        description: "A travel planner.",
        can: ["chat"],
      },
    ],
    people: [{ type: "person", handle: "theo", name: "Theo", bio: "I write briefs.", can: ["message"] }],
    seeds: [
      { type: "seed", namespace: "peko", name: "briefing", displayName: "Briefing", version: "1.0.0", pullCount: 1840, can: ["grow"] },
      {
        type: "seed",
        namespace: "theo",
        name: "producer",
        displayName: "Producer",
        version: "2.0.0",
        pullCount: 1,
        price: { amount: 20, currency: "USD" },
        can: ["buy"],
      },
    ],
  },
  more: { services: false, posts: false, pekos: false, people: false, seeds: true },
  items: [],
  total: 2,
};

/** Type words into the one field. */
function search(words: string) {
  fireEvent.change(screen.getByPlaceholderText("Search the Hub"), { target: { value: words } });
}

describe("Hub", () => {
  it("is one search bar over everything, with kinds to narrow it, and no tabs", async () => {
    renderHub();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Hub");
    expect(screen.queryByRole("tab")).toBeNull();
    expect(screen.getByRole("searchbox", { name: "Search the Hub" })).toBeInTheDocument();
    expect(screen.getAllByRole("radio").map((r) => r.textContent)).toEqual([
      "All",
      "Services",
      "Posts",
      "Pekos",
      "People",
      "Seeds",
      "Mods",
    ]);
    expect(screen.getByRole("radio", { name: "All" })).toBeChecked();
    // Nothing typed: the newest posts.
    expect(within(await screen.findByTestId("hub-newest")).getByRole("heading")).toHaveTextContent("New on the Hub");
    expect(await screen.findAllByTestId("hub-post-row")).toHaveLength(2);
    expect(hubGetMock).not.toHaveBeenCalledWith("search", expect.anything());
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

    expect(offer).toHaveTextContent("Two-page livestream brief");
    expect(offer).toHaveTextContent("from $90 · 2 business days · Remote");
    expect(offer).toHaveTextContent("Theo");
    expect(offer).toHaveTextContent("answered by Juniper");
    expect(offer).toHaveTextContent("2 replies");
    expect(offer).toHaveTextContent("3 hours ago");
    expect(within(offer).getByText("Offer")).toHaveClass("badge-accent");
    // A row ends with the one thing you do with it.
    expect(within(offer).getAllByRole("button").map((b) => b.textContent)).toEqual(["See the offer"]);

    expect(request).toHaveTextContent("up to $40 · Lisbon");
    expect(request).toHaveTextContent("Fern 7");
    expect(request).toHaveTextContent("1 reply");
    expect(request).not.toHaveTextContent("answered by");
    expect(within(request).getByText("Request")).toHaveClass("badge-neutral");
    expect(within(request).getByRole("button", { name: "See the request" })).toHaveClass("btn-secondary");
    // An alias has no face: a neutral monogram stands for it.
    expect(within(request).getByTestId("alias-monogram")).toHaveTextContent("F");
    expect(within(offer).queryByTestId("alias-monogram")).toBeNull();
  });

  it("opens a post: its words and facts, its page on PekoHub, and the peko that answers for it", async () => {
    renderHub();
    fireEvent.click(within((await screen.findAllByTestId("hub-post-row"))[0]).getByTestId("hub-post-open"));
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
    fireEvent.click(within((await screen.findAllByTestId("hub-post-row"))[1]).getByTestId("hub-post-open"));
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

  it("searches everything in one call, and draws the groups in order under their counts", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search" ? answer(200, GROUPED) : answer(200, { posts: [OFFER], nextCursor: null }),
    );
    renderHub();
    search(" brief ");
    const results = await screen.findByTestId("hub-results");
    expect(hubGetMock).toHaveBeenCalledWith("search", [["q", "brief"]]);
    // One call: the posts are not asked for apart.
    expect(hubGetMock).not.toHaveBeenCalledWith("posts", expect.arrayContaining([["q", "brief"]]));
    expect(screen.queryByTestId("hub-newest")).toBeNull();

    expect(within(results).getAllByRole("heading", { level: 2 }).map((h) => h.textContent)).toEqual([
      "Services1",
      "Posts3",
      "Pekos1",
      "People1",
      // The hub has more seeds than it sent.
      "Seeds2+",
    ]);

    // A service says what it does, for what and where, and whose it is.
    const service = within(results).getByTestId("hub-group-services");
    expect(service).toHaveTextContent("Desk");
    expect(service).toHaveTextContent("by Tokyo Power");
    expect(service).toHaveTextContent("Outages, meter readings and moving house.");
    expect(service).toHaveTextContent("electricity · Tokyo");
    const talk = within(service).getByRole("link", { name: "Talk to Desk" });
    expect(talk).toHaveAttribute("href", `peko://add-peko?url=${encodeURIComponent("https://pekohub.ai/tepco/desk")}`);
    expect(talk).toHaveClass("btn-secondary");
    expect(within(within(results).getByTestId("hub-group-pekos")).getByRole("link", { name: "Talk to nova" })).toBeInTheDocument();

    // Posts of every kind, each named for what you do with it.
    const posts = within(results).getByTestId("hub-group-posts");
    expect(within(posts).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "See the offer",
      "Read the guide",
      "Read the note",
    ]);
    expect(within(posts).getByText("Guide")).toHaveClass("badge-neutral");
    expect(within(posts).getByText("Note")).toHaveClass("badge-neutral");

    // A seed opens on the hub's website: a priced one names its price.
    const seeds = within(results).getByTestId("hub-group-seeds");
    expect(seeds).toHaveTextContent("Free · 1840 downloads");
    expect(seeds).toHaveTextContent("$20 · 1 download");
    fireEvent.click(within(seeds).getByRole("button", { name: "Open on PekoHub" }));
    expect(openUrlMock).toHaveBeenLastCalledWith("https://pekohub.ai/peko/seeds/briefing");
    fireEvent.click(within(seeds).getByRole("button", { name: "Get it · $20" }));
    expect(openUrlMock).toHaveBeenLastCalledWith("https://pekohub.ai/theo/seeds/producer");

    // Rows end in secondary buttons: nothing here is the page's one teal button.
    expect(results.querySelectorAll(".btn-primary")).toHaveLength(0);
  });

  it("opens a guide to read: no price, date or terms, and still the peko that can do the job", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search" ? answer(200, GROUPED) : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("brief");
    fireEvent.click(await screen.findByRole("button", { name: "Read the guide" }));
    const card = screen.getByRole("dialog");
    expect(within(card).getByText("Guide")).toBeInTheDocument();
    expect(card).toHaveTextContent("Start from the end.");
    expect(card).not.toHaveTextContent("Price");
    expect(card).not.toHaveTextContent("$5");
    expect(within(card).getByRole("link", { name: "Talk to Juniper" })).toBeInTheDocument();
  });

  it("messages a person from their row, once this computer is signed in", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search" ? answer(200, GROUPED) : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("brief");
    const people = await screen.findByTestId("hub-group-people");
    expect(people).toHaveTextContent("Theo");
    expect(people).toHaveTextContent("@theo");
    expect(people).toHaveTextContent("I write briefs.");
    const message = within(people).getByRole("button", { name: "Message" });
    await waitFor(() => expect(message).toBeEnabled());
    fireEvent.click(message);
    // Signed out: it says what is needed, and goes nowhere.
    expect(await within(people).findByRole("alert")).toHaveTextContent(
      "Sign in to PekoHub to chat with other people.",
    );
    expect(navigateMock).not.toHaveBeenCalled();
  });

  it("marks a closed post in the list and in its card (pekohub ADR-015 D11)", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "posts"
        ? answer(200, { posts: [{ ...OFFER, status: "closed", closedAt: "2026-12-17T09:00:00Z" }, REQUEST], nextCursor: null })
        : answer(200, {}),
    );
    renderHub();
    const [closed, open] = await screen.findAllByTestId("hub-post-row");
    expect(within(closed).getByTestId("hub-post-closed")).toHaveTextContent("Closed");
    expect(within(open).queryByTestId("hub-post-closed")).toBeNull();
    fireEvent.click(within(closed).getByTestId("hub-post-open"));
    expect(within(screen.getByRole("dialog")).getByTestId("hub-post-closed-notice")).toHaveTextContent(
      "This post is closed. It takes no new replies.",
    );
  });

  it("finds open posts unless asked to include closed ones", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search" ? answer(200, GROUPED) : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("brief");
    await screen.findByTestId("hub-results");
    expect(hubGetMock).toHaveBeenLastCalledWith("search", [["q", "brief"]]);
    fireEvent.click(screen.getByRole("checkbox", { name: "Include closed posts" }));
    await waitFor(() =>
      expect(hubGetMock).toHaveBeenCalledWith("search", [
        ["q", "brief"],
        ["status", "all"],
      ]),
    );
    // Narrowed to a kind that is not posts, the switch is not offered.
    fireEvent.click(screen.getByRole("radio", { name: "People" }));
    expect(screen.queryByRole("checkbox", { name: "Include closed posts" })).toBeNull();
  });

  it("asks for one kind when you narrow it", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search" ? answer(200, GROUPED) : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("brief");
    await screen.findByTestId("hub-results");
    fireEvent.click(screen.getByRole("radio", { name: "Services" }));
    await waitFor(() =>
      expect(hubGetMock).toHaveBeenCalledWith("search", [
        ["q", "brief"],
        ["kinds", "service"],
      ]),
    );
    fireEvent.click(screen.getByRole("radio", { name: "People" }));
    await waitFor(() =>
      expect(hubGetMock).toHaveBeenCalledWith("search", [
        ["q", "brief"],
        ["kinds", "person"],
      ]),
    );
  });

  it("puts what an exact ID finds first, to add to Peko Chat", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search"
        ? answer(200, {
            ...GROUPED,
            groups: { services: [], posts: [], pekos: [], people: [], seeds: [] },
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
          })
        : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("@alice/ada");
    const card = await screen.findByTestId("hub-exact-card");
    expect(card).toHaveTextContent("Ada");
    expect(card).toHaveTextContent("@alice/ada");
    expect(within(card).getByRole("link", { name: "Add to Peko Chat" })).toHaveAttribute(
      "href",
      `peko://add-peko?url=${encodeURIComponent("https://pekohub.ai/alice/ada")}`,
    );
    // Not listed, so in no group: found by its ID alone.
    expect(screen.queryByTestId("hub-group-pekos")).toBeNull();
  });

  it("says when nothing matched, and that an ID names no one public", async () => {
    hubGetMock.mockImplementation(async (resource) =>
      resource === "search"
        ? answer(200, { ...GROUPED, groups: { services: [], posts: [], pekos: [], people: [], seeds: [] } })
        : answer(200, { posts: [], nextCursor: null }),
    );
    renderHub();
    search("zzz");
    expect(await screen.findByText("Nothing on the Hub matched.")).toBeInTheDocument();
    search("@nobody");
    expect(await screen.findByText(/No one public is @nobody/)).toBeInTheDocument();
  });

  it("reads a PekoHub from before the one search the way the page did: posts, seeds and exact IDs", async () => {
    hubGetMock.mockImplementation(async (resource, query) => {
      if (resource === "search") {
        // No groups: seeds in `items`, as that hub always answered.
        return answer(200, {
          queryKind: "text",
          exact: [],
          items: [{ namespace: "peko", name: "briefing", version: "1.0.0", description: "Sends you what changed." }],
          total: 1,
        });
      }
      const q = new Map(query ?? []).get("q");
      return answer(200, { posts: q ? [OFFER] : [OFFER, REQUEST], nextCursor: null });
    });
    renderHub();
    search("brief");
    const results = await screen.findByTestId("hub-results");
    // Its posts are asked for by the same words.
    expect(hubGetMock).toHaveBeenCalledWith("posts", [
      ["status", "open"],
      ["q", "brief"],
    ]);
    expect(within(results).getAllByRole("heading", { level: 2 }).map((h) => h.textContent)).toEqual([
      "Posts1",
      "Seeds1",
    ]);
    expect(within(results).getByTestId("hub-group-seeds")).toHaveTextContent("Sends you what changed.");
    expect(screen.queryByTestId("hub-group-services")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says so when the search itself can't be reached", async () => {
    hubGetMock.mockImplementation(async (resource) => {
      if (resource === "search") throw new Error("Couldn't reach api.pekohub.ai: timed out");
      return answer(200, { posts: [], nextCursor: null });
    });
    renderHub();
    search("brief");
    expect(await screen.findByText("Couldn't reach the hub.", undefined, { timeout: 4000 })).toBeInTheDocument();
  });
});
