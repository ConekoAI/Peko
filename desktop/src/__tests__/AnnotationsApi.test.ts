// What the window hands the app's backend for notes, sitting in and
// "about" (runtime ADR-155). The backend sends the engine exactly these
// fields, so a renamed key here would be a request the engine refuses.

import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {
    onmessage: ((message: unknown) => void) | null = null;
  },
}));

import { invoke } from "@tauri-apps/api/core";
import {
  channelAnnotate,
  channelAnnotationRemove,
  channelAnnotations,
  channelSitIn,
  channelSitInSet,
  principalSendStream,
} from "../lib/api";

const mockedInvoke = vi.mocked(invoke);

describe("notes and sitting in: wire shape", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    mockedInvoke.mockResolvedValue({});
  });

  it("reads a conversation's notes by its channel", async () => {
    await channelAnnotations("dm_x");
    expect(mockedInvoke).toHaveBeenCalledWith("channel_annotations", { channelId: "dm_x" });
  });

  it("writes your own note with no label, and removes any note by its id", async () => {
    await channelAnnotate("dm_x", "msg_1", "Ask Jun about Friday");
    expect(mockedInvoke).toHaveBeenLastCalledWith("channel_annotate", {
      channelId: "dm_x",
      on: "msg_1",
      label: null,
      text: "Ask Jun about Friday",
      remove: false,
      id: null,
    });
    await channelAnnotationRemove("dm_x", "ann_1");
    expect(mockedInvoke).toHaveBeenLastCalledWith("channel_annotate", {
      channelId: "dm_x",
      on: null,
      label: null,
      text: null,
      remove: true,
      id: "ann_1",
    });
  });

  it("starts, changes and stops a peko sitting in", async () => {
    await channelSitIn("dm_x");
    expect(mockedInvoke).toHaveBeenLastCalledWith("channel_sit_in", { channelId: "dm_x" });
    await channelSitInSet("dm_x", { principal: "ada", on: "others", brief: "Translate." });
    expect(mockedInvoke).toHaveBeenLastCalledWith("channel_sit_in_set", {
      channelId: "dm_x",
      principal: "ada",
      on: "others",
      brief: "Translate.",
    });
    // Stopping names no peko and leaves your words as they are.
    await channelSitInSet("dm_x", { on: "off" });
    expect(mockedInvoke).toHaveBeenLastCalledWith("channel_sit_in_set", {
      channelId: "dm_x",
      principal: null,
      on: "off",
      brief: null,
    });
  });

  it("carries the message a message to a peko is about, and none otherwise", async () => {
    await principalSendStream("ada", "Translate this", 7, () => {}, "local", undefined, [], undefined, null, {
      channelId: "dm_x",
      msgId: "msg_1",
    });
    expect(mockedInvoke).toHaveBeenLastCalledWith(
      "principal_send_stream",
      expect.objectContaining({
        name: "ada",
        message: "Translate this",
        replyTo: null,
        about: { channelId: "dm_x", msgId: "msg_1" },
      }),
    );
    // About a whole chat: no message is named.
    await principalSendStream("ada", "Summarise", 9, () => {}, "local", undefined, [], undefined, null, {
      channelId: "dm_x",
    });
    expect(mockedInvoke).toHaveBeenLastCalledWith(
      "principal_send_stream",
      expect.objectContaining({ about: { channelId: "dm_x" } }),
    );
    await principalSendStream("ada", "hello", 8, () => {});
    expect(mockedInvoke).toHaveBeenLastCalledWith(
      "principal_send_stream",
      expect.objectContaining({ about: null }),
    );
  });
});
