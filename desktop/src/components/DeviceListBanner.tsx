import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { deviceResetStop } from "../lib/api";
import { useAccountDevices } from "../hooks/useAccountDevices";

/**
 * Above every page while the account's devices are being started over
 * from another computer (runtime ADR-151 §8 R2): this one would stop
 * acting as its person, and any device stops it. A computer is signed in
 * only while it is on the account's devices (§9), so there is no other
 * device-list state to show here.
 */
export default function DeviceListBanner() {
  const { t } = useTranslation();
  const { data } = useAccountDevices();
  const queryClient = useQueryClient();
  const [stopping, setStopping] = useState(false);
  const reset = data?.reset;
  if (!reset || reset.mine) return null;
  const date = new Date(reset.dueAt).toLocaleDateString();
  const stop = async () => {
    setStopping(true);
    try {
      await deviceResetStop();
    } finally {
      setStopping(false);
      void queryClient.invalidateQueries({ queryKey: ["account-devices"] });
    }
  };
  return (
    <div
      role="status"
      data-testid="device-reset-banner"
      className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border border-danger/30 bg-danger-soft px-4 py-2.5 text-sm text-fg"
    >
      <ShieldAlert className="h-4 w-4 shrink-0 text-danger" />
      <span className="min-w-0 flex-1">
        {t("layout.deviceList.resetOther", { name: reset.name ?? "?", date })}
      </span>
      <button
        type="button"
        className="btn-secondary btn-xs"
        disabled={stopping}
        onClick={() => void stop()}
        data-testid="device-reset-stop"
      >
        {t("layout.deviceList.resetStop")}
      </button>
    </div>
  );
}
