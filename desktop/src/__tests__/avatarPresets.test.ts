// The avatar presets the app offers are the pictures it ships.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import { AVATAR_PRESETS, avatarPreset, randomAvatarPreset } from "../lib/avatarPresets";

describe("avatar presets", () => {
  it("match public/avatars/garden/index.json", () => {
    const index = JSON.parse(
      readFileSync(join(__dirname, "..", "..", "public", "avatars", "garden", "index.json"), "utf8"),
    ) as { avatars: Array<{ id: string; name: string; file: string }> };
    expect(AVATAR_PRESETS.map((p) => [p.value, p.name])).toEqual(
      index.avatars.map((a) => [`garden:${a.id}`, a.name]),
    );
    for (const a of index.avatars) expect(a.file).toBe(`${a.id}.png`);
  });

  it("names a preset only for a bundled value", () => {
    expect(avatarPreset("garden:aloe")?.name).toBe("Aloe");
    expect(avatarPreset(" garden:aloe ")?.name).toBe("Aloe");
    expect(avatarPreset("garden:nope")).toBeNull();
    expect(avatarPreset("🦊")).toBeNull();
    expect(avatarPreset(null)).toBeNull();
  });

  it("picks a random preset from the set", () => {
    expect(AVATAR_PRESETS).toContain(randomAvatarPreset());
  });
});
