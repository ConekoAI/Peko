import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Check, Loader2, MonitorSmartphone, ShieldAlert } from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";

import { deviceJoinAnswer, deviceJoinRequests, type JoinAsk } from "../lib/api";

/** How often the engine is asked for devices asking to join (ms). */
const ASK_EVERY_MS = 3000;

async function tell(title: string, body: string) {
  try {
    const granted = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    if (granted) sendNotification({ title, body });
  } catch {
    // The dialog shows it anyway.
  }
}

type Answered = { kind: "joined"; name: string } | { kind: "declined" } | { kind: "failed"; message: string };

/**
 * Runtime ADR-153 D3: a new device asks to join your account, and this
 * computer, already on it, approves it by the number the new device shows,
 * or says *Not me*. The device's name is its own word; the number decides.
 */
export default function JoinRequestDialog() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const { data } = useQuery({
    queryKey: ["device-join-requests"],
    queryFn: deviceJoinRequests,
    refetchInterval: ASK_EVERY_MS,
    retry: false,
  });
  const [number, setNumber] = useState("");
  const [busy, setBusy] = useState(false);
  const [answered, setAnswered] = useState<Answered | null>(null);
  // The ask the person was answering, kept on screen after it is over.
  const [shown, setShown] = useState<JoinAsk | null>(null);
  const told = useRef(new Set<string>());

  const ask = shown ?? data?.requests[0] ?? null;

  useEffect(() => {
    for (const a of data?.requests ?? []) {
      if (told.current.has(a.request)) continue;
      told.current.add(a.request);
      void tell(t("hub.join.notifyTitle"), t("hub.join.title", { name: a.name }));
      void getCurrentWindow()
        .requestUserAttention(2)
        .catch(() => undefined);
    }
  }, [data, t]);

  if (!ask) return null;

  function close() {
    setShown(null);
    setAnswered(null);
    setNumber("");
    void queryClient.invalidateQueries({ queryKey: ["device-join-requests"] });
    void queryClient.invalidateQueries({ queryKey: ["account-devices"] });
  }

  async function answer(withNumber: string | null) {
    if (!ask) return;
    setShown(ask);
    setBusy(true);
    try {
      const joined = await deviceJoinAnswer(ask.request, withNumber);
      setAnswered(joined ? { kind: "joined", name: joined } : { kind: "declined" });
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      const message = raw.startsWith("[mismatch]")
        ? t("hub.join.mismatch", { name: ask.name })
        : raw.startsWith("[paused]")
          ? t("hub.join.paused")
          : raw.startsWith("[gone]")
            ? t("hub.join.gone")
            : raw.replace(/^\[[a-z_]+\]\s*/, "");
      setAnswered({ kind: "failed", message });
    } finally {
      setBusy(false);
    }
  }

  const digits = number.replace(/\D/g, "");
  const Icon = answered?.kind === "failed" ? ShieldAlert : answered?.kind === "joined" ? Check : MonitorSmartphone;

  return (
    <div className="modal-backdrop">
      <div
        role="dialog"
        aria-labelledby="join-request-title"
        className="modal-panel max-w-md p-6"
        data-testid="join-request"
      >
        <div className="flex items-start gap-4">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-brand-soft text-brand-text">
            <Icon className="h-5 w-5" />
          </div>
          <div className="min-w-0 flex-1 pt-0.5">
            <h2 id="join-request-title" className="modal-title">
              {answered?.kind === "joined"
                ? t("hub.join.joined", { name: answered.name })
                : answered?.kind === "declined"
                  ? t("hub.join.declined")
                  : t("hub.join.title", { name: ask.name })}
            </h2>
            <p className="mt-1.5 text-sm leading-relaxed text-fg-muted">
              {answered
                ? answered.kind === "failed"
                  ? answered.message
                  : answered.kind === "joined"
                    ? t("hub.join.joinedBody")
                    : t("hub.join.declinedBody")
                : t(ask.kind === "phone" ? "hub.join.bodyPhone" : "hub.join.bodyComputer", { name: ask.name })}
            </p>
          </div>
        </div>

        {answered ? (
          <div className="mt-6 flex justify-end">
            <button onClick={close} className="btn-primary" data-testid="join-request-done">
              {t("common.done")}
            </button>
          </div>
        ) : (
          <form
            className="mt-5"
            onSubmit={(e) => {
              e.preventDefault();
              if (digits.length === 2) void answer(digits);
            }}
          >
            <input
              value={number}
              onChange={(e) => setNumber(e.target.value.replace(/\D/g, "").slice(0, 2))}
              inputMode="numeric"
              autoComplete="one-time-code"
              aria-label={t("hub.join.numberLabel")}
              placeholder="00"
              className="input mx-auto block w-28 text-center font-mono text-3xl tracking-[0.3em]"
              autoFocus
              data-testid="join-request-number"
            />
            <div className="mt-6 flex justify-between gap-2">
              <button
                type="button"
                onClick={() => void answer(null)}
                disabled={busy}
                className="btn-secondary"
                data-testid="join-request-not-me"
              >
                {t("hub.join.notMe")}
              </button>
              <button
                type="submit"
                disabled={digits.length !== 2 || busy}
                className="btn-primary"
                data-testid="join-request-approve"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("hub.join.approve")}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
