import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, RotateCcw, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useUndoTurn } from "../../hooks/usePrincipals";
import { timeAgo } from "../../lib/format";
import type { TurnChanges as Turn, UndoResult } from "../../types";

/** A turn older than this is not offered. */
const RECENT_MS = 24 * 60 * 60 * 1000;

/** The recent turns in this conversation that changed files and can still be undone, newest first. */
export function recentTurns(turns: Turn[], now: number = Date.now()): Turn[] {
  return turns.filter(
    (x) => !x.undoneAt && x.files.length > 0 && now - Date.parse(x.updatedAt) < RECENT_MS,
  );
}

/**
 * What the peko's recent turns here changed in its files (runtime
 * ADR-117), each with Undo, which puts each file back where it is still
 * as the turn left it.
 *
 * Shown only when asked for, from the chat's header: a peko keeping its
 * notes changes files all the time, and a card for each change was noise
 * in the conversation (issue #774). The peko can undo a change itself
 * when asked to in the chat.
 */
export default function TurnChangesPanel({
  peko,
  turns,
  onClose,
  now = Date.now(),
}: {
  peko: string;
  turns: Turn[];
  onClose: () => void;
  now?: number;
}) {
  const { t } = useTranslation();
  const undo = useUndoTurn();
  const [open, setOpen] = useState<string | null>(null);
  const [result, setResult] = useState<UndoResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!result && !error) return;
    const id = window.setTimeout(() => {
      setResult(null);
      setError(null);
    }, 10000);
    return () => window.clearTimeout(id);
  }, [result, error]);

  const recent = recentTurns(turns, now);

  async function undoTurn(id: string) {
    setError(null);
    try {
      setResult(await undo.mutateAsync({ name: peko, turn: id }));
      setOpen(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  return (
    <div className="border-t border-line bg-surface px-4 pt-3" data-testid="turn-changes">
      <div className="rounded-xl border border-line bg-surface-raised px-3.5 py-2.5 text-sm">
        <div className="flex items-center gap-2">
          <p className="min-w-0 flex-1 truncate font-medium text-fg">{t("chat.changes.title")}</p>
          <button type="button" onClick={onClose} aria-label={t("chat.changes.dismiss")} className="btn-icon shrink-0" title={t("chat.changes.dismiss")}>
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
        {recent.length === 0 && !result && <p className="field-hint mt-1">{t("chat.changes.none", { peko })}</p>}
        <ul className="mt-1 max-h-60 space-y-1 overflow-y-auto">
          {recent.map((turn) => {
            const expanded = open === turn.turn;
            return (
              <li key={turn.turn}>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => setOpen(expanded ? null : turn.turn)}
                    className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-fg-soft hover:text-fg"
                    aria-expanded={expanded}
                  >
                    {expanded ? (
                      <ChevronDown className="h-4 w-4 shrink-0" />
                    ) : (
                      <ChevronRight className="h-4 w-4 shrink-0" />
                    )}
                    <span className="truncate">{t("chat.changes.summary", { peko, count: turn.files.length })}</span>
                    <span className="shrink-0 text-xs text-fg-subtle">{timeAgo(turn.updatedAt, now)}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void undoTurn(turn.turn)}
                    disabled={undo.isPending}
                    className="btn-secondary btn-sm shrink-0"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    {t("chat.changes.undo")}
                  </button>
                </div>
                {expanded && (
                  <ul className="mt-1 space-y-0.5 pl-6" data-testid="turn-changes-files">
                    {turn.files.map((f) => (
                      <li key={f.path} className="flex gap-2 text-xs">
                        <span className="w-16 shrink-0 text-fg-muted">{t(`chat.changes.kind.${f.change}`)}</span>
                        <span className="truncate font-mono text-fg">{f.path}</span>
                      </li>
                    ))}
                  </ul>
                )}
                {expanded && turn.shell && <p className="field-hint mt-1.5 pl-6">{t("chat.changes.shell")}</p>}
              </li>
            );
          })}
        </ul>
        <p className="field-hint mt-2">{t("chat.changes.askInChat", { peko })}</p>
      </div>
      {result && (
        <div className="mt-2 text-xs text-fg-muted" data-testid="turn-changes-result">
          <p>{t("chat.changes.restored", { count: result.restored.length })}</p>
          {result.skipped.map((s) => (
            <p key={s.path}>{t("chat.changes.skipped", { path: s.path, why: s.why })}</p>
          ))}
        </div>
      )}
      {error && <div className="note-danger mt-2 text-xs">{error}</div>}
    </div>
  );
}
