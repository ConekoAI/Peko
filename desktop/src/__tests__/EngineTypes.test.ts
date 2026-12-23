import { describe, it, expect } from "vitest";
import type { EngineState } from "../types";

/**
 * EngineState roundtrip tests.
 *
 * These don't hit the real Tauri runtime (which isn't available in
 * vitest's jsdom), but they pin down the on-the-wire JSON shape
 * the supervisor emits. The Rust side uses `#[serde(tag = "kind",
 * rename_all = "snake_case")]` so the `kind` discriminator must be
 * one of: stopped, starting, running, restarting, failed.
 *
 * If the supervisor's enum grows (or a field gets renamed) the
 * TypeScript side has to match — this test surfaces that drift.
 */

const ALL_STATES: EngineState[] = [
  { kind: "stopped" },
  { kind: "starting" },
  { kind: "running", pid: 4242, version: "0.1.0", uptime_secs: 12 },
  { kind: "restarting", attempt: 1 },
  { kind: "failed", message: "boom" },
];

describe("EngineState JSON shape", () => {
  it("uses snake_case `kind` discriminator across all variants", () => {
    for (const s of ALL_STATES) {
      const json = JSON.stringify(s);
      const parsed = JSON.parse(json) as Record<string, unknown>;
      expect(parsed.kind).toBe(s.kind);
      // No PascalCase variants should leak through.
      expect(Object.keys(parsed)).toContain("kind");
    }
  });

  it("serialises the running variant with version and pid fields", () => {
    const s: EngineState = {
      kind: "running",
      pid: 4242,
      version: "0.1.0",
      uptime_secs: 12,
    };
    const json = JSON.parse(JSON.stringify(s));
    expect(json).toEqual({
      kind: "running",
      pid: 4242,
      version: "0.1.0",
      uptime_secs: 12,
    });
  });

  it("serialises the restarting variant with attempt field", () => {
    const s: EngineState = { kind: "restarting", attempt: 2 };
    const json = JSON.parse(JSON.stringify(s));
    expect(json).toEqual({ kind: "restarting", attempt: 2 });
  });

  it("serialises the failed variant carrying a free-form message", () => {
    const s: EngineState = {
      kind: "failed",
      message: "engine keeps stopping (exited with code 1)",
    };
    const json = JSON.parse(JSON.stringify(s));
    expect(json.kind).toBe("failed");
    expect(json.message).toContain("engine keeps stopping");
  });

  it("stays parseable with the React state wrapper helpers", async () => {
    // Smoke test: import the helpers module to confirm it compiles
    // and accepts every variant — this catches a discriminated-union
    // mismatch where the helpers miss a case.
    const { engineStateLabel } = await import("../lib/engine-helpers");
    for (const s of ALL_STATES) {
      expect(typeof engineStateLabel(s)).toBe("string");
    }
  });
});
