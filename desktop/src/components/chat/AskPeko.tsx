import { useEffect, useId, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import AnchoredCard from "../AnchoredCard";
import { engineSentence } from "./MessageNotes";

/** A peko of yours that can be asked about a message. */
export interface AskablePeko {
  /** Its handle: what a message to it is sent to. */
  name: string;
  /** What it is called on screen. */
  title: string;
}

/** What a message's row needs to offer "Ask a peko". */
export interface AskAbout {
  /** Your pekos on this computer; never empty. */
  pekos: AskablePeko[];
  /** The one chosen to begin with: the peko sitting in here, else the one you last talked with. */
  initial: string;
  /** Send `text` to `peko`'s own chat, about this message. Rejects with the engine's reason. */
  send: (peko: string, text: string) => Promise<void>;
  /** Open `peko`'s chat. */
  openChat: (peko: string) => void;
}

/**
 * "Ask a peko" on a message (runtime ADR-155 D3): which of your pekos,
 * if you have several, and what it should do with the message, in your
 * own words. It goes to that peko's own chat with you, carrying which
 * message it is about; nothing is posted in this conversation, and you
 * stay where you are.
 */
export default function AskPekoPopover({
  anchor,
  ask,
  onAsked,
  onClose,
}: {
  /** The message's row. */
  anchor: HTMLElement;
  ask: AskAbout;
  /** It went: which peko has it. */
  onAsked: (peko: AskablePeko) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const pekoId = useId();
  const textId = useId();
  const errorId = useId();
  const [name, setName] = useState(
    ask.pekos.some((p) => p.name === ask.initial) ? ask.initial : ask.pekos[0].name,
  );
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const peko = ask.pekos.find((p) => p.name === name) ?? ask.pekos[0];
  // The card is placed unseen first, where nothing takes focus: once it shows.
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const frame = requestAnimationFrame(() => field.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);

  async function send() {
    const words = text.trim();
    if (!words || sending) return;
    setSending(true);
    setError(null);
    try {
      await ask.send(peko.name, words);
      onAsked(peko);
    } catch (err) {
      setError(engineSentence(err));
      setSending(false);
    }
  }

  return (
    <AnchoredCard
      anchor={anchor}
      placement="under"
      onClose={onClose}
      label={t("chat.ask.one", { name: peko.title })}
      testId="ask-peko"
      className="w-80"
    >
      <form
        className="space-y-3 p-3"
        // A click here is not a click on the message under it.
        onClick={(e) => e.stopPropagation()}
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        {ask.pekos.length > 1 && (
          <div>
            <label htmlFor={pekoId} className="field-label mb-1.5 block">
              {t("chat.ask.peko")}
            </label>
            <select
              id={pekoId}
              value={peko.name}
              disabled={sending}
              onChange={(e) => {
                setName(e.target.value);
                setError(null);
              }}
              className="select"
              data-testid="ask-peko-select"
            >
              {ask.pekos.map((p) => (
                <option key={p.name} value={p.name}>
                  {p.title}
                </option>
              ))}
            </select>
          </div>
        )}
        <div>
          <label htmlFor={textId} className="field-label mb-1.5 block">
            {t("chat.ask.what", { name: peko.title })}
          </label>
          <input
            id={textId}
            ref={field}
            type="text"
            value={text}
            disabled={sending}
            onChange={(e) => setText(e.target.value)}
            aria-invalid={!!error}
            aria-describedby={error ? errorId : undefined}
            className={`input ${error ? "border-danger" : ""}`}
            data-testid="ask-peko-text"
          />
          {error && (
            <p id={errorId} role="alert" className="mt-1 text-xs text-danger">
              {error}
            </p>
          )}
        </div>
        <div className="flex justify-end">
          <button
            type="submit"
            disabled={!text.trim() || sending}
            className="btn-primary btn-sm"
            data-testid="ask-peko-send"
          >
            {sending && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            {t("chat.ask.send")}
          </button>
        </div>
      </form>
    </AnchoredCard>
  );
}
