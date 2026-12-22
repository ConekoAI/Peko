import { describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const api = vi.hoisted(() => ({
  attachmentPreview: vi.fn(),
  attachmentPendingPreview: vi.fn(),
  attachmentOpen: vi.fn(),
  soundConvert: vi.fn(),
  videoOpen: vi.fn(),
  videoPlace: vi.fn(async () => {}),
  videoClose: vi.fn(async () => {}),
}));
vi.mock("../hooks/useRemotePrincipals", () => ({
  useRemotePrincipals: () => ({ data: [] }),
  useRemotePeko: (_runtimeId: string, name: string) => ({
    record: undefined,
    status: { data: undefined },
    identity: { name, avatar: null, initials: name.slice(0, 1).toUpperCase(), accent: "emerald" },
    description: null,
  }),
}));

vi.mock("../lib/api", () => api);
// Scheduled messages have tests of their own (composerExtras.test.tsx).
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
const events = vi.hoisted(() => ({ escape: null as null | ((e: { payload: number }) => void) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (_name: string, heard: (e: { payload: number }) => void) => {
    events.escape = heard;
    return () => {};
  },
}));
vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string, protocol = "asset") => `${protocol}://localhost${path}`,
}));

import {
  MessageAttachments,
  PendingAttachments,
  attachmentKind,
  baseName,
  formatSize,
} from "../components/chat/Attachments";
import Composer from "../components/chat/Composer";
import { chatLogMessagesToChatItems } from "../pages/Chat";
import { inputsOf, withInputs } from "../lib/model-spec";

function wrap(node: React.ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>);
}

