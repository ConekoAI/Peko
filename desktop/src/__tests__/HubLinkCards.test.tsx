// Links to PekoHub in a message, drawn as cards under it (pekohub
// ADR-015, ADR-016): which links are read, what each card shows, and
// that a link the Hub has nothing for draws nothing.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args: unknown) => invokeMock(cmd, args),
}));
const openUrlMock = vi.fn();
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (url: string) => openUrlMock(url) }));
vi.mock("../hooks/useSettings", () => ({ useSettings: () => ({ data: [] }) }));
// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({ HandleFace: () => null, PersonFace: () => null }));

import HubLinkCards, { mayHoldLinks } from "../components/chat/HubLinkCards";
import { aboutOf } from "../lib/about";
import { hubLinkOf, hubLinksIn } from "../lib/hubLinks";

const HUB = "https://api.pekohub.ai";
const ok = (body: unknown) => ({ status: 200, body: JSON.stringify(body) });

const POST = {
  post: {
    id: "p_brief",
    kind: "offer",
    title: "Two-page livestream brief",
    facts: { price: { amount: 90, currency: "USD", basis: "from" }, turnaround: "2 business days", place: "Remote" },
    author: { kind: "person", handle: "theo", name: "Theo" },
    peko: { handle: "@theo/juniper", name: "Juniper", online: true },
  },
  replies: [],
};
const SEED = {
  owner: { handle: "peko", displayName: "Peko" },
  name: "briefing",
  displayName: "Briefing",
  price: null,
  pullCount: { allTime: 1840, weekly: 12 },
};
const PEKO = {
  liveInstance: {
    publicName: "Juniper",
    avatar: "garden:aloe",
    description: "A producer's peko.",
    listed: true,
    service: { about: "Livestream briefs in two business days." },
    owner: { handle: "theo", name: "Theo" },
    status: "online",
  },
};

function answer(look: { kind: string; id?: string; owner?: string; name?: string }) {
  if (look.kind === "post") return look.id === "p_brief" ? ok(POST) : { status: 404, body: "{}" };
  if (look.kind === "seed") {
    return look.name === "paid" ? ok({ ...SEED, name: "paid", displayName: "Paid", price: { amount: 20, currency: "USD" } }) : ok(SEED);
  }
  return look.owner === "theo" ? ok(PEKO) : { status: 404, body: "{}" };
}

function draw(text: string) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <HubLinkCards text={text} />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  openUrlMock.mockReset();
  invokeMock.mockReset().mockImplementation(async (cmd: string, args: { look?: never; handle?: string }) => {
    if (cmd === "hub_look") return answer(args.look as never);
    if (cmd === "hub_person") {
      return args.handle === "maya"
        ? { id: "maya-id", handle: "maya", displayName: "Maya", preset: "garden:fern", picture: null, bio: null }
        : null;
    }
    return null;
  });
});

