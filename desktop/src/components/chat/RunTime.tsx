import { currentLocale } from "../../i18n";
import { messageDate } from "../../lib/messageRuns";

/**
 * Where the face would be on a message that continues its author's run
 * (`lib/messageRuns`): its time, shown while the pointer is on it.
 */
export default function RunTime({ at }: { at?: string }) {
  const date = messageDate(at);
  return (
    <div className="flex w-8 shrink-0 justify-center pt-0.5">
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
