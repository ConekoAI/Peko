import { Download, Forward, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

/**
 * In the composer's place while you pick messages (issue #817): how many
 * are picked, and what to do with them. Both actions take only the
 * picked messages, in the chat's order.
 */
export default function SelectionBar({
  count,
  exporting,
  onExport,
  onForward,
  onCancel,
}: {
  count: number;
  /** The export is being written. */
  exporting: boolean;
  onExport: () => void;
  onForward: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const none = count === 0;
  return (
    <div
      role="toolbar"
      aria-label={t("chat.select.count", { count })}
      data-testid="selection-bar"
      className="flex items-center gap-2 rounded-xl border border-line bg-surface-raised px-3 py-2"
    >
      <p className="min-w-0 flex-1 truncate text-sm text-fg-soft" aria-live="polite">
        {none ? t("chat.select.hint") : t("chat.select.count", { count })}
      </p>
      <button type="button" onClick={onCancel} className="btn-secondary btn-sm">
        {t("common.cancel")}
      </button>
      <button
        type="button"
        onClick={onExport}
        disabled={none || exporting}
        className="btn-secondary btn-sm"
        data-testid="selection-export"
      >
        {exporting ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
        {t("chat.select.export")}
      </button>
      <button
        type="button"
        onClick={onForward}
        disabled={none || exporting}
        className="btn-primary btn-sm"
        data-testid="selection-forward"
      >
        <Forward className="h-3.5 w-3.5" />
        {t("chat.select.forward")}
      </button>
    </div>
  );
}
