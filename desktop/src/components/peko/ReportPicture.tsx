import { useState } from "react";
import { Flag, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import {
  hubReportPicture,
  PICTURE_REPORT_REASONS,
  type PictureReportReason,
} from "../../lib/api";

/**
 * Report a peko's uploaded picture to PekoHub's moderators (runtime
 * ADR-137 D8). The picture shown here goes with the report, so a private
 * peko's picture, which PekoHub never holds, can be judged too.
 */
export default function ReportPicture({ hub, hash }: { hub: string; hash: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [reason, setReason] = useState<PictureReportReason>("harassment");
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function send() {
    setBusy(true);
    setError(null);
    try {
      await hubReportPicture(hub, hash, reason);
      setSent(true);
      setOpen(false);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  if (sent) {
    return (
      <p className="text-xs text-fg-muted" data-testid="report-picture-sent">
        {t("peko.avatar.reportSent")}
      </p>
    );
  }
  if (!open) {
    return (
      <button
        type="button"
        onClick={() => setOpen(true)}
        data-testid="report-picture"
        className="inline-flex items-center gap-1.5 text-xs text-fg-muted hover:text-danger"
      >
        <Flag className="h-3.5 w-3.5" />
        {t("peko.avatar.report")}
      </button>
    );
  }
  return (
    <div className="space-y-2 rounded-lg border border-line p-3" data-testid="report-picture-form">
      <label className="block">
        <span className="field-label mb-1 block">{t("peko.avatar.reportReason")}</span>
        <select
          value={reason}
          onChange={(e) => setReason(e.target.value as PictureReportReason)}
          className="select"
        >
          {PICTURE_REPORT_REASONS.map((r) => (
            <option key={r} value={r}>
              {t(`peko.avatar.reasons.${r}`)}
            </option>
          ))}
        </select>
      </label>
      {error && <p className="text-[11px] text-danger">{error}</p>}
      <div className="flex justify-end gap-2">
        <button type="button" onClick={() => setOpen(false)} className="btn-secondary">
          {t("common.cancel")}
        </button>
        <button type="button" onClick={() => void send()} disabled={busy} className="btn-primary">
          {busy && <Loader2 className="h-4 w-4 animate-spin" />}
          {t("peko.avatar.reportSend")}
        </button>
      </div>
    </div>
  );
}
