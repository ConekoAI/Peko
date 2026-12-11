import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, MonitorSmartphone, X } from "lucide-react";

import type { usePekohubSignIn } from "../hooks/usePekohubSignIn";

/**
 * The steps of a sign-in after the browser (runtime ADR-151 D2, D5):
 * whether this folder's pekos come along, then a code from a device
 * already on the account's list. Nothing is kept until the last step is
 * done; closing stops the sign-in.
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
  const { step, state, busy, error } = signIn;
  if (step !== "decide" && step !== "code") return null;
  const who = state?.handle ? `@${state.handle}` : t("hub.signIn.yourAccount");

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
            <MonitorSmartphone className="h-5 w-5" />
          </div>
          <div className="min-w-0 flex-1 pt-0.5">
            <h2 id="sign-in-steps-title" className="modal-title">
              {step === "decide"
                ? t("hub.signIn.decideTitle", { who })
                : t("hub.signIn.codeTitle", { who })}
            </h2>
            <p className="mt-1.5 text-sm leading-relaxed text-fg-muted">
              {step === "decide"
                ? t("hub.signIn.decideBody", { who })
                : t("hub.signIn.codeBody", { who })}
            </p>
          </div>
          <button
            onClick={() => void signIn.cancel()}
            aria-label={t("common.close")}
            title={t("common.close")}
            className="btn-icon -mr-2 -mt-2"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {step === "code" && (
          <form
            className="mt-4"
            onSubmit={(e) => {
              e.preventDefault();
              if (code.trim()) void signIn.submitCode(code.trim());
            }}
          >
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
                disabled={!code.trim() || busy}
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
      </div>
    </div>
  );
}
