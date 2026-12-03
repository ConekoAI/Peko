// What the composer's "+" and smiley add: scheduling a message, a voice
// message as a WAV file, and emoji at the caret.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { useState } from "react";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const api = vi.hoisted(() => ({
  scheduledList: vi.fn(),
  scheduledAdd: vi.fn(),
  scheduledUpdate: vi.fn(),
  scheduledCancel: vi.fn(),
  scheduledSendNow: vi.fn(),
  channelGet: vi.fn(async () => ({ channelId: "chan_launch", name: "launch-plan" })),
}));
const navigateMock = vi.hoisted(() => vi.fn());
vi.mock("../lib/api", () => api);
vi.mock("@tanstack/react-router", () => ({ useNavigate: () => navigateMock }));

import Composer from "../components/chat/Composer";
import ComposerMenu from "../components/chat/ComposerMenu";
import ScheduledButton from "../components/ScheduledButton";
import ScheduledList from "../components/chat/ScheduledList";
import ScheduledMessages from "../components/chat/ScheduledMessages";
import { EMOJI_GROUPS, insertAt } from "../lib/emoji";
import { fromLocalInput, schedulePresets, toLocalInput } from "../lib/schedule";
import { encodeWav, voiceFileName } from "../lib/voice";
import type { ScheduledMessage } from "../lib/api";

describe("schedulePresets", () => {
  it("offers tomorrow morning, tomorrow after lunch, and next Monday", () => {
    // Thursday 3 December 2026, in the evening.
    const presets = schedulePresets(new Date(2026, 11, 3, 20, 30));
    expect(presets.map((p) => [p.kind, toLocalInput(p.at)])).toEqual([
      ["tomorrow", "2026-12-04T09:00"],
      ["tomorrow", "2026-12-04T13:00"],
      ["day", "2026-12-07T09:00"],
    ]);
  });

  it("never offers the same morning twice", () => {
    // Sunday: tomorrow is Monday, so "Monday" is the one after.
    const sunday = schedulePresets(new Date(2026, 11, 6, 10, 0));
    expect(toLocalInput(sunday[0].at)).toBe("2026-12-07T09:00");
    expect(toLocalInput(sunday[2].at)).toBe("2026-12-14T09:00");
    // Saturday: Monday is the day after tomorrow.
    const saturday = schedulePresets(new Date(2026, 11, 5, 10, 0));
    expect(toLocalInput(saturday[2].at)).toBe("2026-12-07T09:00");
    for (let day = 0; day < 7; day++) {
      const [first, , monday] = schedulePresets(new Date(2026, 11, 1 + day, 12, 0));
      expect(monday.at.getDay()).toBe(1);
      expect(monday.at.getTime()).toBeGreaterThan(first.at.getTime());
    }
  });

  it("reads the custom field in this computer's time", () => {
    const at = fromLocalInput("2026-12-24T18:05");
    expect(at).toEqual(new Date(2026, 11, 24, 18, 5));
    expect(toLocalInput(at!)).toBe("2026-12-24T18:05");
    expect(fromLocalInput("")).toBeNull();
    expect(fromLocalInput("tomorrow")).toBeNull();
  });
});

describe("a voice message", () => {
  it("is a 16-bit mono WAV file", () => {
    const wav = encodeWav(new Float32Array([0, 1, -1, 0.5, 2]), 16000);
    const view = new DataView(wav.buffer);
    const text = (at: number) => String.fromCharCode(...wav.subarray(at, at + 4));
    expect(wav.length).toBe(44 + 5 * 2);
    expect([text(0), text(8), text(12), text(36)]).toEqual(["RIFF", "WAVE", "fmt ", "data"]);
    expect(view.getUint32(4, true)).toBe(wav.length - 8);
    expect(view.getUint16(20, true)).toBe(1); // PCM
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(16000);
    expect(view.getUint32(28, true)).toBe(32000);
    expect(view.getUint16(34, true)).toBe(16);
    expect(view.getUint32(40, true)).toBe(10);
    const samples = [0, 1, 2, 3, 4].map((i) => view.getInt16(44 + i * 2, true));
    // Full scale both ways; anything louder is held at full scale.
    expect(samples).toEqual([0, 32767, -32768, 16383, 32767]);
  });

  it("is named for when it was recorded", () => {
    expect(voiceFileName(new Date(2026, 11, 3, 14, 5, 9))).toBe("voice-2026-12-03-140509.wav");
  });
});

