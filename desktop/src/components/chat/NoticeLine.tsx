import type { PostNotice } from "../../types";
import { currentLocale } from "../../i18n";
import { noticeText } from "../../lib/notice";

/**
 * A post the runtime wrote in a peko's place, shown as a line from Peko
 * itself: no face, nothing to reply or react to. `from` names the peko
 * whose computer wrote it, so a notice from someone else's computer never
 * reads as your own Peko speaking (runtime ADR-158 D3).
 */
export default function NoticeLine({
  notice,
  text,
  at,
  from,
}: {
  notice: PostNotice;
  /** The post's own text, shown when the app has no words for the code. */
  text: string;
  /** RFC 3339. */
  at?: string;
  /** The peko the notice is about, when it may be another computer's. */
  from?: string;
}) {
  const time = at ? new Date(at) : null;
  return (
    <div
      className="flex flex-wrap items-baseline justify-center gap-x-2 px-6 py-1 text-center text-xs text-fg-subtle"
      data-testid="notice-line"
      data-notice={notice.code}
    >
      {from && (
        <span className="shrink-0 font-medium text-fg-muted" data-testid="notice-from">
          {from}
        </span>
      )}
      <span className="min-w-0 break-words text-fg-muted">{noticeText(notice, text)}</span>
      {time && !Number.isNaN(time.getTime()) && (
        <span className="shrink-0">· {time.toLocaleString(currentLocale())}</span>
      )}
    </div>
  );
}
