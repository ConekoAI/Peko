import { useId, useEffect, useMemo, useRef, useState } from "react";
import { Loader2, Search, X } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { channelSearch } from "../../lib/api";
import { useDismiss } from "../../hooks/useDismiss";
import { currentLocale } from "../../i18n";

/** A message as search shows it. */
export interface SearchMessage {
  msgId?: string;
  /** Who wrote it, as the conversation names them (an address). */
  author: string;
  text: string;
  at?: string;
}

/** The fewest letters searched for. */
const MIN_QUERY = 2;
/** The most results listed. */
const LIMIT = 50;

/** The text around the first match, with the match marked. */
function Snippet({ text, query }: { text: string; query: string }) {
  const at = text.toLowerCase().indexOf(query.toLowerCase());
  if (at < 0) return <>{text.slice(0, 140)}</>;
  const start = Math.max(0, at - 40);
  const end = Math.min(text.length, at + query.length + 80);
  return (
    <>
      {start > 0 && "…"}
      {text.slice(start, at)}
      <mark className="rounded bg-lime-soft px-0.5 text-fg">{text.slice(at, at + query.length)}</mark>
      {text.slice(at + query.length, end)}
      {end < text.length && "…"}
    </>
  );
}

/**
 * Search the messages of the chat on screen, from its header. A
 * conversation kept on this computer is searched whole by the engine; one
 * that is not (`channelId` absent: a peko on another computer) is searched
 * in what is loaded. Choosing a result goes to the message.
 */
