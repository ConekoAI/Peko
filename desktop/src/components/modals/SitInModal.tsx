import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Loader2, X } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { useModalA11y } from "../../hooks/useModalA11y";
import { usePrincipals } from "../../hooks/usePrincipals";
import { channelSitIn, channelSitInSet, type SitIn, type SitInOn } from "../../lib/api";
import { pekoTitle } from "../../lib/pekoIdentity";
import { noteSitIn } from "../../lib/unread";
import { engineSentence } from "../chat/MessageNotes";

/** The longest the engine keeps your words for a conversation. */
const BRIEF_MAX = 4000;

interface Props {
  open: boolean;
  channelId: string;
  /** With a person: their name, for the example. A group has none. */
  person?: string;
  /** The conversation's members, by address: a member does not sit in. */
  members: string[];
  onClose: () => void;
  /** Open the New peko flow. */
  onCreatePeko: () => void;
}

/**
 * Have one of your pekos sit in on a conversation (runtime ADR-155 D4),
 * change what it does there, or stop it. The peko reads the conversation
 * as messages arrive and writes notes only you see; it is not a member
 * and posts nothing there. What it does is whatever you write here: the
 * app suggests nothing but an example in the empty field.
 */
export default function SitInModal(props: Props) {
  // Closed, it asks for nothing.
  return props.open ? <SitInDialog {...props} /> : null;
}

