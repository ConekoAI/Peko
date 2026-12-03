// Your profile: saved on PekoHub while signed in, on this computer
// otherwise; carried to PekoHub on signing in where PekoHub has nothing.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook } from "@testing-library/react";
import React from "react";

const api = vi.hoisted(() => ({
  setPersonName: vi.fn(),
  setPersonProfile: vi.fn(),
  setPersonPicture: vi.fn(),
  hubAccountBioSet: vi.fn(),
  hubAccountAvatarSet: vi.fn(),
  hubAccountAvatarReset: vi.fn(),
  hubAccountAvatarPreset: vi.fn(),
  avatarGet: vi.fn(),
}));
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  ...Object.fromEntries(
    Object.entries(api).map(([name, fn]) => [name, (...args: unknown[]) => fn(...args)]),
  ),
}));

import { carryProfileToHub, useSaveYourProfile, type YourProfile } from "../hooks/useYourProfile";

const HUB = "https://pekohub.example";

function profile(onHub: boolean): YourProfile {
  return {
    onHub,
    hub: HUB,
    name: "Mira",
    handle: onHub ? "mira" : null,
    avatar: "garden:moss",
    picture: null,
    bio: null,
    signInPicture: false,
    avatarChosen: true,
  };
}

function useSave() {
  const qc = new QueryClient();
  const wrapper = ({ children }: { children: React.ReactNode }) =>
    React.createElement(QueryClientProvider, { client: qc }, children);
  return renderHook(() => useSaveYourProfile(), { wrapper }).result.current;
}

beforeEach(() => {
  for (const fn of Object.values(api)) {
    fn.mockReset();
    fn.mockResolvedValue(undefined);
  }
});

describe("saving your profile", () => {
  it("signed out, it stays on this computer", async () => {
    const save = useSave();
    await save(profile(false), { name: "Mi", bio: "Hi", avatar: "garden:fern" });
    expect(api.setPersonName).toHaveBeenCalledWith("Mi");
    expect(api.setPersonProfile).toHaveBeenCalledWith({ bio: "Hi", avatar: "garden:fern" });
    expect(api.hubAccountBioSet).not.toHaveBeenCalled();
    expect(api.hubAccountAvatarPreset).not.toHaveBeenCalled();

    await save(profile(false), { image: "AAAA" });
    expect(api.setPersonPicture).toHaveBeenCalledWith("AAAA");
    expect(api.setPersonProfile).toHaveBeenCalledTimes(1);
  });

  it("signed in, it goes to PekoHub (the name through this computer)", async () => {
    const save = useSave();
    await save(profile(true), { name: "Mi", bio: "", avatar: "garden:fern" });
    expect(api.setPersonName).toHaveBeenCalledWith("Mi");
    expect(api.hubAccountBioSet).toHaveBeenCalledWith(HUB, "");
    expect(api.hubAccountAvatarPreset).toHaveBeenCalledWith(HUB, "garden:fern");
    expect(api.setPersonProfile).not.toHaveBeenCalled();

    await save(profile(true), { avatar: "" });
    expect(api.hubAccountAvatarReset).toHaveBeenCalledWith(HUB);
    await save(profile(true), { image: "AAAA" });
    expect(api.hubAccountAvatarSet).toHaveBeenCalledWith(HUB, "AAAA");
    expect(api.setPersonPicture).not.toHaveBeenCalled();
  });
});

describe("signing in", () => {
  const account = { handle: "mira", displayName: "Mira", avatar: "data:x", avatarUploaded: false };

  it("carries a chosen preset and a bio to a PekoHub profile that has neither", async () => {
    await carryProfileToHub(
      HUB,
      { name: "Mira", handle: null, avatar: "garden:fern", avatarChosen: true, bio: "Hi" },
      { ...account, preset: null, bio: null },
    );
    expect(api.hubAccountAvatarPreset).toHaveBeenCalledWith(HUB, "garden:fern");
    expect(api.hubAccountBioSet).toHaveBeenCalledWith(HUB, "Hi");
  });

  it("carries your own picture from this computer", async () => {
    api.avatarGet.mockResolvedValue("data:image/png;base64,QUJD");
    const own = `img:${"a".repeat(26)}`;
    await carryProfileToHub(
      HUB,
      { name: "Mira", handle: null, avatar: own, avatarChosen: true, bio: null },
      { ...account, preset: null, bio: null },
    );
    expect(api.avatarGet).toHaveBeenCalledWith("a".repeat(26));
    expect(api.hubAccountAvatarSet).toHaveBeenCalledWith(HUB, "QUJD");
  });

  it("keeps PekoHub's, and never sends the preset picked at random", async () => {
    await carryProfileToHub(
      HUB,
      { name: "Mira", handle: null, avatar: "garden:fern", avatarChosen: true, bio: "Hi" },
      { ...account, preset: "garden:moss", bio: "Theirs" },
    );
    await carryProfileToHub(
      HUB,
      { name: "Mira", handle: null, avatar: "garden:fern", avatarChosen: true, bio: null },
      { ...account, avatarUploaded: true, preset: null, bio: null },
    );
    await carryProfileToHub(
      HUB,
      { name: "Mira", handle: null, avatar: "garden:fern", avatarChosen: false, bio: null },
      { ...account, preset: null, bio: null },
    );
    expect(api.hubAccountAvatarPreset).not.toHaveBeenCalled();
    expect(api.hubAccountAvatarSet).not.toHaveBeenCalled();
    expect(api.hubAccountBioSet).not.toHaveBeenCalled();
  });
});