export default function ChatSearch({
  name,
  channelId,
  runtimeId,
  loaded,
  nameOf,
  onJump,
}: {
  /** Who or what the chat is with, for the field's placeholder. */
  name: string;
  channelId?: string;
  runtimeId?: string;
  /** The messages on screen, searched when the engine cannot be asked. */
  loaded?: SearchMessage[];
  nameOf: (author: string) => string;
  onJump: (msgId: string) => void;
}) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [cursor, setCursor] = useState(-1);
  useEffect(() => {
    function focus(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== "f" || e.defaultPrevented || e.isComposing)
        return;
      if (document.querySelector(".modal-backdrop, [aria-modal=true], dialog[open]")) return;
      e.preventDefault();
      input.current?.focus();
      input.current?.select();
      setOpen(true);
    }
    document.addEventListener("keydown", focus);
    return () => document.removeEventListener("keydown", focus);
  }, []);
  useEffect(() => {
    if (open && cursor >= 0)
      document.getElementById(listId + "-" + cursor)?.scrollIntoView?.({ block: "nearest" });
  }, [cursor, open, listId]);
  useDismiss(ref, open, () => setOpen(false));

  // Search once typing rests.
  useEffect(() => {
    const timer = setTimeout(() => setQuery(text.trim()), 250);
    return () => clearTimeout(timer);
  }, [text]);
  // Another chat starts with an empty field.
  useEffect(() => {
    setCursor(-1);
    setText("");
    setQuery("");
    setOpen(false);
  }, [channelId, name]);

  const searching = query.length >= MIN_QUERY;
  const engine = useQuery({
    queryKey: ["channel-search", channelId, runtimeId ?? "local", query],
    queryFn: () => channelSearch(channelId as string, query, runtimeId, LIMIT),
    enabled: searching && !!channelId,
    staleTime: 15_000,
    retry: false,
  });

  const results = useMemo<SearchMessage[]>(() => {
    if (!searching) return [];
    const found: SearchMessage[] = channelId
      ? (engine.data ?? []).flatMap((e) =>
          e.kind === "posted" && !e.react && e.text
            ? [{ msgId: e.msg_id, author: e.author, text: e.text, at: e.at }]
            : [],
        )
      : (loaded ?? []).filter((m) => m.text.toLowerCase().includes(query.toLowerCase()));
    return [...found].sort((a, b) => (b.at ?? "").localeCompare(a.at ?? "")).slice(0, LIMIT);
  }, [searching, channelId, engine.data, loaded, query]);

  const label = t("chat.search.placeholder", { name });
  const visible = open && searching && text.trim() === query;
  function choose(m: SearchMessage) {
    if (!m.msgId) return;
    setOpen(false);
    input.current?.blur();
    onJump(m.msgId);
  }
  return (
    <div
      ref={ref}
      className="relative"
      data-testid="chat-search"
      onBlur={(e) => {
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
    >
      <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-fg-subtle" />
      <input
        type="search"
        ref={input}
        aria-controls={visible ? listId : undefined}
        aria-activedescendant={visible && results[cursor] ? listId + "-" + cursor : undefined}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Escape") {
            e.preventDefault();
            setOpen(false);
            input.current?.blur();
          }
          if (!visible || !results.length) return;
          if (e.key === "Enter") {
            const selected = results[cursor] ?? results.find((r) => !!r.msgId);
            if (selected) choose(selected);
          } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            const step = e.key === "ArrowDown" ? 1 : -1;
            let i = cursor < 0 && step < 0 ? 0 : cursor;
            for (let n = 0; n < results.length; n++) {
              i = (i + step + results.length) % results.length;
              if (results[i].msgId) {
                setCursor(i);
                break;
              }
            }
          }
        }}
        value={text}
        onChange={(e) => {
          setCursor(-1);
          setText(e.target.value);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        placeholder={label}
        aria-label={label}
        className="input w-44 select-text py-1.5 pl-8 pr-7 text-xs transition-[width] focus:w-60 [&::-webkit-search-cancel-button]:hidden"
      />
      {text && (
        <button
          type="button"
          onClick={() => {
            setCursor(-1);
            input.current?.focus();
            setText("");
            setQuery("");
          }}
          className="absolute right-1.5 top-1/2 -translate-y-1/2 rounded p-0.5 text-fg-subtle hover:text-fg"
          aria-label={t("common.clear")}
          title={t("common.clear")}
        >
          <X className="h-3.5 w-3.5" />
        </button>
      )}

      {visible && (
        <div
          id={listId}
          role="listbox"
          aria-label={label}
          className="popover absolute right-0 top-full z-40 mt-2 max-h-[min(28rem,70vh)] w-96 select-none overflow-y-auto"
          data-testid="chat-search-results"
        >
          {channelId && engine.isPending ? (
            <p className="flex items-center gap-2 px-3 py-4 text-xs text-fg-muted">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              {t("common.loading")}
            </p>
          ) : engine.isError ? (
            <p role="alert" className="px-3 py-4 text-xs text-danger">
              {engine.error instanceof Error ? engine.error.message : String(engine.error)}
            </p>
          ) : results.length === 0 ? (
            <p className="px-3 py-4 text-sm text-fg-muted">{t("chat.search.empty")}</p>
          ) : (
            results.map((m, i) => (
              <button
                key={m.msgId ?? `${m.at}#${i}`}
                type="button"
                role="option"
                id={listId + "-" + i}
                aria-selected={cursor === i}
                tabIndex={-1}
                onPointerMove={() => setCursor(i)}
                disabled={!m.msgId}
                onClick={() => choose(m)}
                className="block w-full rounded-lg px-2.5 py-2 text-left transition-colors aria-selected:bg-brand-soft"
              >
                <span className="flex items-baseline justify-between gap-3">
                  <span className="truncate text-xs font-semibold text-fg">{nameOf(m.author)}</span>
                  {m.at && (
                    <span className="shrink-0 text-2xs text-fg-subtle">
                      {new Date(m.at).toLocaleString(currentLocale(), {
                        dateStyle: "medium",
                        timeStyle: "short",
                      })}
                    </span>
                  )}
                </span>
                <span className="mt-0.5 line-clamp-2 break-words text-xs text-fg-soft">
                  <Snippet text={m.text} query={query} />
                </span>
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}
