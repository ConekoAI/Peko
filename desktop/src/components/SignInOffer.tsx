import { LogIn } from "lucide-react";
import { useTranslation } from "react-i18next";

import { requestPekohubSignIn } from "../lib/pekohubSignIn";

/**
 * Where something needs a PekoHub account and this computer is signed
 * out: say what signing in is for, and offer it, in place of an error
 * after the fact.
 */
export default function SignInOffer({ why, onAsked }: { why: string; onAsked?: () => void }) {
  const { t } = useTranslation();
  return (
    <div className="space-y-2" data-testid="sign-in-offer">
      <p className="text-xs text-fg-muted">{why}</p>
      <button
        type="button"
        className="btn-primary btn-sm"
        onClick={() => {
          onAsked?.();
          requestPekohubSignIn();
        }}
      >
        <LogIn className="h-3.5 w-3.5" />
        {t("hub.menu.signInWith")}
      </button>
    </div>
  );
}
