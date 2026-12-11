import { PauseCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLocalUserAccount } from "../hooks/usePrincipals";
import { PEKOHUB_SIGN_IN_EVENT } from "../lib/pekohubSignIn";

/**
 * Above every page while this folder's person is signed out (runtime
 * ADR-151 D7): their pekos are paused, and one button signs in again.
 */
export default function SignedOutBanner() {
  const { t } = useTranslation();
  const { data } = useLocalUserAccount();
  if (!data?.signedOut) return null;
  return (
    <div
      role="status"
      data-testid="signed-out-banner"
      className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border border-warn/30 bg-warn-soft px-4 py-2.5 text-sm text-fg"
    >
      <PauseCircle className="h-4 w-4 shrink-0 text-warn" />
      <span className="min-w-0 flex-1">{t("layout.signedOut.body")}</span>
      <button
        type="button"
        className="btn-primary btn-xs"
        onClick={() => window.dispatchEvent(new Event(PEKOHUB_SIGN_IN_EVENT))}
        data-testid="signed-out-banner-sign-in"
      >
        {t("layout.signedOut.signIn")}
      </button>
    </div>
  );
}
