import { useCallback, useRef, useState } from "react";

const PREFIX = "peko-draft:";

/** The unsent text of one conversation, `""` when there is none. */
export function loadDraft(key: string): string {
  try {
    return localStorage.getItem(PREFIX + key) ?? "";
  } catch {
    return "";
  }
}

/** Keep `text` as the conversation's draft; empty text forgets it. */
export function saveDraft(key: string, text: string): void {
  try {
    if (text) localStorage.setItem(PREFIX + key, text);
    else localStorage.removeItem(PREFIX + key);
  } catch {
    // A full or unavailable store only loses the draft on restart.
  }
}

/**
 * The composer text of one conversation. Each conversation keeps its own
 * draft: switching chats shows that chat's unsent text, never the last
 * one's (a message half-written to one peko must not go to another), and
 * a draft is still there after the app restarts. `null` keeps nothing.
 */
export function useDraft(key: string | null): [string, (text: string) => void] {
  const [state, setState] = useState(() => ({ key, text: key ? loadDraft(key) : "" }));
  let current = state;
  if (state.key !== key) {
    // Another conversation: show its draft from this render on.
    current = { key, text: key ? loadDraft(key) : "" };
    setState(current);
  }
  const keyRef = useRef(key);
  keyRef.current = key;
  const setText = useCallback((text: string) => {
    const k = keyRef.current;
    setState({ key: k, text });
    if (k) saveDraft(k, text);
  }, []);
  return [current.text, setText];
}
