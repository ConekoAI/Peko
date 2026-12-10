import { useEffect, useRef, useState } from "react";
import { Pencil, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useRenameGroup } from "../../hooks/useChannels";
import { useModalA11y } from "../../hooks/useModalA11y";

/** The longest name the engine takes for a group. */
const NAME_MAX = 128;

/**
 * Rename a group (runtime ADR-149 D2): its owner or an admin. Everyone's
 * copy follows. A refusal shows in the engine's own words, and the dialog
 * stays open to try again.
 */
export default function GroupRenameModal({
  open,
  channelId,
  name: current,
  onClose,
}: {
  open: boolean;
  channelId: string;
  name: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState(current);
  const rename = useRenameGroup(channelId);

  // Start from the group's name each time it opens.
  useEffect(() => {
    if (open) {
      setName(current);
      rename.reset();
    }
    // Only on open: `rename` changes with every mutation status.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const trimmed = name.trim();
  const valid = trimmed.length > 0 && trimmed.length <= NAME_MAX;
  const canSave = valid && trimmed !== current && !rename.isPending;

  // Hooks run on every render, open or not (see ChannelCreateModal).
  const containerRef = useRef<HTMLDivElement | null>(null);
  useModalA11y(open, containerRef, onClose);

  if (!open) return null;

  return (
    <div
      ref={containerRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby="group-rename-modal-title"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      className="modal-backdrop"
    >
      <form
        className="modal-panel flex w-full max-w-md flex-col"
        onSubmit={(e) => {
          e.preventDefault();
          if (!canSave) return;
          rename.mutate({ name: trimmed }, { onSuccess: onClose });
        }}
      >
        <div className="modal-header shrink-0 justify-between">
          <div className="flex items-center gap-2">
            <Pencil className="h-5 w-5 text-brand-text" />
            <h2 id="group-rename-modal-title" className="modal-title">
              {t("channel.rename.title")}
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="btn-icon -mr-1.5"
            aria-label={t("common.close")}
            title={t("common.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="space-y-4 p-5 text-sm text-fg-soft">
          <p className="text-xs text-fg-muted">{t("channel.rename.intro")}</p>
          <div>
            <label htmlFor="group-rename-name" className="field-label mb-1.5 block">
              {t("channel.create.name")}
            </label>
            <input
              id="group-rename-name"
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              maxLength={NAME_MAX}
              className="input"
              data-testid="group-rename-name"
            />
            {!valid && <p className="mt-1 text-xs text-danger">{t("channel.rename.nameInvalid")}</p>}
          </div>
          {rename.error && (
            <div
              role="alert"
              className="rounded-lg border border-danger/30 bg-danger-soft px-3 py-2 text-xs text-danger"
            >
              {rename.error.message}
            </div>
          )}
        </div>

        <div className="modal-footer shrink-0">
          <button type="button" onClick={onClose} className="btn-secondary">
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={!canSave} className="btn-primary" data-testid="group-rename-save">
            {t("common.save")}
          </button>
        </div>
      </form>
    </div>
  );
}