describe("emoji", () => {
  it("go in where the caret is, in place of what is selected", () => {
    expect(insertAt("hello world", "👋", 5, 5)).toEqual({ text: "hello👋 world", caret: 7 });
    expect(insertAt("hello world", "👋", 6, 11)).toEqual({ text: "hello 👋", caret: 8 });
    expect(insertAt("", "👍", 0, 0)).toEqual({ text: "👍", caret: 2 });
    // A caret the text no longer has is the end.
    expect(insertAt("hi", "!", 9, 9)).toEqual({ text: "hi!", caret: 3 });
  });

  it("are each offered once", () => {
    const all = EMOJI_GROUPS.flatMap((g) => g.emoji);
    expect(new Set(all).size).toBe(all.length);
  });
});

describe("ComposerMenu", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date(2026, 11, 3, 20, 30));
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("is not drawn with nothing to offer", () => {
    const { container } = render(<ComposerMenu />);
    expect(container).toBeEmptyDOMElement();
  });

  it("shows only what this conversation can do", () => {
    render(<ComposerMenu onAttach={() => {}} />);
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    expect(screen.getAllByRole("menuitem")).toHaveLength(1);
    expect(screen.getByRole("menuitem", { name: /attach files/i })).toBeInTheDocument();
  });

  it("schedules what is written for the time picked, and closes", () => {
    const onSchedule = vi.fn();
    render(<ComposerMenu onSchedule={onSchedule} canSchedule />);
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    fireEvent.click(screen.getByRole("menuitem", { name: /schedule message/i }));
    const times = within(screen.getByRole("menu", { name: /schedule message/i }));
    expect(times.getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
      "Tomorrow at 9:00 AM",
      "Tomorrow at 1:00 PM",
      "Monday at 9:00 AM",
      "Custom…",
    ]);
    fireEvent.click(times.getByRole("menuitem", { name: "Tomorrow at 1:00 PM" }));
    expect(onSchedule).toHaveBeenCalledWith(new Date(2026, 11, 4, 13, 0));
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  it("has nothing to schedule until something is written", () => {
    render(<ComposerMenu onSchedule={() => {}} canSchedule={false} />);
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    expect(screen.getByRole("menuitem", { name: /schedule message/i })).toBeDisabled();
    expect(screen.getByText("Write a message first")).toBeInTheDocument();
  });

  it("takes any later time from Custom, and no time that has passed", () => {
    const onSchedule = vi.fn();
    render(<ComposerMenu onSchedule={onSchedule} canSchedule />);
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    fireEvent.click(screen.getByRole("menuitem", { name: /schedule message/i }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Custom…" }));
    const dialog = within(screen.getByRole("dialog"));
    const field = dialog.getByLabelText("Send at");
    // It starts an hour from now.
    expect(field).toHaveValue("2026-12-03T21:30");

    fireEvent.change(field, { target: { value: "2026-12-03T20:00" } });
    fireEvent.click(dialog.getByRole("button", { name: "Schedule" }));
    expect(onSchedule).not.toHaveBeenCalled();
    expect(dialog.getByText(/that time has passed/i)).toBeInTheDocument();

    fireEvent.change(field, { target: { value: "2026-12-24T18:05" } });
    fireEvent.click(dialog.getByRole("button", { name: "Schedule" }));
    expect(onSchedule).toHaveBeenCalledWith(new Date(2026, 11, 24, 18, 5));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("says why a voice message cannot be recorded", () => {
    const onRecord = vi.fn();
    render(<ComposerMenu onRecord={onRecord} recordOff="This model can't listen." />);
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    expect(screen.getByRole("menuitem", { name: /record voice message/i })).toBeDisabled();
    expect(screen.getByText("This model can't listen.")).toBeInTheDocument();
  });
});

describe("Composer", () => {
  function Held({ onSend = () => {} }: { onSend?: () => void }) {
    const [value, setValue] = useState("hello world");
    return (
      <Composer
        value={value}
        onChange={setValue}
        onSend={onSend}
        models={[]}
        model={null}
        onModelChange={() => {}}
      />
    );
  }

  it("puts a picked emoji where the caret is, without sending", () => {
    const onSend = vi.fn();
    render(<Held onSend={onSend} />);
    const input = screen.getByRole<HTMLTextAreaElement>("textbox");
    input.setSelectionRange(5, 5);
    fireEvent.click(screen.getByRole("button", { name: "Emoji" }));
    fireEvent.click(within(screen.getByTestId("emoji-picker")).getByRole("button", { name: "👍" }));
    expect(input).toHaveValue("hello👍 world");
    expect(screen.queryByTestId("emoji-picker")).not.toBeInTheDocument();
    expect(onSend).not.toHaveBeenCalled();
  });

  it("offers no voice message where this window cannot record", () => {
    // jsdom has no microphone.
    render(
      <Composer
        value=""
        onChange={() => {}}
        onSend={() => {}}
        models={[]}
        model={null}
        onModelChange={() => {}}
        onAttach={() => {}}
        onVoice={() => {}}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /add to message/i }));
    expect(screen.queryByRole("menuitem", { name: /record voice message/i })).not.toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: /attach files/i })).toBeInTheDocument();
  });
});

