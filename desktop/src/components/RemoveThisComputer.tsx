import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Trash2 } from "lucide-react";

import ConfirmModal from "./modals/ConfirmModal";
import { useRemoveThisComputer } from "../hooks/useRemoveThisComputer";
import { useAccountDevices } from "../hooks/useAccountDevices";

/**
 * Runtime ADR-152 D3: the danger zone. Removing this computer takes it off
 * your devices and PekoHub, leaves its pekos here local-only, and ends
 * signed out. A first try changes nothing while messages are undelivered;
 * the second confirmation names them and goes on anyway.
 */
export default function RemoveThisComputer({ className }: { className?: string }) {
  const { t } = useTranslation();
  const remove = useRemoveThisComputer();
  const [step, setStep] = useState<null | "confirm" | { unsent: number }>(null);
  const [error, setError] = useState<string | null>(null);
  const { data: devices } = useAccountDevices();

  const go = async (discardUnsent: boolean) => {
    setError(null);
    try {
      const result = await remove.mutateAsync(discardUnsent);
      if (!result.done && result.unsent) {
        setStep({ unsent: result.unsent });
        return;
      }
      setStep(null);
    } catch (err) {
      setStep(null);
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  // Only a computer on an account has anything to leave.
  if (!devices?.account && !devices?.removed) return null;
  return (
    <section className={className} data-testid="danger-zone">
      <h3 className="text-sm font-medium text-danger">{t("settings.removeComputer.title")}</h3>
      <div className="mt-2 flex flex-wrap items-center gap-3 rounded-xl border border-danger/30 p-3">
        <p className="min-w-0 flex-1 text-xs text-fg-muted">{t("settings.removeComputer.hint")}</p>
        <button
          type="button"
          className="btn-danger btn-xs border border-danger/30"
          onClick={() => setStep("confirm")}
          disabled={remove.isPending}
          data-testid="remove-this-computer"
        >
          <Trash2 className="h-3 w-3" />
          {t("settings.removeComputer.button")}
        </button>
      </div>
      {error && (
        <p className="mt-2 text-xs text-danger" role="alert" data-testid="remove-this-computer-error">
          {error}
        </p>
      )}
      <ConfirmModal
        open={step === "confirm"}
        title={t("settings.removeComputer.confirmTitle")}
        message={t("settings.removeComputer.confirmMessage")}
        confirmText={remove.isPending ? t("settings.removeComputer.removing") : t("settings.removeComputer.confirm")}
        variant="danger"
        onConfirm={() => void go(false)}
        onCancel={() => setStep(null)}
      />
      <ConfirmModal
        open={typeof step === "object" && step !== null}
        title={t("hub.disconnect.unsentTitle")}
        message={t("settings.removeComputer.unsentMessage", {
          count: typeof step === "object" && step !== null ? step.unsent : 0,
        })}
        confirmText={remove.isPending ? t("settings.removeComputer.removing") : t("settings.removeComputer.anyway")}
        cancelText={t("hub.disconnect.wait")}
        variant="danger"
        onConfirm={() => void go(true)}
        onCancel={() => setStep(null)}
      />
    </section>
  );
}