describe("attachments", () => {
  it("tells kinds by MIME type, else by extension", () => {
    expect(attachmentKind("a.bin", "image/png")).toBe("image");
    expect(attachmentKind("a.bin", "image/svg+xml")).toBe("image");
    expect(attachmentKind("/x/chart.svg")).toBe("image");
    expect(attachmentKind("a.bin", "audio/wav")).toBe("audio");
    expect(attachmentKind("a.bin", "video/mp4")).toBe("video");
    expect(attachmentKind("/x/clip.MOV")).toBe("video");
    expect(attachmentKind("/x/notes.md")).toBe("text");
    expect(attachmentKind("/x/blob")).toBe("file");
    expect(baseName("/Users/me/Desktop/photo one.png")).toBe("photo one.png");
    expect(formatSize(1_258_291)).toBe("1.2 MB");
  });

  it("lists files for the next message and removes one", () => {
    api.attachmentPendingPreview.mockReset().mockRejectedValue(new Error("not an image"));
    const onRemove = vi.fn();
    render(<PendingAttachments paths={["/a/photo.png", "/a/voice.wav"]} onRemove={onRemove} />);
    expect(screen.getByText("photo.png")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Remove voice.wav" }));
    expect(onRemove).toHaveBeenCalledWith("/a/voice.wav");
  });

  it("shows a thumbnail of each image about to be sent, still removable", async () => {
    api.attachmentPendingPreview
      .mockReset()
      .mockImplementation(async (path: string) => `data:image/png;base64,${path.includes("one") ? "ONE" : "TWO"}`);
    const onRemove = vi.fn();
    render(
      <PendingAttachments
        paths={["/tmp/peko-pasted/one/pasted.png", "/tmp/peko-pasted/two/pasted.png", "/a/notes.md"]}
        onRemove={onRemove}
      />,
    );
    const thumbs = await screen.findAllByRole("img", { name: "pasted.png" });
    expect(thumbs.map((img) => img.getAttribute("src"))).toEqual([
      "data:image/png;base64,ONE",
      "data:image/png;base64,TWO",
    ]);
    // Only images are read for a thumbnail; other files keep their chip.
    expect(api.attachmentPendingPreview).not.toHaveBeenCalledWith("/a/notes.md");
    expect(screen.getByText("notes.md")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "Remove pasted.png" })[1]);
    expect(onRemove).toHaveBeenCalledWith("/tmp/peko-pasted/two/pasted.png");
  });

  it("falls back to the name when an image can't be shown", async () => {
    api.attachmentPendingPreview.mockReset().mockResolvedValue("data:image/png;base64,BROKEN");
    render(<PendingAttachments paths={["/a/photo.png"]} onRemove={() => {}} />);
    fireEvent.error(await screen.findByRole("img", { name: "photo.png" }));
    expect(screen.queryByRole("img")).toBeNull();
    expect(screen.getByText("photo.png")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Remove photo.png" })).toBeInTheDocument();
  });

  it("shows an image as a thumbnail and opens other files", async () => {
    api.attachmentPreview.mockResolvedValue("data:image/png;base64,AAAA");
    wrap(
      <MessageAttachments
        attachments={[
          { name: "photo.png", path: "/p/photo.png", mime: "image/png", size: 10 },
          { name: "voice.wav", path: "/p/voice.wav", mime: "audio/wav", size: 2048 },
        ]}
      />,
    );
    expect(await screen.findByRole("img", { name: "photo.png" })).toHaveAttribute(
      "src",
      "data:image/png;base64,AAAA",
    );
    fireEvent.click(screen.getByTitle("Open voice.wav"));
    expect(api.attachmentOpen).toHaveBeenCalledWith("/p/voice.wav");
    expect(screen.getByText("2.0 KB")).toBeInTheDocument();
  });

  it("opens an image in the app's own viewer, not the system's", async () => {
    api.attachmentPreview.mockResolvedValue("data:image/png;base64,AAAA");
    api.attachmentOpen.mockReset().mockResolvedValue(undefined);
    wrap(
      <MessageAttachments attachments={[{ name: "photo.png", path: "/p/photo.png", mime: "image/png", size: 10 }]} />,
    );
    fireEvent.click(await screen.findByTitle("View photo.png"));
    expect(api.attachmentOpen).not.toHaveBeenCalled();
    const viewer = screen.getByRole("dialog", { name: "photo.png" });
    const big = within(viewer).getByRole("img", { name: "photo.png" });
    expect(big).toHaveAttribute("src", "data:image/png;base64,AAAA");

    // A click on the image shows it at actual size, and back.
    fireEvent.click(big);
    expect(within(viewer).getByRole("button", { name: "Fit to window" })).toBeInTheDocument();
    fireEvent.click(big);
    expect(within(viewer).getByRole("button", { name: "Actual size" })).toBeInTheDocument();

    // The system's viewer is still a click away.
    fireEvent.click(within(viewer).getByRole("button", { name: "Open in default app" }));
    expect(api.attachmentOpen).toHaveBeenCalledWith("/p/photo.png");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("closes the viewer on a click outside the image", async () => {
    api.attachmentPreview.mockResolvedValue("data:image/png;base64,AAAA");
    wrap(
      <MessageAttachments attachments={[{ name: "photo.png", path: "/p/photo.png", mime: "image/png", size: 10 }]} />,
    );
    fireEvent.click(await screen.findByTitle("View photo.png"));
    const viewer = screen.getByRole("dialog", { name: "photo.png" });
    // Clicking the image itself keeps it open.
    fireEvent.click(within(viewer).getByRole("img"));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    fireEvent.click(within(viewer).getByRole("img").parentElement!);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("previews an image about to be sent in the viewer", async () => {
    api.attachmentPendingPreview.mockReset().mockResolvedValue("data:image/png;base64,ONE");
    render(<PendingAttachments paths={["/a/photo.png"]} onRemove={() => {}} />);
    fireEvent.click(await screen.findByTitle("View photo.png"));
    const viewer = screen.getByRole("dialog", { name: "photo.png" });
    expect(within(viewer).getByRole("img")).toHaveAttribute("src", "data:image/png;base64,ONE");
    // Not yet in the pekos' folder, so there is nothing to open it from.
    expect(within(viewer).queryByRole("button", { name: "Open in default app" })).toBeNull();
    fireEvent.click(within(viewer).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("sends files alone and offers the paperclip only when attaching works", () => {
    const onSend = vi.fn();
    const onAttach = vi.fn();
    const props = {
      value: "",
      onChange: () => {},
      onSend,
    };
    const { rerender } = render(<Composer {...props} />);
    // With nothing to add, there is no "+".
    expect(screen.queryByRole("button", { name: "Add to message" })).toBeNull();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();

    rerender(<Composer {...props} attachments={["/a/clip.mp4"]} onAttach={onAttach} />);
    fireEvent.click(screen.getByRole("button", { name: "Add to message" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Attach files" }));
    expect(onAttach).toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(onSend).toHaveBeenCalled();
  });

  it("hands pasted files to the chat", () => {
    const onPasteFiles = vi.fn();
    render(
      <Composer
        value=""
        onChange={() => {}}
        onSend={() => {}}
        onPasteFiles={onPasteFiles}
      />,
    );
    const shot = new File(["png"], "image.png", { type: "image/png" });
    fireEvent.paste(screen.getByLabelText("Message"), { clipboardData: { files: [shot] } });
    expect(onPasteFiles).toHaveBeenCalledWith([shot]);
  });

  it("plays audio inline once asked, from the engine's copy", async () => {
    wrap(
      <MessageAttachments
        attachments={[{ name: "memo.wav", path: "/p/memo.wav", mime: "audio/wav", size: 2048 }]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Play memo.wav" }));
    const player = await screen.findByLabelText("memo.wav");
    expect(player.tagName).toBe("AUDIO");
    expect(player.getAttribute("src")).toContain("memo.wav");
  });

  // jsdom, like the Mac app's Chromium, says it can't play AAC.
  it("converts a sound the window can't play, and plays it inline", async () => {
    api.soundConvert.mockResolvedValueOnce("/tmp/1.flac");
    wrap(
      <MessageAttachments
        attachments={[{ name: "memo.m4a", path: "/p/memo.m4a", mime: "audio/mp4", size: 2048 }]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Play memo.m4a" }));
    const player = await screen.findByLabelText("memo.m4a");
    expect(api.soundConvert).toHaveBeenCalledWith("/p/memo.m4a");
    expect(player.getAttribute("src")).toContain("/tmp/1.flac");
  });

  it("plays an MP4 in the system's player, closed again by its Escape", async () => {
    api.videoOpen.mockResolvedValueOnce(undefined);
    wrap(
      <MessageAttachments
        attachments={[{ name: "clip.mp4", path: "/p/clip.mp4", mime: "video/mp4", size: 2048 }]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Play clip.mp4" }));
    await screen.findByTestId("video-viewer");
    const [id, path] = api.videoOpen.mock.calls[0];
    expect(path).toBe("/p/clip.mp4");
    await vi.waitFor(() => expect(events.escape).toBeTruthy());
    act(() => events.escape?.({ payload: id - 1 }));
    expect(screen.getByTestId("video-viewer")).toBeTruthy();
    act(() => events.escape?.({ payload: id }));
    expect(screen.queryByTestId("video-viewer")).toBeNull();
    expect(api.videoClose).toHaveBeenCalledWith(id);
  });

  it("falls back to the window's player when the system can't play a video", async () => {
    api.videoOpen.mockRejectedValueOnce("this Mac can't play this video");
    wrap(
      <MessageAttachments
        attachments={[{ name: "clip.mp4", path: "/p/clip.mp4", mime: "video/mp4", size: 2048 }]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Play clip.mp4" }));
    await vi.waitFor(() => expect(screen.getByLabelText("clip.mp4").tagName).toBe("VIDEO"));
    expect(screen.queryByTestId("video-viewer")).toBeNull();
  });

  it("shows a file from another computer that has not arrived, without opening it", () => {
    wrap(
      <MessageAttachments
        attachments={[{ name: "photo.png", path: "", mime: "image/png", size: 2048 }]}
      />,
    );
    expect(screen.getByText("photo.png")).toBeInTheDocument();
    expect(screen.getByText("not received yet")).toBeInTheDocument();
    expect(screen.queryByRole("button")).toBeNull();
    expect(api.attachmentPreview).not.toHaveBeenCalledWith("");
  });

  it("keeps a thread row that is only files", () => {
    const items = chatLogMessagesToChatItems([
      {
        schemaVersion: 1,
        id: "chan_1",
        sender: "user:local",
        timestamp: "2026-10-30T10:00:00Z",
        text: "",
        attachments: [{ name: "a.png", path: "/p/a.png", mime: "image/png", size: 1 }],
      },
    ]);
    expect(items).toHaveLength(1);
    expect(items[0].attachments?.[0].name).toBe("a.png");
  });

  it("shows files a peko sent (Attach) as its own message", () => {
    const items = chatLogMessagesToChatItems([
      {
        schemaVersion: 1,
        id: "chan_2",
        sender: "principal:local:prin_x",
        timestamp: "2026-11-02T10:00:00Z",
        text: "",
        attachments: [{ name: "chart.svg", path: "/p/chart.svg", mime: "image/svg+xml", size: 40 }],
      },
    ]);
    expect(items).toHaveLength(1);
    expect(items[0].isUser).toBe(false);
    expect(items[0].attachments?.[0].mime).toBe("image/svg+xml");
  });

  // Runtime ADR-126: a row's reply and reactions ride to the thread.
  it("keeps a message's reply and reactions", () => {
    const items = chatLogMessagesToChatItems([
      {
        schemaVersion: 1,
        id: "chan_3",
        sender: "user:local",
        timestamp: "2026-11-25T10:00:00Z",
        text: "yes",
        msgId: "m3",
        replyTo: "m1",
        reactions: [{ emoji: "👍", by: ["principal:local:prin_x"] }],
      },
    ]);
    expect(items[0].replyTo).toBe("m1");
    expect(items[0].reactions?.[0].emoji).toBe("👍");
  });
});

describe("model inputs", () => {
  it("gives a model without a descriptor one that keeps its tools", () => {
    const spec = withInputs(null, { image: true, audio: true, video: true });
    expect(spec.tool_support).toBe("function_calling");
    expect(spec.thinking).toBe("optional");
    expect(inputsOf(spec)).toEqual({ image: true, audio: true, video: true });
  });

  it("changes only the inputs of an existing descriptor", () => {
    const spec = withInputs(
      {
        image_input: true,
        audio_input: false,
        tool_support: "full",
        streaming: true,
        thinking: "required",
        json_mode: true,
      },
      { image: true, audio: true, video: false },
    );
    expect(spec.tool_support).toBe("full");
    expect(spec.thinking).toBe("required");
    expect(spec.audio_input).toBe(true);
    expect(spec.video_input).toBe(false);
  });
});

describe("model price", () => {
  it("reads a price draft and keeps tools on a new descriptor", async () => {
    const { pricingFromDraft, withPricing, priceDraftOf, EMPTY_PRICE_DRAFT } = await import(
      "../lib/model-spec"
    );
    const draft = (d: Partial<typeof EMPTY_PRICE_DRAFT>) => ({ ...EMPTY_PRICE_DRAFT, ...d });
    expect(pricingFromDraft(EMPTY_PRICE_DRAFT)).toBeUndefined();
    expect(pricingFromDraft(draft({ input: "$1", output: "2.5" }))).toEqual({
      input_per_million: 1,
      output_per_million: 2.5,
    });
    expect(pricingFromDraft(draft({ input: "-1" }))).toBeNull();
    const spec = withPricing(null, { input_per_million: 1 });
    expect(spec.tool_support).toBe("function_calling");
    expect(priceDraftOf(spec)).toEqual(draft({ input: "1" }));
    expect(withPricing(spec, undefined).pricing).toBeUndefined();
  });

  it("carries cache prices through the draft", async () => {
    const { pricingFromDraft, priceDraftOf, priceDraftChanged, EMPTY_PRICE_DRAFT } = await import(
      "../lib/model-spec"
    );
    const pricing = pricingFromDraft({
      ...EMPTY_PRICE_DRAFT,
      input: "3",
      output: "15",
      cacheRead: "0.3",
      cacheWrite: "3.75",
    });
    expect(pricing).toEqual({
      input_per_million: 3,
      output_per_million: 15,
      cache_read_per_million: 0.3,
      cache_write_per_million: 3.75,
    });
    const back = priceDraftOf({ pricing } as never);
    expect(back.cacheRead).toBe("0.3");
    expect(priceDraftChanged(back, { ...back, cacheRead: " 0.3 " })).toBe(false);
    expect(priceDraftChanged(back, { ...back, cacheWrite: "" })).toBe(true);
    expect(pricingFromDraft({ ...EMPTY_PRICE_DRAFT, cacheRead: "x" })).toBeNull();
  });
});

// Pages a peko answers with (runtime ADR-118).
describe("pages", () => {
  it("are their own kind, by extension or MIME type", () => {
    expect(attachmentKind("chart.html")).toBe("page");
    expect(attachmentKind("chart.HTM")).toBe("page");
    expect(attachmentKind("x", "text/html")).toBe("page");
    expect(attachmentKind("notes.txt", "text/plain")).toBe("text");
  });

  it("show in a sandboxed frame from the page protocol, with full-size and browser buttons", () => {
    const client = new QueryClient();
    render(
      <QueryClientProvider client={client}>
        <MessageAttachments
          attachments={[{ name: "chart.html", path: "/p/attachments/chart.html", mime: "text/html", size: 900 }]}
        />
      </QueryClientProvider>,
    );
    const frame = screen.getByTestId("page-frame");
    expect(frame).toHaveAttribute("src", "pekopage://localhost/p/attachments/chart.html");
    expect(frame).toHaveAttribute("sandbox", "allow-scripts");
    fireEvent.click(screen.getByRole("button", { name: /full size/i }));
    expect(screen.getAllByTestId("page-frame")).toHaveLength(2);
    fireEvent.click(screen.getByRole("button", { name: /in your browser/i }));
    expect(api.attachmentOpen).toHaveBeenCalledWith("/p/attachments/chart.html");
  });

  // The app reads only the engine's copy, which a message just sent has
  // not got yet: a frame there would show the app's refusal.
  it("are only named until the engine has its copy", () => {
    const sent = { name: "chart.html", path: "/Users/me/chart.html", mime: "", size: 0 };
    const { rerender } = render(<MessageAttachments attachments={[{ ...sent, pending: true }]} />);
    expect(screen.getByText("chart.html")).toBeInTheDocument();
    expect(screen.queryByTestId("page-frame")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();

    rerender(
      <MessageAttachments
        attachments={[{ ...sent, path: "/p/attachments/chart.html", mime: "text/html", size: 900 }]}
      />,
    );
    expect(screen.getByTestId("page-frame")).toHaveAttribute(
      "src",
      "pekopage://localhost/p/attachments/chart.html",
    );
  });

  it("stay a file when too large to show", () => {
    const client = new QueryClient();
    render(
      <QueryClientProvider client={client}>
        <MessageAttachments
          attachments={[{ name: "huge.html", path: "/p/huge.html", mime: "text/html", size: 3 * 1024 * 1024 }]}
        />
      </QueryClientProvider>,
    );
    expect(screen.queryByTestId("page-frame")).toBeNull();
    expect(screen.getByText("huge.html")).toBeInTheDocument();
  });
});