function SitInDialog({ open, channelId, person, members, onClose, onCreatePeko }: Props) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const containerRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const aboutId = useId();
  const pekoId = useId();
  const briefId = useId();
  const errorId = useId();
  useModalA11y(open, containerRef, onClose);

  const { data: principals } = usePrincipals();
  // Asked for each time the dialog opens, and not kept: the form starts
  // from what the engine has now, never from an earlier answer.
  const { data: state, error: loadError } = useQuery({
    queryKey: ["channel-sit-in", channelId],
    queryFn: () => channelSitIn(channelId),
    retry: false,
    gcTime: 0,
  });
  const sitting = state?.peko ?? null;

  // Your pekos on this computer that are not members here, and the one
  // sitting in whatever else is true of it.
  const pekos = useMemo(() => {
    const memberIds = new Set(members.map((m) => m.replace(/^principal:(local:)?/, "")));
    const rows = (principals ?? [])
      .filter((p) => !(p.localId && memberIds.has(p.localId)) && !memberIds.has(p.name))
      .map((p) => ({ name: p.name, localId: p.localId ?? null, title: pekoTitle(p) }));
    if (sitting && !rows.some((p) => p.localId === sitting.localId || p.name === sitting.name)) {
      rows.unshift({ name: sitting.name, localId: sitting.localId, title: sitting.name });
    }
    return rows;
  }, [principals, members, sitting]);

  const [peko, setPeko] = useState("");
  const [brief, setBrief] = useState("");
  const [on, setOn] = useState<SitInOn>("others");
  const [busy, setBusy] = useState<"save" | "stop" | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The form takes the engine's answer once, when it arrives.
  const filled = useRef(false);
  useEffect(() => {
    if (!state || filled.current) return;
    filled.current = true;
    setBrief(state.brief ?? "");
    setOn(state.on === "all" ? "all" : "others");
  }, [state]);
  const sittingName =
    sitting && (pekos.find((p) => p.localId === sitting.localId)?.name ?? sitting.name);
  const chosen = pekos.find((p) => p.name === peko) ?? pekos.find((p) => p.name === sittingName) ?? pekos[0];

  function settled(result: SitIn) {
    // The header says so now; the next read state says the same.
    noteSitIn(
      channelId,
      result.peko && result.on !== "off"
        ? { localId: result.peko.localId, name: result.peko.name, on: result.on }
        : null,
    );
    void qc.invalidateQueries({ queryKey: ["read-state"] });
    onClose();
  }

  async function save() {
    if (!chosen || busy) return;
    setBusy("save");
    setError(null);
    try {
      const words = brief.trim();
      settled(
        await channelSitInSet(channelId, {
          principal: chosen.name,
          on,
          // Unchanged words are left as the engine has them.
          brief: words === (state?.brief ?? "").trim() ? null : words,
        }),
      );
    } catch (err) {
      setError(engineSentence(err));
      setBusy(null);
    }
  }

  async function stop() {
    if (busy) return;
    setBusy("stop");
    setError(null);
    try {
      settled(await channelSitInSet(channelId, { on: "off" }));
    } catch (err) {
      setError(engineSentence(err));
      setBusy(null);
    }
  }

  const loading = !state && !loadError;
  const shownError = error ?? (loadError ? engineSentence(loadError) : null);
  const none = !!principals && pekos.length === 0;

  return createPortal(
    <div
      ref={containerRef}
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={aboutId}
        data-testid="sit-in-dialog"
        className="modal-panel flex max-h-[85vh] w-full max-w-md flex-col"
      >
        <div className="modal-header shrink-0 justify-between">
          <h2 id={titleId} className="modal-title">
            {t("chat.sitIn.title")}
          </h2>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("common.close")}
            title={t("common.close")}
            className="btn-icon -mr-1.5"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 space-y-4 overflow-y-auto p-5">
          <p id={aboutId} className="text-sm text-fg-muted">
            {t("chat.sitIn.about")}
          </p>

          {none ? (
            <p className="text-sm text-fg-soft" data-testid="sit-in-none">
              {t("chat.sitIn.none")}
            </p>
          ) : (
            <>
              <div>
                <label htmlFor={pekoId} className="field-label mb-1.5 block">
                  {t("chat.sitIn.peko")}
                </label>
                <select
                  id={pekoId}
                  value={chosen?.name ?? ""}
                  disabled={loading || !!busy}
                  onChange={(e) => {
                    setPeko(e.target.value);
                    setError(null);
                  }}
                  aria-invalid={!!shownError}
                  aria-describedby={shownError ? errorId : undefined}
                  className={`select ${shownError ? "border-danger" : ""}`}
                  data-testid="sit-in-peko"
                >
                  {pekos.map((p) => (
                    <option key={p.name} value={p.name}>
                      {p.title}
                    </option>
                  ))}
                </select>
                {shownError && (
                  <p id={errorId} role="alert" className="mt-1 text-xs text-danger" data-testid="sit-in-error">
                    {shownError}
                  </p>
                )}
              </div>

              <div>
                <label htmlFor={briefId} className="field-label mb-1.5 block">
                  {t("chat.sitIn.brief")}
                </label>
                <textarea
                  id={briefId}
                  rows={4}
                  value={brief}
                  maxLength={BRIEF_MAX}
                  disabled={loading || !!busy}
                  onChange={(e) => setBrief(e.target.value)}
                  placeholder={
                    person ? t("chat.sitIn.exampleDm", { name: person }) : t("chat.sitIn.exampleGroup")
                  }
                  className="textarea"
                  data-testid="sit-in-brief"
                />
              </div>

              <div>
                <p className="field-label mb-1.5">{t("chat.sitIn.when")}</p>
                <div role="radiogroup" aria-label={t("chat.sitIn.when")} className="segmented">
                  {(["others", "all"] as const).map((value) => (
                    <button
                      key={value}
                      type="button"
                      role="radio"
                      aria-checked={on === value}
                      disabled={loading || !!busy}
                      onClick={() => setOn(value)}
                      className={["segment", on === value ? "segment-active" : ""].join(" ")}
                      data-testid={`sit-in-on-${value}`}
                    >
                      {t(`chat.sitIn.${value}`)}
                    </button>
                  ))}
                </div>
              </div>
            </>
          )}
        </div>

        <div className="modal-footer shrink-0">
          {sitting && !none && (
            <button
              type="button"
              onClick={() => void stop()}
              disabled={!!busy}
              className="btn-danger mr-auto"
              data-testid="sit-in-stop"
            >
              {busy === "stop" && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {t("chat.sitIn.stop")}
            </button>
          )}
          <button type="button" onClick={onClose} className="btn-ghost">
            {t("common.cancel")}
          </button>
          {none ? (
            <button
              type="button"
              onClick={() => {
                onClose();
                onCreatePeko();
              }}
              className="btn-secondary"
              data-testid="sit-in-create-peko"
            >
              {t("chat.createPeko")}
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void save()}
              disabled={loading || !chosen || !!busy}
              className="btn-primary"
              data-testid="sit-in-save"
            >
              {busy === "save" && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {sitting ? t("common.save") : t("chat.sitIn.start")}
            </button>
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}
