import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, LogIn, ShieldAlert } from "lucide-react";

import { avatarPreset } from "../../lib/avatarPresets";
import TitleBar from "../TitleBar";
import SignInSteps from "../SignInSteps";
import { usePekohubSignIn } from "../../hooks/usePekohubSignIn";
import { personLogOut, personUseLocal } from "../../lib/api";

/**
 * Runtime ADR-151 §7 A3: who uses Peko on this computer. Shown after
 * someone logs out, and at start while nobody is logged in. Signing in
 * opens the account's own place (A2); *Use without an account* opens the
 * no-account person's. Until one of them is done the engine stays
 * stopped, so a sign-in that stops part-way leaves nobody logged in.
 */
export default function SignInScreen({
  onDone,
  because = null,
}: {
  onDone: () => void;
  /** Runtime ADR-151 §9: why the engine signed this person out, if it did. */
  because?: string | null;
}) {
  const { t } = useTranslation();
  const flow = usePekohubSignIn();
  const [local, setLocal] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const started = useRef(false);
  const finished = useRef(false);

  const finish = () => {
    if (finished.current) return;
    finished.current = true;
    onDone();
  };

  // Signed in, and anything shown after it (the recovery key) closed.
  const signedIn = flow.state?.state === "signedIn" && flow.step === "idle" && !flow.busy;
  useEffect(() => {
    if (signedIn) finish();
  });

  // A sign-in that failed after its place opened: nobody is logged in.
  const failedAt = flow.step === "idle" ? flow.error : null;
  useEffect(() => {
    if (failedAt && started.current) void personLogOut().catch(() => undefined);
  }, [failedAt]);

  const signIn = () => {
    started.current = true;
    void flow.signIn();
  };

  // Closing the steps after the browser: once signed in, that only closes
  // what came after it (the recovery key offer), and the person goes on;
  // before, the sign-in stopped, and nobody is logged in.
  const steps = {
    ...flow,
    cancel: async () => {
      const done = flow.state?.state === "signedIn";
      await flow.cancel();
      if (done) finish();
      else await personLogOut().catch(() => undefined);
    },
  };

  const useLocal = async () => {
    setLocal(true);
    setLocalError(null);
    try {
      await personUseLocal();
      finish();
    } catch (err) {
      setLocalError(err instanceof Error ? err.message : String(err));
    } finally {
      setLocal(false);
    }
  };

  const error = failedAt ?? localError;
  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden bg-surface-rail" data-testid="sign-in-screen">
      <TitleBar />
      <div className="flex min-h-0 flex-1 overflow-auto p-6">
        <div className="m-auto flex w-full max-w-[440px] animate-scale-in flex-col items-center rounded-2xl border border-line bg-surface-card px-10 py-10 text-center">
          <div className="flex -space-x-2" aria-hidden>
            {["hedgehog", "tortoise", "aloe"].map(face => (
              <img key={face} src={avatarPreset("garden:" + face)?.src} alt=""
                className="size-12 rounded-full ring-[3px] ring-surface-card" />
            ))}
          </div>
          <h1 className="mt-5 text-2xl font-semibold tracking-tight text-fg">{t("setup.signInScreen.title")}</h1>
          <p className="mt-2 text-sm leading-relaxed text-fg-muted">{t("setup.signInScreen.body")}</p>
          {because && !flow.signingIn && (
            <p className="note-warn mt-5 text-left" role="status" data-testid="sign-in-screen-because">
              <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
              {because === "forgotten"
                ? t("setup.signInScreen.because.forgotten")
                : because === "off_list"
                  ? t("setup.signInScreen.because.off_list")
                  : t("setup.signInScreen.because.not_on_list")}
            </p>
          )}

          <button
            type="button"
            className="btn-primary mt-8 h-10 w-full justify-center"
            onClick={signIn}
            disabled={local}
            data-testid="sign-in-screen-sign-in"
            autoFocus
          >
            {flow.signingIn ? <Loader2 className="h-4 w-4 animate-spin" /> : <LogIn className="h-4 w-4" />}
            {flow.signingIn ? t("hub.menu.signInAgain") : t("hub.menu.signInWith")}
          </button>
          <p className="field-hint mt-2">
            {flow.signingIn ? t("hub.menu.waiting") : t("setup.account.opens")}
          </p>

          <button
            type="button"
            className="btn-secondary mt-6 h-10 w-full justify-center"
            onClick={() => void useLocal()}
            disabled={local || flow.signingIn || flow.busy}
            data-testid="sign-in-screen-local"
          >
            {local && <Loader2 className="h-4 w-4 animate-spin" />}
            {t("setup.signInScreen.local")}
          </button>
          <p className="field-hint mt-2">{t("setup.signInScreen.localHint")}</p>

          {error && (
            <p className="note-danger mt-6 text-left" role="alert">
              <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
              {error}
            </p>
          )}
        </div>
      </div>
      <SignInSteps signIn={steps} onKeepHere={() => void flow.keepHere()} />
    </div>
  );
}
