import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { X } from "lucide-react";

type Page = { url: string; state: "live" | "pending" | "hidden" | "offline"; bytes: number };
type Pages = { publishing: boolean; pages: Page[] };
type Change =
  | { command: "page_publish"; args: { path: string; slug?: string; replace?: string } }
  | { command: "page_remove"; args: { address: string } };
type Review = { review: string; digest: string };

// Never pass upload URLs, author scripts or credentials through this dialog.
// The engine reads the attachment again and verifies the digest on confirmation.
export default function PageManager({ path, close }: { path?: string; close: () => void }) {
  const { t } = useTranslation();
  const [pages, setPages] = useState<Pages>();
  const [slug, setSlug] = useState("");
  const [replace, setReplace] = useState("");
  const [pending, setPending] = useState<{ change: Change; check: Review }>();
  const [result, setResult] = useState<Page>();
  const [copied, setCopied] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const lock = useRef(false);
  const title = t(path ? "chat.pages.publish" : "chat.pages.mine");

  useEffect(() => {
    let active = true;
    invoke<Pages>("page_list").then(
      (data) => { if (active) setPages(data); },
      (e) => { if (active) setError(String(e)); },
    );
    return () => { active = false; };
  }, []);

  async function submit(change: Change, digest?: string) {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setError("");
    try {
      if (digest) {
        const response = await invoke<{ page: Page }>(change.command, { ...change.args, confirm: digest });
        setResult(response.page);
        setPending(undefined);
      } else {
        const check = await invoke<Review>(change.command, change.args);
        setPending({ change, check });
      }
    } catch (e) {
      setError(String(e));
      setPending(undefined);
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }

  function row(page: Page) {
    return (
      <div className="space-y-2 rounded-lg border border-line p-3" key={page.url}>
        <div className="select-text break-all text-sm">{page.url}</div>
        <div className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          <span className="mr-auto">{t(`chat.pages.${page.state}` as const)} · {page.bytes} B</span>
          {page.state === "live" && (
            <>
              <button className="btn-secondary btn-sm" disabled={busy} onClick={async () => {
                try {
                  await navigator.clipboard.writeText(page.url);
                  setCopied(page.url);
                } catch (e) { setError(String(e)); }
              }}>{t(copied === page.url ? "common.copied" : "common.copy")}</button>
              {!result && (
                <button className="btn-secondary btn-sm" disabled={busy} onClick={() =>
                  void submit({ command: "page_remove", args: { address: page.url } })
                }>{t("chat.pages.remove")}</button>
              )}
            </>
          )}
        </div>
      </div>
    );
  }

  return createPortal(
    <div className="modal-backdrop" onKeyDown={(e) => {
      e.stopPropagation();
      if (e.key === "Escape" && !busy) close();
    }} onClick={(e) => e.stopPropagation()}>
      <div role="dialog" aria-modal="true" aria-label={title} className="modal-panel max-h-[85vh] max-w-lg space-y-4 overflow-y-auto p-5">
        <div className="flex items-center justify-between">
          <h2 className="modal-title">{title}</h2>
          <button type="button" className="btn-icon" disabled={busy} onClick={close} autoFocus aria-label={t("common.close")}><X className="h-4 w-4" /></button>
        </div>
        {result ? row(result) : pending ? (
          <>
            <p className="max-h-[45vh] select-text overflow-y-auto whitespace-pre-wrap break-words text-sm">{pending.check.review}</p>
            <div className="flex justify-end gap-2">
              <button disabled={busy} className="btn-secondary" onClick={() => setPending(undefined)}>{t("common.back")}</button>
              <button className={path ? "btn-primary" : "btn-danger-solid"} disabled={busy}
                onClick={() => void submit(pending.change, pending.check.digest)}>
                {t(path ? "chat.pages.publish" : "chat.pages.remove")}
              </button>
            </div>
          </>
        ) : pages && (path ? (
          pages.publishing ? (
            <form className="space-y-3" onSubmit={(e) => {
              e.preventDefault();
              void submit({ command: "page_publish", args: replace ? { path, replace } : { path, slug } });
            }}>
              <select className="input" aria-label={t("chat.pages.destination")} disabled={busy}
                value={replace} onChange={(e) => setReplace(e.target.value)}>
                <option value="">{t("chat.pages.create")}</option>
                {pages.pages.filter((p) => ["live", "offline"].includes(p.state)).map((p) =>
                  <option value={p.url} key={p.url}>{t("chat.pages.replace")} · {p.url}</option>)}
              </select>
              {!replace && <label className="block text-sm">{t("chat.pages.prefix")}
                <input className="input mt-1" value={slug} pattern="[a-z0-9]+(-[a-z0-9]+)*"
                  maxLength={40} required disabled={busy} onChange={(e) => setSlug(e.target.value)} />
              </label>}
              <div className="flex justify-end"><button className="btn-primary" disabled={busy}>{t("chat.pages.review")}</button></div>
            </form>
          ) : <p>{t("chat.pages.invite")}</p>
        ) : pages.pages.length ? pages.pages.map(row) : <p>{t("chat.pages.empty")}</p>)}
        {(busy || (!pages && !error)) && <p role="status">{t("common.loading")}</p>}
        {error && <p role="alert" className="break-words text-sm text-danger">{error}</p>}
      </div>
    </div>,
    document.body,
  );
}
