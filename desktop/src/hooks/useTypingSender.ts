/**
 * Say that you are typing in a conversation, from the message box's
 * edits (runtime ADR-161 D3). A stop goes when the text is sent or
 * emptied, when the conversation changes or closes, and when the window
 * loses focus. Nothing is said while you chose not to show it.
 */
import { useEffect, useMemo, useRef } from "react";

import { TypingSender } from "../lib/typing";

/**
 * `say` tells whoever keeps it (the engine, or PekoHub for a community).
 * `key` names the conversation: a new one stops the old. With `shown`
 * false, starts are not said; stops still are.
 */
export function useTypingSender(
  key: string | null,
  shown: boolean,
  say: (typing: boolean) => void,
): TypingSender | null {
  const sayRef = useRef(say);
  sayRef.current = say;
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const sender = useMemo(
    () =>
      key === null
        ? null
        : new TypingSender(
            (typing) => sayRef.current(typing),
            Date.now,
            () => shownRef.current,
          ),
    [key],
  );
  useEffect(() => {
    if (!sender) return;
    const blur = () => sender.stop();
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("blur", blur);
      sender.stop();
    };
  }, [sender]);
  useEffect(() => {
    if (!shown) sender?.stop();
  }, [shown, sender]);
  return sender;
}
