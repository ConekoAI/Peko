import { ArrowDown } from "lucide-react";
import { useTranslation } from "react-i18next";

/**
 * Back to the newest message, shown while you read further up a
 * conversation. Sits at the bottom of the message list, just above the
 * composer; its parent must be positioned.
 */
export default function JumpToLatest({ onClick }: { onClick: () => void }) {
  const { t } = useTranslation();
  return (
    <button
      type="button"
      onClick={onClick}
      data-testid="jump-to-latest"
      className="absolute bottom-3 left-1/2 z-10 inline-flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-line bg-surface-card px-3 py-1.5 text-xs text-fg-soft shadow-pop transition-colors hover:bg-surface-sunken hover:text-fg"
    >
      <ArrowDown className="h-3.5 w-3.5" />
      {t("common.jumpToLatest")}
    </button>
  );
}
