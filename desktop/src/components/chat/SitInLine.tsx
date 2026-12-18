import { useTranslation } from "react-i18next";

import { usePekoDirectory } from "../../hooks/usePekoDirectory";
import type { SitInMark } from "../../lib/api";
import { pekoIdentity } from "../../lib/pekoIdentity";
import PekoAvatar from "../peko/PekoAvatar";

/**
 * In a conversation's header, after what it says under the name: which
 * of your pekos sits in here (runtime ADR-155 D4), its face beside its
 * name. Choosing it opens the dialog that changes or stops that. Only
 * you see it: the other people in the conversation are told nothing.
 */
export default function SitInLine({ mark, onOpen }: { mark: SitInMark; onOpen?: () => void }) {
  const { t } = useTranslation();
  const directory = usePekoDirectory();
  const who = directory.resolve(`principal:local:${mark.localId}`);
  const name = who.peko ? who.label : mark.name;
  return (
    <>
      <span aria-hidden className="shrink-0">
        ·
      </span>
      <button
        type="button"
        onClick={onOpen}
        disabled={!onOpen}
        data-testid="sit-in-line"
        // The header's own click is under this one.
        className="pointer-events-auto inline-flex min-w-0 items-center gap-1 rounded transition-colors enabled:hover:text-fg"
      >
        <PekoAvatar peko={who.peko ?? pekoIdentity({ name: mark.name })} size="xs" />
        <span className="truncate">{t("chat.sitIn.sitting", { name })}</span>
      </button>
    </>
  );
}