describe("scheduled messages", () => {
  const message = (over: Partial<ScheduledMessage>): ScheduledMessage => ({
    id: "a1",
    target: { kind: "peko", name: "aria" },
    text: "Good morning",
    attachments: [],
    model: null,
    reply_to: null,
    deliver_at: "2026-12-04T09:00:00Z",
    created_at: "2026-12-03T18:00:00Z",
    error: null,
    ...over,
  });

  function show(node: React.ReactNode) {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>);
  }

  beforeEach(() => {
    api.scheduledList.mockReset().mockResolvedValue([]);
    api.scheduledUpdate.mockReset().mockImplementation(async () => message({}));
    api.scheduledCancel.mockReset().mockResolvedValue(undefined);
    api.scheduledSendNow.mockReset().mockResolvedValue(undefined);
  });

  it("are not drawn over the composer with nothing waiting", () => {
    const { container } = show(<ScheduledMessages messages={[]} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("say how many wait, and open to send one now or cancel it", async () => {
    show(
      <ScheduledMessages
        messages={[
          message({}),
          message({ id: "a2", text: "", attachments: ["C:\\peko\\files\\a2\\0\\notes.txt"] }),
        ]}
      />,
    );
    const bar = screen.getByTestId("scheduled-messages");
    expect(within(bar).getByText("2")).toBeInTheDocument();
    expect(screen.queryAllByTestId("scheduled-message")).toHaveLength(0);

    fireEvent.click(within(bar).getByRole("button", { expanded: false }));
    const rows = screen.getAllByTestId("scheduled-message");
    expect(rows).toHaveLength(2);
    expect(within(rows[0]).getByText("Good morning")).toBeInTheDocument();
    expect(within(rows[1]).getByTitle("notes.txt")).toHaveTextContent("1");
    fireEvent.click(within(rows[0]).getByRole("button", { name: "Send now" }));
    await waitFor(() => expect(api.scheduledSendNow).toHaveBeenCalledWith("a1", expect.anything()));
    fireEvent.click(within(rows[1]).getByRole("button", { name: "Cancel scheduled message" }));
    await waitFor(() => expect(api.scheduledCancel).toHaveBeenCalledWith("a2", expect.anything()));
  });

  it("show a message that was not sent, with the reason, without a click", () => {
    show(<ScheduledMessages messages={[message({ error: "Peko 'aria' not found" })]} />);
    expect(screen.getByText("Not sent")).toBeInTheDocument();
    expect(screen.getByText("Not sent: Peko 'aria' not found")).toBeInTheDocument();
  });

  it("can be reworded: Enter saves, Escape leaves it as it was", async () => {
    show(<ScheduledList messages={[message({})]} />);
    const row = within(screen.getByTestId("scheduled-message"));
    fireEvent.click(row.getByRole("button", { name: "Edit message" }));
    const field = row.getByRole("textbox", { name: "Edit message" });
    expect(field).toHaveValue("Good morning");

    fireEvent.change(field, { target: { value: "Good evening" } });
    fireEvent.keyDown(field, { key: "Escape" });
    expect(row.queryByRole("textbox")).not.toBeInTheDocument();
    expect(api.scheduledUpdate).not.toHaveBeenCalled();

    fireEvent.click(row.getByRole("button", { name: "Edit message" }));
    fireEvent.change(row.getByRole("textbox"), { target: { value: " Good evening " } });
    fireEvent.keyDown(row.getByRole("textbox"), { key: "Enter" });
    await waitFor(() =>
      expect(api.scheduledUpdate).toHaveBeenCalledWith("a1", { text: "Good evening" }),
    );
    await waitFor(() => expect(row.queryByRole("textbox")).not.toBeInTheDocument());
  });

  it("cannot be emptied unless a file stays", () => {
    show(
      <ScheduledList
        messages={[message({}), message({ id: "a2", attachments: ["/files/a2/0/notes.txt"] })]}
      />,
    );
    const [plain, withFile] = screen.getAllByTestId("scheduled-message").map((r) => within(r));
    fireEvent.click(plain.getByRole("button", { name: "Edit message" }));
    fireEvent.change(plain.getByRole("textbox"), { target: { value: "  " } });
    expect(plain.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.click(withFile.getByRole("button", { name: "Edit message" }));
    fireEvent.change(withFile.getByRole("textbox"), { target: { value: "" } });
    expect(withFile.getByRole("button", { name: "Save" })).toBeEnabled();
  });

  it("can be moved to another time, starting from the one it has", async () => {
    const at = new Date(2026, 11, 4, 9, 0);
    show(<ScheduledList messages={[message({ deliver_at: at.toISOString() })]} />);
    fireEvent.click(screen.getByRole("button", { name: "Change time" }));
    const dialog = within(screen.getByRole("dialog", { name: "Change time" }));
    const field = dialog.getByLabelText("Send at");
    expect(field).toHaveValue("2026-12-04T09:00");
    fireEvent.change(field, { target: { value: "2099-01-02T08:30" } });
    fireEvent.click(dialog.getByRole("button", { name: "Update" }));
    await waitFor(() =>
      expect(api.scheduledUpdate).toHaveBeenCalledWith("a1", {
        deliverAt: new Date(2099, 0, 2, 8, 30),
      }),
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("are all listed from the title bar, each with where it goes", async () => {
    api.scheduledList.mockResolvedValue([
      message({}),
      message({ id: "a2", text: "Standup notes", target: { kind: "channel", channel: "chan_launch" } }),
    ]);
    show(<ScheduledButton />);
    const button = await screen.findByTestId("scheduled-button");
    expect(button).toHaveTextContent("2");
    fireEvent.click(button);
    const panel = within(screen.getByRole("dialog", { name: "All scheduled messages" }));
    expect(panel.getAllByTestId("scheduled-message")).toHaveLength(2);
    fireEvent.click(panel.getByRole("button", { name: "aria" }));
    expect(navigateMock).toHaveBeenCalledWith(
      expect.objectContaining({ to: "/chat/$pekoName", params: { pekoName: "aria" } }),
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("leave the title bar alone when nothing waits", async () => {
    show(<ScheduledButton />);
    await waitFor(() => expect(api.scheduledList).toHaveBeenCalled());
    expect(screen.queryByTestId("scheduled-button")).not.toBeInTheDocument();
  });
});
