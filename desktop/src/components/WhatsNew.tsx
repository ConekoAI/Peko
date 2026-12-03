import { useEffect, useState } from "react";
import { Sparkles, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { notes, version } from "virtual:whats-new";
import Markdown from "./chat/Markdown";

/** The version whose notes were last read (or that setup started on). */
export const WHATS_NEW_KEY = "peko-whats-new-read";

function readVersion(): string | null {
  try {
    return localStorage.getItem(WHATS_NEW_KEY);
  } catch {
    return null;
  }
}

/** Count this version's notes as read: setup calls it, so a new install starts without the badge. */
export function markWhatsNewRead() {
  try {
    localStorage.setItem(WHATS_NEW_KEY, version);
  } catch {
    // No storage: the button stays for this session.
  }
}

/** This version's changelog section, in a dialog. */
export function WhatsNewDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="whats-new-title"
        className="modal-panel flex max-h-[80vh] max-w-xl flex-col p-0"
        data-testid="whats-new-dialog"
      >
        <div className="flex items-center justify-between gap-4 border-b border-line px-6 py-4">
          <h2 id="whats-new-title" className="modal-title">
            {t("layout.whatsNew.title", { version })}
          </h2>
          <button onClick={onClose} aria-label={t("common.close")} className="btn-icon -mr-2" title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="overflow-y-auto px-6 py-4">
          <Markdown wrapped>{notes}</Markdown>
        </div>
      </div>
    </div>
  );
}

/**
 * "What's new" in the title bar, shown after an update until its notes
 * are opened once. Settings → About opens them again any time.
 */
export default function WhatsNewButton() {
  const { t } = useTranslation();
  const [read, setRead] = useState(() => readVersion() === version);
  const [open, setOpen] = useState(false);

  if (!notes) return null;

  return (
    <div data-no-drag>
      {!read && (
        <button
          type="button"
          onClick={() => {
            markWhatsNewRead();
            setOpen(true);
          }}
          data-testid="whats-new-button"
          className="flex h-7 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-brand-text transition-colors hover:bg-surface-sunken"
        >
          <Sparkles className="h-3.5 w-3.5" />
          {t("layout.whatsNew.button")}
        </button>
      )}
      {open && (
        <WhatsNewDialog
          onClose={() => {
            setOpen(false);
            setRead(true);
          }}
        />
      )}
    </div>
  );
}

/** Whether this build carries notes to show (Settings → About hides its link otherwise). */
export const HAS_WHATS_NEW = notes.length > 0;
