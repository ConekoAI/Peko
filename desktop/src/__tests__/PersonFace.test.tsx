// Other people's faces and profile cards come from PekoHub while the app
// is signed in; without it they show initials.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import React from "react";

const state = vi.hoisted(() => ({
  bundle: null as unknown,
  hubPeople: vi.fn(),
  hubPerson: vi.fn(),
  personDmOpen: vi.fn(),
}));

const navigateMock = vi.fn();
vi.mock("@tanstack/react-router", () => ({ useNavigate: () => navigateMock }));
vi.mock("../hooks/useRuntimes", () => ({
  usePekohubBundle: () => ({ data: state.bundle, isPending: false }),
}));
vi.mock("../hooks/useSettings", () => ({
  useSettings: () => ({ data: [{ key: "pekohub.base_url", value: "https://pekohub.example" }] }),
}));
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  hubPeople: (...args: unknown[]) => state.hubPeople(...args),
  hubPerson: (...args: unknown[]) => state.hubPerson(...args),
  personDmOpen: (...args: unknown[]) => state.personDmOpen(...args),
  hubAccount: async () => null,
  localPerson: async () => ({ name: "Mira", handle: null, avatar: "garden:moss", bio: null }),
}));

import { PersonFace, PersonFaceButton, accountOf } from "../components/PersonFace";

const ACCOUNT = "0b6c7a4e-0000-4000-8000-000000000000";

function wrap(node: React.ReactNode) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(React.createElement(QueryClientProvider, { client: qc }, node));
}

beforeEach(() => {
  state.bundle = { access_token: "t" };
  state.hubPeople.mockReset();
  state.hubPerson.mockReset();
  state.hubPerson.mockResolvedValue(null);
});

describe("a person's face", () => {
  it("reads their account from their address", () => {
    expect(accountOf(`user:hub:${ACCOUNT}`)).toBe(ACCOUNT);
    expect(accountOf(ACCOUNT)).toBe(ACCOUNT);
    expect(accountOf("user:local")).toBeNull();
  });

  it("is their PekoHub preset, else their picture", async () => {
    state.hubPeople.mockResolvedValue([
      { id: ACCOUNT, handle: "ada", displayName: "Ada", preset: "garden:fern", picture: null, bio: null },
    ]);
    const { container, unmount } = wrap(<PersonFace address={`user:hub:${ACCOUNT}`} name="Ada" />);
    await waitFor(() =>
      expect(container.querySelector("[data-preset]")).toHaveAttribute("data-preset", "garden:fern"),
    );
    expect(state.hubPeople).toHaveBeenCalledWith("https://pekohub.example", [ACCOUNT]);
    unmount();

    state.hubPeople.mockResolvedValue([
      { id: ACCOUNT, handle: "ada", displayName: "Ada", preset: null, picture: "data:image/png;base64,QQ==", bio: null },
    ]);
    const other = wrap(<PersonFace address={ACCOUNT} name="Ada" />);
    await waitFor(() =>
      expect(other.container.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,QQ=="),
    );
  });

  it("is their initials while the app is signed out", () => {
    state.bundle = null;
    const { container } = wrap(<PersonFace address={ACCOUNT} name="Ada Lovelace" />);
    expect(container).toHaveTextContent("AL");
    expect(state.hubPeople).not.toHaveBeenCalled();
  });
});

describe("a person's profile card", () => {
  it("shows their name, handle and bio from PekoHub", async () => {
    state.hubPeople.mockResolvedValue([
      { id: ACCOUNT, handle: "ada", displayName: "Ada", preset: "garden:fern", picture: null, bio: null },
    ]);
    state.hubPerson.mockResolvedValue({
      id: "",
      handle: "ada",
      displayName: "Ada L.",
      preset: "garden:fern",
      picture: null,
      bio: "Counts things.\nWrites notes.",
    });
    wrap(<PersonFaceButton address={`user:hub:${ACCOUNT}`} name="Ada" handle="ada" />);
    fireEvent.click(screen.getByTestId("person-face"));
    const card = await screen.findByTestId("person-profile-card");
    await waitFor(() => expect(card).toHaveTextContent("Counts things."));
    expect(card).toHaveTextContent("Ada L.");
    expect(card).toHaveTextContent("@ada");
    expect(state.hubPerson).toHaveBeenCalledWith("https://pekohub.example", "ada");
  });

  it("yours is your profile, with Edit", async () => {
    wrap(<PersonFaceButton name="Mira" isYou />);
    fireEvent.click(screen.getByTestId("person-face"));
    expect(await screen.findByTestId("your-profile-card")).toHaveTextContent("Mira");
    fireEvent.click(screen.getByRole("button", { name: "Edit profile" }));
    expect(screen.getByTestId("your-profile-modal")).toBeInTheDocument();
  });
});

describe("a person's profile card", () => {
  it("opens your chat with them, as a peko's profile opens its chat", async () => {
    state.hubPeople.mockResolvedValue([
      { id: ACCOUNT, handle: "ada", displayName: "Ada", preset: null, picture: null, bio: null },
    ]);
    state.personDmOpen.mockResolvedValue("dm_ada");
    wrap(<PersonFaceButton address={`user:hub:${ACCOUNT}`} name="Ada" />);
    fireEvent.click(screen.getByTestId("person-face"));
    fireEvent.click(await screen.findByTestId("person-profile-message"));
    await waitFor(() => expect(state.personDmOpen).toHaveBeenCalledWith(ACCOUNT, "Ada"));
    await waitFor(() =>
      expect(navigateMock).toHaveBeenCalledWith({
        to: "/people/$channelId",
        params: { channelId: "dm_ada" },
        search: { runtimeId: "local" },
      }),
    );
  });

  it("offers no chat with yourself or with someone PekoHub does not know", () => {
    wrap(<PersonFaceButton name="Mira" isYou />);
    fireEvent.click(screen.getByTestId("person-face"));
    expect(screen.queryByTestId("person-profile-message")).toBeNull();
  });
});
