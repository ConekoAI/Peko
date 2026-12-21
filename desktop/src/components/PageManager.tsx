import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { X } from "lucide-react";

type Page = { url: string; state: "live" | "pending" | "hidden" | "offline"; bytes: number };
type Pages = { publishing: boolean; pages: Page[] };
type Change =
  | { command: "page_publish"; args: { path: string; spa?: boolean; slug?: string; replace?: string } }
  | { command: "page_restore"; args: { address: string; version: string } }
  | { command: "page_remove"; args: { address: string } };
type Review = { review: string; digest: string; preview?: string };
type Version = { id: string; activatedAt: string; bytes: number; files: number; current: boolean; spa: boolean };

export function LocalPreview({ url, path }: { url?: string; path?: string }) {
  const { t } = useTranslation();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function open() {
    setBusy(true);
    setError("");
    try {
      const link = url ?? (await invoke<{ preview: string }>("page_preview", { path, spa: false })).preview;
      if (!/^http:\/\/[a-f0-9]{32}\.localhost:\d+\/$/.test(link)) throw new Error(t("chat.pages.unavailable"));
      await openUrl(link);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  return <>
    <button type="button" disabled={busy} className="btn-secondary btn-sm" onClick={() => void open()}>{t("chat.pages.preview")}</button>
    {error && <span role="alert" className="text-xs text-danger">{error}</span>}
  </>;
}

export function PageApproval({ reason }: { reason: string }) {
  const match = /\nLocal preview \(10 min\): (http:\/\/[a-f0-9]{32}\.localhost:\d+\/)$/.exec(reason);
  return <>
    <p className="max-h-64 select-text overflow-y-auto whitespace-pre-wrap break-words text-sm">{match ? reason.slice(0, match.index) : reason}</p>
    {match && <LocalPreview url={match[1]} />}
  </>;
}

// Never pass upload URLs, author scripts or credentials through this dialog.
// The engine reads the attachment again and verifies the digest on confirmation.
export default function PageManager({ path, close }: { path?: string; close: () => void }) {
  const { t } = useTranslation();
  const [pages, setPages] = useState<Pages>();
  const [spa, setSpa] = useState(false);
  const [history, setHistory] = useState<{ address: string; versions: Version[] }>();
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

  async function toggleHistory(address: string) {
    if (history?.address === address) { setHistory(undefined); return; }
    setBusy(true);
    setError("");
    try {
      const { versions } = await invoke<{ versions: Version[] }>("page_history", { address });
      setHistory({ address, versions });
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }

  function row(page: Page) {
    return (
      <div className="space-y-2 rounded-lg border border-line p-3" key={page.url}>
        <div className="select-text break-all text-sm">{page.url}</div>
        <div className="flex flex-wrap items-center gap-2 text-xs text-fg-muted">
          <span className="mr-auto">{t(`chat.pages.${page.state}` as const)} · {page.bytes} B</span>
          {!result && (
            <button type="button" className="btn-secondary btn-sm" disabled={busy}
              aria-expanded={history?.address === page.url} onClick={() => void toggleHistory(page.url)}>
              {t("chat.pages.history")}
            </button>
          )}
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
        {!result && history?.address === page.url && (
          <ul className="space-y-2 border-t border-line pt-2 text-xs">
            {!history.versions.length && <li>{t("common.noData")}</li>}
            {history.versions.map((v) => (
              <li key={v.id} className="flex items-center justify-between gap-2">
                <span>{new Date(v.activatedAt).toLocaleString()} · {v.bytes} B · {v.id.slice(0, 8)}</span>
                {v.current ? t("chat.pages.current") :
                  pages?.publishing && ["live","offline"].includes(page.state) && (
                    <button className="btn-secondary btn-sm" disabled={busy} onClick={() =>
                      void submit({ command: "page_restore", args: { address: page.url, version: v.id } })
                    }>{t("chat.pages.restore")}</button>
                  )}
              </li>
            ))}
          </ul>
        )}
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
            {pending.check.preview && <LocalPreview url={pending.check.preview} />}
            <div className="flex justify-end gap-2">
              <button disabled={busy} className="btn-secondary" onClick={() => setPending(undefined)}>{t("common.back")}</button>
              <button className={pending.change.command === "page_remove" ? "btn-danger-solid" : "btn-primary"} disabled={busy}
                onClick={() => void submit(pending.change, pending.check.digest)}>
                {t(path ? "chat.pages.publish" : pending.change.command === "page_restore" ? "chat.pages.restore" : "chat.pages.remove")}
              </button>
            </div>
          </>
        ) : pages && (path ? (
          pages.publishing ? (
            <form className="space-y-3" onSubmit={(e) => {
              e.preventDefault();
              void submit({ command: "page_publish", args: { path, ...(spa && { spa }), ...(replace ? { replace } : { slug }) } });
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
              <label className="flex items-center gap-2 text-sm">
                <input type="checkbox" checked={spa} disabled={busy} onChange={e => setSpa(e.target.checked)} />
                {t("chat.pages.spa")}
              </label>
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
