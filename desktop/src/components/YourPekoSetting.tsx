import { useTranslation } from "react-i18next";

import { useYourPeko } from "../hooks/usePekoBeside";
import { setYourPeko } from "../lib/pekoBeside";
import { pekoIdentity, pekoTitle } from "../lib/pekoIdentity";
import PekoAvatar from "./peko/PekoAvatar";

/**
 * Your peko (runtime ADR-155 §2b): the one that stands beside every
 * chat of yours unless you put another there. Left alone it is the peko
 * you talked with last. Kept in this window, like the theme: it is how
 * the app opens, not something the engine knows.
 */
export default function YourPekoSetting({ className }: { className?: string }) {
  const { t } = useTranslation();
  const { yours, pekos, chosen } = useYourPeko();
  // With no peko on this computer there is nothing to choose.
  if (pekos.length === 0 || !yours) return null;
  return (
    <div className={className} data-testid="your-peko-setting">
      <label htmlFor="settings-your-peko">
        <span className="h-section block">{t("chat.panel.yoursTitle")}</span>
        <span className="field-hint mt-0.5 block">{t("chat.panel.yoursHint")}</span>
      </label>
      <div className="mt-3 flex items-center gap-2">
        <PekoAvatar peko={pekoIdentity(yours)} size="md" />
        <select
          id="settings-your-peko"
          value={chosen ?? ""}
          onChange={(e) => setYourPeko(e.target.value || null)}
          className="select input-sm flex-1"
          data-testid="your-peko-select"
        >
          <option value="">{t("chat.panel.yoursAuto")}</option>
          {pekos.map((p) => (
            <option key={p.name} value={p.name}>
              {pekoTitle(p)}
            </option>
          ))}
        </select>
      </div>
    </div>
  );
}
