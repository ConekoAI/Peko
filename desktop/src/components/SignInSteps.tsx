import { useState } from "react";
import { useTranslation } from "react-i18next";
import { KeyRound, Loader2, MonitorSmartphone, RotateCcw, X } from "lucide-react";

import type { usePekohubSignIn } from "../hooks/usePekohubSignIn";

/**
 * The steps of a sign-in after the browser (runtime ADR-151 D2, D3, D5):
 * whether this folder's pekos come along, then approval on a device already
 * on the account's list, by the number shown here (ADR-153; a code from an
 * older device, or the recovery key, instead). Nothing is kept
 * until that step is done; closing stops the sign-in. Once signed in, an
 * account with no recovery key is offered one, shown once.
 */
export default function SignInSteps({
  signIn,
  onKeepHere,
}: {
  signIn: ReturnType<typeof usePekohubSignIn>;
  /**
   * D5's other answer: keep this folder's pekos here and sign the account
   * in on a folder of its own. Absent where that cannot be offered.
   */
  onKeepHere?: () => void;
}) {
  const { t } = useTranslation();
  const [code, setCode] = useState("");
  const [useKey, setUseKey] = useState(false);
  const [typedKey, setTypedKey] = useState("");
  const { step, state, busy, error } = signIn;
  if (
    step !== "decide" &&
    step !== "approve" &&
    step !== "startOver" &&
    step !== "startingOver" &&
    step !== "code" &&
    step !== "recoveryOffer" &&
    step !== "recoveryShown"
  ) {
    return null;
  }
  const who = state?.handle ? `@${state.handle}` : t("hub.signIn.yourAccount");
  const recovery = step === "recoveryOffer" || step === "recoveryShown";
  const devices = (state?.devices ?? []).map((d) => d.name);
  const dueDate = state?.dueAt ? new Date(state.dueAt).toLocaleDateString() : "";
  const title =
    step === "decide"
      ? t("hub.signIn.decideTitle", { who })
      : step === "approve"
        ? t("hub.signIn.approveTitle")
        : step === "startOver"
          ? t("hub.signIn.startOverTitle")
        : step === "startingOver"
          ? t("hub.signIn.startingOverTitle", { date: dueDate })
        : step === "code"
        ? t("hub.signIn.codeTitle", { who })
        : step === "recoveryOffer"
          ? t("hub.signIn.recoveryOfferTitle")
          : t("hub.signIn.recoveryShownTitle");
  const body =
    step === "decide"
      ? t("hub.signIn.decideBody", { who })
      : step === "startOver"
        ? t("hub.signIn.startOverBody")
        : step === "startingOver"
          ? t("hub.signIn.startingOverBody")
        : step === "approve"
        ? devices.length > 0
          ? t("hub.signIn.approveBodyOn", { devices: devices.join(", "), who })
          : t("hub.signIn.approveBody", { who })
        : step === "code"
        ? useKey
          ? t("hub.signIn.recoveryUseBody")
          : t("hub.signIn.codeBody", { who })
        : step === "recoveryOffer"
          ? t("hub.signIn.recoveryOfferBody")
          : t("hub.signIn.recoveryShownBody");
  const Icon = recovery || useKey ? KeyRound : MonitorSmartphone;

  return (
    <div className="modal-backdrop">
      <div
        role="dialog"
        aria-labelledby="sign-in-steps-title"
        className="modal-panel max-w-md p-6"
        data-testid={`sign-in-step-${step}`}
      >
        <div className="flex items-start gap-4">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-brand-soft text-brand-text">
            <Icon className="h-5 w-5" />
          </div>
          <div className="min-w-0 flex-1 pt-0.5">
            <h2 id="sign-in-steps-title" className="modal-title">
              {title}
            </h2>
            <p className="mt-1.5 text-sm leading-relaxed text-fg-muted">{body}</p>
          </div>
          {step !== "recoveryShown" && (
            <button
              onClick={() => void signIn.cancel()}
              aria-label={t("common.close")}
              title={t("common.close")}
              className="btn-icon -mr-2 -mt-2"
            >
              <X className="h-4 w-4" />
            </button>
          )}
        </div>

        {step === "approve" && (
          <div className="mt-5" data-testid="sign-in-approve">
            {state?.ended ? (
              <>
                <p className="rounded-lg bg-surface-sunken px-3 py-2 text-sm text-fg" role="status">
                  {state.ended}
                </p>
                <button
                  onClick={() => void signIn.askAgain()}
                  disabled={busy}
                  className="btn-primary mt-4 w-full justify-center"
                  data-testid="sign-in-ask-again"
                >
                  {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4" />}
                  {t("hub.signIn.askAgain")}
                </button>
              </>
            ) : (
              <>
                <div
                  className="text-center font-mono text-5xl font-semibold tracking-[0.2em] text-fg"
                  aria-label={t("hub.signIn.numberLabel")}
                  data-testid="sign-in-number"
                >
                  {state?.number ?? "··"}
                </div>
                <p className="mt-3 flex items-center justify-center gap-2 text-xs text-fg-muted">
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  {t("hub.signIn.waitingForApproval")}
                </p>
              </>
            )}
            {error && (
              <p className="mt-2 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="mt-5 flex items-center justify-between gap-2">
              <div className="flex flex-col items-start gap-1">
                <button
                  type="button"
                  onClick={() => signIn.switchToCode()}
                  className="text-xs text-brand-text hover:underline"
                  data-testid="sign-in-use-code"
                >
                  {t("hub.signIn.noRequest")}
                </button>
                <button
                  type="button"
                  onClick={() => signIn.confirmStartOver()}
                  className="text-xs text-fg-muted hover:underline"
                  data-testid="sign-in-no-devices"
                >
                  {t("hub.signIn.noDevices")}
                </button>
              </div>
              <button type="button" onClick={() => void signIn.cancel()} className="btn-secondary">
                {t("common.cancel")}
              </button>
            </div>
          </div>
        )}

        {step === "startOver" && (
          <div className="mt-6" data-testid="sign-in-start-over">
            {error && (
              <p className="mb-2 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <button type="button" onClick={() => signIn.backToApproval()} className="btn-secondary">
                {t("common.back")}
              </button>
              <button
                type="button"
                onClick={() => void signIn.startOver()}
                disabled={busy}
                className="btn-danger"
                data-testid="sign-in-start-over-go"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("hub.signIn.startOver")}
              </button>
            </div>
          </div>
        )}

        {step === "startingOver" && (
          <div className="mt-6" data-testid="sign-in-starting-over">
            {error && (
              <p className="mb-2 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => void signIn.stopStartOver()}
                disabled={busy}
                className="btn-secondary"
                data-testid="sign-in-starting-over-stop"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("hub.signIn.dontStartOver")}
              </button>
              <button
                type="button"
                onClick={() => void signIn.cancel()}
                disabled={busy}
                className="btn-primary"
                data-testid="sign-in-starting-over-done"
              >
                {t("common.done")}
              </button>
            </div>
          </div>
        )}

        {step === "code" && (
          <form
            className="mt-4"
            onSubmit={(e) => {
              e.preventDefault();
              if (useKey) {
                if (typedKey.trim()) void signIn.submitRecoveryKey(typedKey.trim());
              } else if (code.trim()) {
                void signIn.submitCode(code.trim());
              }
            }}
          >
            {useKey ? (
              <textarea
                value={typedKey}
                onChange={(e) => setTypedKey(e.target.value)}
                aria-label={t("hub.signIn.recoveryKeyLabel")}
                className="input h-20 w-full resize-none font-mono uppercase"
                autoCapitalize="characters"
                autoFocus
                spellCheck={false}
                data-testid="sign-in-recovery-key"
              />
            ) : (
              <input
                value={code}
                onChange={(e) => setCode(e.target.value)}
                placeholder={t("settings.devices.codePlaceholder")}
                aria-label={t("settings.devices.codeLabel")}
                className="input w-full font-mono uppercase"
                autoCapitalize="characters"
                autoFocus
                spellCheck={false}
                data-testid="sign-in-code"
              />
            )}
            <button
              type="button"
              onClick={() => setUseKey((v) => !v)}
              className="mt-2 text-xs text-brand-text hover:underline"
              data-testid="sign-in-use-recovery"
            >
              {useKey ? t("hub.signIn.useCode") : t("hub.signIn.useRecoveryKey")}
            </button>
            {error && (
              <p className="mt-2 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="mt-6 flex justify-end gap-2">
              <button type="button" onClick={() => void signIn.cancel()} className="btn-secondary">
                {t("common.cancel")}
              </button>
              <button
                type="submit"
                disabled={!(useKey ? typedKey : code).trim() || busy}
                className="btn-primary"
                data-testid="sign-in-code-go"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {busy ? t("hub.signIn.adding") : t("hub.signIn.add")}
              </button>
            </div>
          </form>
        )}

        {step === "decide" && (
          <>
            {error && (
              <p className="mt-3 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="mt-6 flex flex-wrap justify-end gap-2">
              <button onClick={() => void signIn.cancel()} className="btn-secondary">
                {t("common.cancel")}
              </button>
              {onKeepHere && (
                <button
                  onClick={onKeepHere}
                  disabled={busy}
                  className="btn-secondary"
                  data-testid="sign-in-keep-here"
                >
                  {t("hub.signIn.keepHere")}
                </button>
              )}
              <button
                onClick={() => void signIn.bring()}
                disabled={busy}
                className="btn-primary"
                data-testid="sign-in-bring"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("hub.signIn.bring")}
              </button>
            </div>
          </>
        )}

        {step === "recoveryOffer" && (
          <>
            {error && (
              <p className="mt-3 text-xs text-danger" role="alert">
                {error}
              </p>
            )}
            <div className="mt-6 flex justify-end gap-2">
              <button onClick={() => void signIn.cancel()} className="btn-secondary">
                {t("hub.signIn.notNow")}
              </button>
              <button
                onClick={() => void signIn.makeRecoveryKey()}
                disabled={busy}
                className="btn-primary"
                data-testid="sign-in-make-recovery"
              >
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("hub.signIn.makeRecoveryKey")}
              </button>
            </div>
          </>
        )}

        {step === "recoveryShown" && signIn.recoveryKey && (
          <>
            <p
              className="mt-4 select-all break-all rounded-md bg-surface-sunken p-3 font-mono text-sm tracking-wide text-fg"
              data-testid="sign-in-recovery-shown"
            >
              {signIn.recoveryKey}
            </p>
            <div className="mt-6 flex justify-end">
              <button
                onClick={() => void signIn.cancel()}
                className="btn-primary"
                data-testid="sign-in-recovery-done"
              >
                {t("hub.signIn.wroteItDown")}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
