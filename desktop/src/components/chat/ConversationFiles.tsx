import { useMemo, useRef, useState } from "react";
import { FileText, Files, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { currentLocale } from "../../i18n";
import { useDismiss } from "../../hooks/useDismiss";
import { messageTime } from "../../lib/format";

interface Entry {
  msgId?: string;
  at?: string;
  attachments?: readonly { name: string }[] | null;
}

/** Index only messages already visible to the reader. A choice goes to
 * the post, keeping file handling and page permissions in the thread. */
export default function ConversationFiles({
  messages,
  onJump,
}: {
  messages: Entry[];
  onJump: (msgId: string) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useDismiss(root, open, () => setOpen(false));

  const files = useMemo(
    () =>
      messages
        .flatMap(({ msgId, at, attachments }) =>
          msgId && attachments ? attachments.map(({ name }, i) => ({ msgId, at, name, i })) : [],
        )
        .reverse(),
    [messages],
  );
  if (!files.length) return null;
  const matches = files.filter((f) => f.name.toLowerCase().includes(query.trim().toLowerCase()));
  const title = t("sidebar.recentFiles");
  function jump(msgId: string) {
    setOpen(false);
    button.current?.focus();
    onJump(msgId);
  }
  return (
    <div
      ref={root}
      className="relative"
      onBlur={(e) => {
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape") button.current?.focus();
      }}
    >
      <button
        type="button"
        ref={button}
        className={`btn-icon ${open ? "bg-brand-soft text-brand-text" : ""}`}
        aria-label={title}
        title={title}
        aria-expanded={open}
        onClick={() => {
          setQuery("");
          setOpen(!open);
        }}
      >
        <Files className="size-4" />
      </button>
      {open && (
        <section aria-label={title} className="popover absolute right-0 top-full z-40 mt-2 w-80 p-2">
          <div className="flex items-center justify-between px-2 py-2">
            <h3 className="h-section">{title}</h3>
            <span className="badge-neutral">{files.length}</span>
          </div>
          <label className="relative mb-2 block">
            <Search className="absolute left-2.5 top-2 size-4 text-fg-muted" />
            <input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (!e.nativeEvent.isComposing && e.key === "Enter" && matches.length) jump(matches[0].msgId);
              }}
              className="input input-sm h-8 pl-8"
              aria-label={t("common.search")}
              placeholder={t("common.search")}
            />
          </label>
          <div className="max-h-[45vh] overflow-auto">
            {matches.map((f) => (
              <button
                key={f.msgId + ":" + f.i}
                type="button"
                className="menu-item"
                onClick={() => jump(f.msgId)}
              >
                <FileText className="size-4 shrink-0 text-brand-text" />
                <span className="min-w-0">
                  <span className="block truncate">{f.name}</span>
                  <span className="block text-xs text-fg-muted">{messageTime(f.at, currentLocale())}</span>
                </span>
              </button>
            ))}
            {!matches.length && <p className="p-3 text-sm text-fg-muted">{t("chat.search.empty")}</p>}
          </div>
        </section>
      )}
    </div>
  );
}
