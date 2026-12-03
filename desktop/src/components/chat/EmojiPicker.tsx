import { useCallback, useRef, useState } from "react";
import { Smile } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useDismiss } from "../../hooks/useDismiss";
import { EMOJI_GROUPS } from "../../lib/emoji";

/**
 * The composer's emoji button. It opens a small sheet of emoji, in a
 * few named groups, above the button; choosing one hands it to the
 * composer (which puts it where the caret is) and closes the sheet.
 */
export default function EmojiPicker({
  onPick,
  className = "",
}: {
  onPick: (emoji: string) => void;
  /** Classes for the button. */
  className?: string;
}) {
  const { t } = useTranslation();
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(rootRef, open, close);

  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        aria-label={t("chat.emoji.label")}
        title={t("chat.emoji.label")}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((shown) => !shown)}
        className={`btn-icon ${className}`}
      >
        <Smile className="h-4 w-4" />
      </button>
      {open && (
        <div
          role="dialog"
          aria-label={t("chat.emoji.label")}
          data-testid="emoji-picker"
          className="popover absolute bottom-full right-0 z-20 mb-2 max-h-72 w-[19rem] overflow-y-auto p-2"
        >
          {EMOJI_GROUPS.map((group) => (
            <section key={group.id} className="mb-2 last:mb-0">
              <h3 className="eyebrow px-1 pb-1">{t(`chat.emoji.groups.${group.id}`)}</h3>
              <div className="grid grid-cols-8 gap-0.5">
                {group.emoji.map((emoji) => (
                  <button
                    key={emoji}
                    type="button"
                    onClick={() => {
                      close();
                      onPick(emoji);
                    }}
                    className="flex h-8 w-8 items-center justify-center rounded-lg text-lg leading-none transition-colors hover:bg-surface-sunken"
                  >
                    {emoji}
                  </button>
                ))}
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}