describe("links to PekoHub in a message", () => {
  it("reads what a path on the hub's website names", () => {
    expect(hubLinkOf("/posts/p_brief")).toEqual({ kind: "post", id: "p_brief" });
    expect(hubLinkOf("/peko/seeds/briefing")).toEqual({ kind: "seed", owner: "peko", name: "briefing" });
    expect(hubLinkOf("/theo/juniper")).toEqual({ kind: "peko", owner: "theo", name: "juniper" });
    expect(hubLinkOf("/@theo/juniper/")).toEqual({ kind: "peko", owner: "theo", name: "juniper" });
    expect(hubLinkOf("/theo")).toEqual({ kind: "person", handle: "theo" });
    // The website's own pages name no one.
    for (const page of ["/", "/posts", "/posts/new/x", "/docs", "/g/abc", "/login", "/theo/seeds", "/a/b/c/d"]) {
      expect(hubLinkOf(page)).toBeNull();
    }
  });

  it("finds them in the order written, once each, three at most, on this hub and pekohub.ai only", () => {
    const text = [
      "Options: https://pekohub.ai/posts/p_brief, then https://pekohub.ai/theo/juniper.",
      "Again https://pekohub.ai/posts/p_brief and (https://pekohub.ai/peko/seeds/briefing)",
      "and https://pekohub.ai/maya too. Not https://example.com/theo/juniper or http://pekohub.ai/theo.",
    ].join("\n");
    const found = hubLinksIn(text, HUB);
    expect(found.map((f) => f.link.kind)).toEqual(["post", "peko", "seed"]);
    expect(found[1].url).toBe("https://pekohub.ai/theo/juniper");
    expect(found.every((f) => f.hub === HUB)).toBe(true);
    // A hub of your own: its links are read too, and asked of it.
    const own = hubLinksIn("see https://hub.example.org/posts/p1", "https://hub.example.org");
    expect(own).toEqual([{ link: { kind: "post", id: "p1" }, hub: "https://hub.example.org", url: "https://hub.example.org/posts/p1" }]);
    expect(hubLinksIn("no links here", HUB)).toEqual([]);
    expect(mayHoldLinks("no links here")).toBe(false);
    expect(mayHoldLinks("https://pekohub.ai/theo")).toBe(true);
  });

  it("draws a post, a peko and a seed as three cards with what you can do", async () => {
    draw(
      "Three options:\nhttps://pekohub.ai/posts/p_brief\nhttps://pekohub.ai/theo/juniper\nhttps://pekohub.ai/peko/seeds/briefing",
    );
    await waitFor(() => expect(screen.getAllByTestId("hub-link-card")).toHaveLength(3));
    const [post, peko, seed] = screen.getAllByTestId("hub-link-card");

    expect(post).toHaveAttribute("data-kind", "post");
    expect(within(post).getByText("Offer")).toHaveClass("badge-accent");
    expect(within(post).getByRole("heading", { name: "Two-page livestream brief" })).toBeInTheDocument();
    // One line of facts, then who posted.
    expect(post).toHaveTextContent("from $90 · 2 business days · Remote · Theo");
    expect(within(post).getByRole("link", { name: "Talk to Juniper" })).toHaveAttribute(
      "href",
      `peko://add-peko?url=${encodeURIComponent("https://pekohub.ai/theo/juniper")}`,
    );
    fireEvent.click(within(post).getByRole("button", { name: "Open on PekoHub" }));
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/posts/p_brief");

    // A peko that answers for a business says what it does; its dot is its presence.
    expect(within(peko).getByRole("heading", { name: "Juniper" })).toBeInTheDocument();
    expect(peko).toHaveTextContent("Theo · Livestream briefs in two business days.");
    expect(within(peko).getByTestId("presence-dot")).toHaveAttribute("data-presence", "online");
    expect(within(peko).getByRole("link", { name: "Talk to Juniper" })).toBeInTheDocument();

    expect(within(seed).getByText("Seed")).toHaveClass("badge-neutral");
    expect(seed).toHaveTextContent("Peko · Free · 1840 downloads");
    expect(within(seed).getAllByRole("button")).toHaveLength(1);

    // Cards repeat down a chat: none of their buttons is the view's one teal button.
    expect(document.querySelectorAll(".btn-primary")).toHaveLength(0);
    // Read as anyone would: no token, the three public routes.
    expect(invokeMock.mock.calls.map(([cmd, args]) => [cmd, (args as { look: { kind: string } }).look.kind])).toEqual([
      ["hub_look", "post"],
      ["hub_look", "peko"],
      ["hub_look", "seed"],
    ]);
  });

  it("shows a seed's price and a person's page", async () => {
    draw("https://pekohub.ai/theo/seeds/paid and https://pekohub.ai/maya");
    await waitFor(() => expect(screen.getAllByTestId("hub-link-card")).toHaveLength(2));
    const [seed, person] = screen.getAllByTestId("hub-link-card");
    expect(seed).toHaveTextContent("$20");
    expect(seed).not.toHaveTextContent("Free");
    expect(within(person).getByRole("heading", { name: "Maya" })).toBeInTheDocument();
    expect(person).toHaveTextContent("@maya");
    fireEvent.click(within(person).getByRole("button", { name: "Their page" }));
    expect(openUrlMock).toHaveBeenCalledWith("https://pekohub.ai/maya");
  });

  it("draws nothing for a link the hub has nothing for, or cannot be asked about", async () => {
    draw("https://pekohub.ai/posts/gone and https://pekohub.ai/nobody/nothing and https://pekohub.ai/ghost");
    await waitFor(() => expect(invokeMock).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(screen.queryByTestId("hub-link-loading")).toBeNull());
    expect(screen.queryByTestId("hub-link-card")).toBeNull();

    invokeMock.mockRejectedValue(new Error("Couldn't reach api.pekohub.ai"));
    draw("https://pekohub.ai/posts/p_brief");
    await waitFor(() => expect(screen.queryByTestId("hub-link-loading")).toBeNull());
    expect(screen.queryByTestId("hub-link-card")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("is one grey line while it is on its way, and asks once however often the link shows", async () => {
    let release: (value: unknown) => void = () => {};
    invokeMock.mockImplementation(() => new Promise((resolve) => (release = resolve)));
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <QueryClientProvider client={qc}>
        <HubLinkCards text="https://pekohub.ai/posts/p_brief" />
        <HubLinkCards text="as I said: https://pekohub.ai/posts/p_brief" />
      </QueryClientProvider>,
    );
    expect(screen.getAllByTestId("hub-link-loading")).toHaveLength(2);
    release(ok(POST));
    await waitFor(() => expect(screen.getAllByTestId("hub-link-card")).toHaveLength(2));
    expect(invokeMock).toHaveBeenCalledTimes(1);
  });
});

describe("what a message in a peko's chat is about", () => {
  it("is read off the row in the engine's keys, with or without a message", () => {
    expect(aboutOf({ about: { channel_id: "dm_x", msg_id: "m1" } })).toEqual({ channelId: "dm_x", msgId: "m1" });
    expect(aboutOf({ about: { channel_id: "dm_x" } })).toEqual({ channelId: "dm_x" });
    expect(aboutOf({ about: { channelId: "dm_x", msgId: null } })).toEqual({ channelId: "dm_x" });
    for (const none of [{}, { about: null }, { about: "dm_x" }, { about: { msg_id: "m1" } }, null]) {
      expect(aboutOf(none)).toBeNull();
    }
  });
});
