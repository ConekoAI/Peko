import { useState } from "react";
import { useTranslation } from "react-i18next";

import PekoAvatar from "./PekoAvatar";
import PekoProfileModal from "../modals/PekoProfileModal";
import type { PekoIdentity } from "../../lib/pekoIdentity";

/**
 * A peko's face in a chat that opens its profile card beside it, as a
 * person's face does (`PersonFaceButton`). A peko on another computer has
 * its own profile, which opens in the middle of the window.
 */
export default function PekoFaceButton({
  peko,
  principalName,
  runtimeId,
}: {
  peko: PekoIdentity;
  principalName: string;
  /** Where it runs: `local` (default), or the runtime of a peko elsewhere. */
  runtimeId?: string;
}) {
  const { t } = useTranslation();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  return (
    <>
      <button
        type="button"
        onClick={(e) => {
          const at = e.currentTarget;
          setAnchor((was) => (was ? null : at));
        }}
        aria-expanded={!!anchor}
        className="shrink-0 rounded-full transition-opacity hover:opacity-80"
        aria-label={t("peko.remote.profileLabel", { name: principalName })}
        data-testid="peko-face"
      >
        <PekoAvatar peko={peko} size="md" />
      </button>
      {anchor && (
        <PekoProfileModal
          open
          principalName={principalName}
          runtimeId={runtimeId}
          anchor={anchor}
          onClose={() => setAnchor(null)}
        />
      )}
    </>
  );
}
