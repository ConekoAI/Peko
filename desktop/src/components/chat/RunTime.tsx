import { currentLocale } from "../../i18n";
import { messageDate } from "../../lib/messageRuns";

/**
 * Where the face would be on a message that continues its author's run
 * (`lib/messageRuns`): its time, shown while the pointer is on it.
 */
export default function RunTime({ at, compact = false }: { at?: string; compact?: boolean }) {
  const date = messageDate(at);
  return (
    // As wide as the face it stands in for, so the text column holds.
    <div className={`flex shrink-0 justify-center pt-0.5 ${compact ? "w-6" : "w-8"}`}>
      {date && (
        <time
          dateTime={date.toISOString()}
          className="whitespace-nowrap text-[10px] leading-5 tabular-nums text-fg-subtle opacity-0 transition-opacity group-hover:opacity-100"
        >
          {date.toLocaleTimeString(currentLocale(), { hour: "numeric", minute: "2-digit" })}
        </time>
      )}
    </div>
  );
}
