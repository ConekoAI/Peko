/**
 * Your peko, beside every chat (runtime ADR-155 §2b). What this window
 * remembers about it, kept with the app's other local choices:
 *
 * - which of your pekos is yours by default ("Your peko" in Settings);
 * - where you put a different one beside a chat, per chat;
 * - whether its column is open.
 *
 * None of it reaches the engine: a peko beside a chat is the owner's own
 * conversation with it, opened next to another one. A peko reading the
 * chat's new messages (sitting in) is the engine's, and is not kept here.
 */
import { useSyncExternalStore } from "react";

const YOURS_KEY = "peko.yourPeko";
const CHATS_KEY = "peko.pekoBeside";
const OPEN_KEY = "peko.pekoPanel";

export interface PekoChoices {
  /** The peko chosen as yours, by name; `null` leaves it to the app. */
  yours: string | null;
  /** The peko put beside a chat, by channel id. */
  chats: Record<string, string>;
  /** Its column is open. */
  open: boolean;
}

function read(): PekoChoices {
  let chats: Record<string, string> = {};
  let yours: string | null = null;
  let open = false;
  try {
    yours = localStorage.getItem(YOURS_KEY) || null;
    open = localStorage.getItem(OPEN_KEY) === "open";
    const raw = JSON.parse(localStorage.getItem(CHATS_KEY) ?? "{}") as unknown;
    if (raw && typeof raw === "object") {
      for (const [chat, name] of Object.entries(raw)) {
        if (typeof name === "string" && name) chats[chat] = name;
      }
    }
  } catch {
    // Private mode, or something else wrote there: start from nothing.
    chats = {};
  }
  return { yours, chats, open };
}

let choices = read();
const listeners = new Set<() => void>();

function keep(next: PekoChoices) {
  choices = next;
  try {
    if (next.yours) localStorage.setItem(YOURS_KEY, next.yours);
    else localStorage.removeItem(YOURS_KEY);
    localStorage.setItem(CHATS_KEY, JSON.stringify(next.chats));
    localStorage.setItem(OPEN_KEY, next.open ? "open" : "closed");
  } catch {
    // Not kept: the choice lasts until the app closes.
  }
  for (const listener of listeners) listener();
}

/** What is chosen now; the same object until something changes. */
export function usePekoChoices(): PekoChoices {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => choices,
  );
}

/** Make `name` your peko; `null` goes back to the one you talked with last. */
export function setYourPeko(name: string | null) {
  keep({ ...choices, yours: name });
}

/** Put `name` beside the chat `channelId`; `null` goes back to your peko. */
export function setPekoBeside(channelId: string, name: string | null) {
  const { [channelId]: _was, ...rest } = choices.chats;
  keep({ ...choices, chats: name ? { ...rest, [channelId]: name } : rest });
}

/** Open or close the column. */
export function setPekoPanelOpen(open: boolean) {
  if (choices.open !== open) keep({ ...choices, open });
}

/** For tests: forget everything, and read what the test put in storage. */
export function resetPekoChoices() {
  choices = read();
  for (const listener of listeners) listener();
}
