import { useContext, useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { offerMod } from "../../lib/mods";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import {
  AppWindow,
  ExternalLink,
  File,
  FileText,
  Film,
  Image as ImageIcon,
  Maximize2,
  Music,
  Play,
  X,
} from "lucide-react";

import { attachmentOpen, attachmentPendingPreview, attachmentPreview, soundConvert } from "../../lib/api";
import { needsSystemDecoder } from "../../lib/media";
import type { ChatLogAttachment } from "../../types";
import PageManager, { LocalPreview } from "../PageManager";
import ImageViewer from "./ImageViewer";
import VideoViewer from "./VideoViewer";
import {
  PAGE_PORT_MESSAGE,
  PageSendContext,
  pageSendAllowed,
  pageSendText,
  type PageSendState,
} from "./pageSend";

/** At most this many files per message (the engine's limit). */
export const MAX_ATTACHMENTS = 8;

type Kind = "image" | "audio" | "video" | "page" | "text" | "file";

/** The largest page shown inline (runtime ADR-118); larger ones are files. */
export const MAX_PAGE_BYTES = 2 * 1024 * 1024;

const EXTENSION_KIND: Record<string, Kind> = {
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  svg: "image",
  wav: "audio",
  mp3: "audio",
  flac: "audio",
  m4a: "audio",
  ogg: "audio",
  mp4: "video",
  mov: "video",
  avi: "video",
  wmv: "video",
  webm: "video",
  html: "page",
  htm: "page",
  txt: "text",
  md: "text",
  csv: "text",
  json: "text",
  pdf: "text",
};

/** What a file is, by MIME type when known, else by extension. */
export function attachmentKind(nameOrPath: string, mime?: string): Kind {
  // SVG included: it is shown through <img>, where its scripts and
  // external references never run.
  if (mime?.startsWith("image/")) return "image";
  if (mime?.startsWith("audio/")) return "audio";
  if (mime?.startsWith("video/")) return "video";
  if (mime === "text/html") return "page";
  if (mime?.startsWith("text/") || mime === "application/pdf") return "text";
  if (mime && mime !== "application/octet-stream") return "file";
  const ext = nameOrPath.split(".").pop()?.toLowerCase() ?? "";
  return EXTENSION_KIND[ext] ?? "file";
}

/** The file name at the end of a path. */
export function baseName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

const ICONS: Record<Kind, typeof File> = {
  image: ImageIcon,
  audio: Music,
  video: Film,
  page: AppWindow,
  text: FileText,
  file: File,
};

const CHIP =
  "inline-flex max-w-[16rem] items-center gap-1.5 rounded-lg border border-line bg-surface-card px-2 py-1 text-xs text-fg-soft";

/**
 * Files chosen for the next message, each removable. An image shows as a
 * small thumbnail, so the right one is easy to confirm before sending
 * (issue #776); other files, and an image that can't be shown, as a chip
 * with its name.
 */
export function PendingAttachments({
  paths,
  onRemove,
}: {
  paths: string[];
  onRemove: (path: string) => void;
}) {
  const { t } = useTranslation();
  if (paths.length === 0) return null;
  return (
    <ul aria-label={t("chat.attachments.listLabel")} className="flex flex-wrap items-end gap-1.5 px-3 pt-3">
      {paths.map((path) => (
        <PendingAttachment key={path} path={path} onRemove={() => onRemove(path)} />
      ))}
    </ul>
  );
}

function PendingAttachment({ path, onRemove }: { path: string; onRemove: () => void }) {
  const { t } = useTranslation();
  const name = baseName(path);
  const kind = attachmentKind(name);
  const preview = usePendingPreview(kind === "image" ? path : null);
  const [broken, setBroken] = useState(false);
  const [viewing, setViewing] = useState(false);
  const remove = (
    <button
      type="button"
      onClick={onRemove}
      aria-label={t("chat.attachments.remove", { name })}
      className={
        preview && !broken
          ? "absolute right-0.5 top-0.5 rounded-full bg-surface-card/90 p-0.5 text-fg-soft hover:bg-surface-sunken hover:text-fg"
          : "-mr-0.5 rounded p-0.5 text-fg-subtle hover:bg-surface-sunken hover:text-fg-soft"
      }
      title={t("chat.attachments.remove", { name })}
    >
      <X className="h-3 w-3" />
    </button>
  );
  if (preview && !broken) {
    return (
      <li
        title={path}
        className="relative h-16 w-16 overflow-hidden rounded-lg border border-line bg-surface-card"
      >
        <button
          type="button"
          onClick={() => setViewing(true)}
          title={t("chat.attachments.view", { name })}
          className="block h-full w-full hover:opacity-90"
        >
          <img
            src={preview}
            alt={name}
            onError={() => setBroken(true)}
            className="h-full w-full object-cover"
          />
        </button>
        {remove}
        {viewing && <ImageViewer src={preview} name={name} onClose={() => setViewing(false)} />}
      </li>
    );
  }
  const Icon = ICONS[kind];
  return (
    <li className={CHIP} title={path}>
      <Icon className="h-3.5 w-3.5 shrink-0 text-fg-subtle" />
      <span className="truncate">{name}</span>
      {remove}
    </li>
  );
}

/** A thumbnail for an image about to be sent, once it is read; null until then or when it can't be. */
function usePendingPreview(path: string | null): string | null {
  const [preview, setPreview] = useState<{ path: string; url: string } | null>(null);
  useEffect(() => {
    if (!path) return;
    let live = true;
    attachmentPendingPreview(path).then(
      (url) => live && setPreview({ path, url }),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [path]);
  return preview && preview.path === path ? preview.url : null;
}

function Thumbnail({ attachment }: { attachment: ChatLogAttachment }) {
  const preview = useQuery({
    queryKey: ["attachment-preview", attachment.path],
    queryFn: () => attachmentPreview(attachment.path),
    staleTime: Infinity,
    retry: false,
  });
  // An image the webview cannot decode shows as a file instead.
  const { t } = useTranslation();
  const [broken, setBroken] = useState(false);
  const [viewing, setViewing] = useState(false);
  if (!preview.data || broken) return <FileChip attachment={attachment} />;
  return (
    <>
      <button
        type="button"
        onClick={() => setViewing(true)}
        title={t("chat.attachments.view", { name: attachment.name })}
        className="overflow-hidden rounded-lg border border-line hover:opacity-90"
      >
        <img
          src={preview.data}
          alt={attachment.name}
          onError={() => setBroken(true)}
          className="block max-h-48 max-w-[16rem] object-contain"
        />
      </button>
      {viewing && (
        <ImageViewer
          src={preview.data}
          name={attachment.name}
          path={attachment.path}
          onClose={() => setViewing(false)}
        />
      )}
    </>
  );
}

function FileChip({ attachment }: { attachment: ChatLogAttachment }) {
  const { t } = useTranslation();
  const Icon = ICONS[attachmentKind(attachment.name, attachment.mime)];
  return (
    <button
      type="button"
      onClick={() => void attachmentOpen(attachment.path)}
      title={t("chat.attachments.open", { name: attachment.name })}
      className="inline-flex max-w-full items-center gap-2.5 rounded-lg border border-line bg-surface-card px-3 py-2 text-left transition-colors hover:border-line-strong hover:bg-surface-raised"
    >
      <Icon className="size-5 shrink-0 text-brand-text" />
      <span className="min-w-0 max-w-64">
        <span className="block truncate text-[13px] font-medium text-fg">{attachment.name}</span>
        {attachment.size > 0 && (
          <span className="block text-2xs text-fg-muted">{formatSize(attachment.size)}</span>
        )}
      </span>
      <ExternalLink className="ml-2 size-3.5 shrink-0 text-fg-subtle" />
    </button>
  );
}

/**
 * Audio or video: its chip, and a play button that loads the file into
 * an inline player (loaded only on demand; files can be large). What this
 * window has no decoder for goes through the Mac's: a sound is converted
 * and plays inline all the same, a video opens over the window.
 */
function Playable({ attachment, kind }: { attachment: ChatLogAttachment; kind: "audio" | "video" }) {
  const { t } = useTranslation();
  // The file the inline player shows, once there is one.
  const [playing, setPlaying] = useState<string | null>(null);
  const [viewing, setViewing] = useState(false);
  const [converting, setConverting] = useState(false);
  const [failed, setFailed] = useState(false);

  function play() {
    if (!needsSystemDecoder(attachment.name, attachment.mime)) {
      setPlaying(attachment.path);
    } else if (kind === "video") {
      setViewing(true);
    } else {
      setConverting(true);
      // If the system can't convert it, the window's own player has the
      // last word.
      void soundConvert(attachment.path)
        .then(setPlaying, () => setPlaying(attachment.path))
        .finally(() => setConverting(false));
    }
  }

  if (playing && !failed) {
    // The asset protocol streams the engine's copy (WebKit plays neither
    // data: nor blob: media here).
    const src = convertFileSrc(playing);
    return kind === "audio" ? (
      <audio controls autoPlay src={src} aria-label={attachment.name} onError={() => setFailed(true)} className="h-9 max-w-[18rem]" />
    ) : (
      <video controls autoPlay src={src} aria-label={attachment.name} onError={() => setFailed(true)} className="max-h-64 max-w-[22rem] rounded-lg border border-line" />
    );
  }
  return (
    <span className="inline-flex items-center gap-1">
      <button
        type="button"
        onClick={play}
        disabled={failed || converting}
        aria-label={t("chat.attachments.play", { name: attachment.name })}
        title={failed ? t("chat.attachments.cantPlay") : t("chat.attachments.play", { name: attachment.name })}
        className="inline-flex h-7 w-7 items-center justify-center rounded-full bg-brand text-brand-fg hover:bg-brand-hover disabled:opacity-40"
      >
        <Play className="h-3.5 w-3.5" />
      </button>
      <FileChip attachment={attachment} />
      {viewing && (
        <VideoViewer
          path={attachment.path}
          name={attachment.name}
          onClose={() => setViewing(false)}
          onCantPlay={() => {
            setViewing(false);
            setPlaying(attachment.path);
          }}
        />
      )}
    </span>
  );
}

/**
 * A page the peko answered with (runtime ADR-118): shown in a frame served
 * by the app's `pekopage:` protocol, which runs its scripts in a sandbox
 * with no network and no reach into the app.
 */
function PageView({ attachment }: { attachment: ChatLogAttachment }) {
  const { t } = useTranslation();
  const [full, setFull] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const src = convertFileSrc(attachment.path, "pekopage");
  return (
    <div className="w-full max-w-[40rem] overflow-hidden rounded-xl border border-line bg-surface-card" data-testid="page-view">
      <div className="flex items-center gap-1.5 border-b border-line px-2.5 py-1.5 text-xs text-fg-soft">
        <AppWindow className="h-3.5 w-3.5 shrink-0 text-fg-subtle" />
        <span className="min-w-0 flex-1 truncate">{attachment.name}</span>
        <button type="button" className="btn-secondary btn-sm shrink-0" onClick={() => setPublishing(true)}>
          {t("chat.pages.publish")}
        </button>
        {publishing && <PageManager path={attachment.path} close={() => setPublishing(false)} />}
        <button
          type="button"
          onClick={() => setFull(true)}
          aria-label={t("chat.attachments.pageFull", { name: attachment.name })}
          title={t("chat.attachments.pageFull", { name: attachment.name })}
          className="btn-icon"
        >
          <Maximize2 className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          onClick={() => void attachmentOpen(attachment.path)}
          aria-label={t("chat.attachments.pageBrowser", { name: attachment.name })}
          title={t("chat.attachments.pageBrowser", { name: attachment.name })}
          className="btn-icon"
        >
          <ExternalLink className="h-3.5 w-3.5" />
        </button>
      </div>
      <PageFrame src={src} name={attachment.name} className="block h-[clamp(12rem,29vh,20rem)] w-full bg-surface-card" />
      {full && (
        <div className="modal-backdrop" role="dialog" aria-label={attachment.name}>
          <div className="modal-panel flex h-[90vh] w-[90vw] max-w-none flex-col">
            <div className="modal-header shrink-0 justify-between">
              <h2 className="modal-title truncate">{attachment.name}</h2>
              <button onClick={() => setFull(false)} aria-label={t("common.close")} className="btn-icon -mr-1.5" title={t("common.close")}>
                <X className="h-4 w-4" />
              </button>
            </div>
            <PageFrame src={src} name={attachment.name} className="block min-h-0 w-full flex-1 bg-surface-card" />
          </div>
        </div>
      )}
    </div>
  );
}

/**
 * A page's frame and, under it, the strip for its page sends (runtime
 * ADR-149). The frame's gate reports, over a port only it holds, the
 * text of the marked button the reader points at and each real click on
 * one. The strip shows that text here, outside the page, and a click
 * sends only what the strip was already showing (D3).
 */
function PageFrame({ src, name, className }: { src: string; name: string; className: string }) {
  const { t } = useTranslation();
  const send = useContext(PageSendContext);
  const sendRef = useRef(send);
  sendRef.current = send;
  const canSend = send !== null;
  const frame = useRef<HTMLIFrameElement>(null);
  const port = useRef<MessagePort | null>(null);
  const loaded = useRef(false);
  const state = useRef<PageSendState>({ text: null, since: 0, sent: 0 });
  // The page has marked buttons: the strip keeps its place from then on,
  // so pointing at one moves nothing.
  const [marked, setMarked] = useState(false);
  const [shown, setShown] = useState<string | null>(null);

  function show(text: string | null) {
    if (text === state.current.text) return;
    state.current.text = text;
    state.current.since = Date.now();
    setShown(text);
  }

  function hear(data: unknown) {
    if (typeof data !== "object" || data === null) return;
    const { kind, text } = data as { kind?: unknown; text?: unknown };
    if (kind === "marked") {
      setMarked(true);
    } else if (kind === "show") {
      const next = pageSendText(text);
      if (next) setMarked(true);
      show(next);
    } else if (kind === "send") {
      const now = Date.now();
      const wanted = pageSendText(text);
      const focused = document.activeElement === frame.current;
      if (!pageSendAllowed(state.current, wanted, now, focused)) return;
      state.current.sent = now;
      sendRef.current?.(wanted);
    }
  }

  /** Hand the loaded page a fresh port, when its reader can post. */
  function connect() {
    port.current?.close();
    port.current = null;
    setMarked(false);
    show(null);
    const target = frame.current?.contentWindow;
    if (!loaded.current || !sendRef.current || !target) return;
    const channel = new MessageChannel();
    channel.port1.onmessage = (event) => hear(event.data);
    port.current = channel.port1;
    // The page's origin is opaque, so it cannot be named; only pages the
    // app serves load in this frame (the app's `frame-src`).
    target.postMessage(PAGE_PORT_MESSAGE, "*", [channel.port2]);
  }

  // The message may gain or lose a way to reply after the page loaded.
  useEffect(() => {
    connect();
    return () => {
      port.current?.close();
      port.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canSend]);

  return (
    <>
      <iframe
        ref={frame}
        src={src}
        title={name}
        // Besides ADR-118's reasons: without this attribute a page can
        // take the app's focus by script, and the focus check on a page
        // send (ADR-149 D3) would prove nothing.
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        className={className}
        data-testid="page-frame"
        onLoad={() => {
          loaded.current = true;
          connect();
        }}
      />
      {canSend && marked && (
        <div
          role="status"
          data-testid="page-send-strip"
          className={`max-h-32 shrink-0 overflow-y-auto border-t border-line px-2.5 py-1.5 text-xs ${
            shown ? "bg-brand-soft text-fg" : "text-fg-subtle"
          }`}
        >
          {shown ? (
            <>
              <span className="font-semibold">{t("chat.attachments.pageSends")}</span>{" "}
              <span className="whitespace-pre-wrap break-words">{shown}</span>
            </>
          ) : (
            t("chat.attachments.pageSendsHint")
          )}
        </div>
      )}
    </>
  );
}

/** A file from another computer that did not arrive (runtime ADR-094). */
function MissingChip({ attachment }: { attachment: ChatLogAttachment }) {
  const { t } = useTranslation();
  const Icon = ICONS[attachmentKind(attachment.name, attachment.mime)];
  return (
    <span title={t("chat.attachments.missingTitle", { name: attachment.name })} className={`${CHIP} opacity-60`}>
      <Icon className="h-3.5 w-3.5 shrink-0 text-fg-subtle" />
      <span className="truncate">{attachment.name}</span>
      <span className="shrink-0 text-fg-subtle">{t("chat.attachments.missing")}</span>
    </span>
  );
}

/**
 * A file of a message just sent: its name, with nothing to open or play
 * until the engine has its copy, the only one the app reads.
 */
function SentChip({ attachment }: { attachment: ChatLogAttachment }) {
  const Icon = ICONS[attachmentKind(attachment.name, attachment.mime)];
  return (
    <span className="inline-flex max-w-full items-center gap-2.5 rounded-lg border border-line bg-surface-card px-3 py-2">
      <Icon className="size-5 shrink-0 text-brand-text" />
      <span className="max-w-64 truncate text-[13px] font-medium text-fg">{attachment.name}</span>
    </span>
  );
}

/** One file: an image as a thumbnail (opening in the viewer), audio or video playable, else a chip. */
function ThemeAttachment({ attachment }: { attachment: ChatLogAttachment }) {
  const { t } = useTranslation();
  const review = async () => {
    const source = await invoke<string>("attachment_theme", { path: attachment.path }).catch(() => "");
    offerMod(source);
  };
  return (
    <div className="flex flex-wrap items-center gap-2">
      <FileChip attachment={attachment} />
      <button className="btn-secondary btn-sm" onClick={() => void review()}>
        {t("settings.mods.preview")}
      </button>
    </div>
  );
}

function ProjectAttachment({ attachment }: { attachment: ChatLogAttachment }) {
  const { t } = useTranslation();
  const [publishing, setPublishing] = useState(false);
  return (
    <div className="flex flex-wrap items-center gap-2">
      <FileChip attachment={attachment} />
      <LocalPreview path={attachment.path} />
      <button type="button" className="btn-secondary btn-sm" onClick={() => setPublishing(true)}>{t("chat.pages.publish")}</button>
      {publishing && <PageManager path={attachment.path} close={() => setPublishing(false)} />}
    </div>
  );
}

export function AttachmentView({ attachment }: { attachment: ChatLogAttachment }) {
  if (!attachment.path) return <MissingChip attachment={attachment} />;
  if (attachment.pending) return <SentChip attachment={attachment} />;
  if (/\.zip$/i.test(attachment.name) && attachment.size <= 12 * 1024 * 1024) {
    return <ProjectAttachment attachment={attachment} />;
  }
  if (attachment.name === "mod.toml" && attachment.size <= 1024) {
    return <ThemeAttachment attachment={attachment} />;
  }
  const kind = attachmentKind(attachment.name, attachment.mime);
  if (kind === "image") return <Thumbnail attachment={attachment} />;
  if (kind === "page" && attachment.size <= MAX_PAGE_BYTES) return <PageView attachment={attachment} />;
  if (kind === "audio" || kind === "video") {
    return <Playable attachment={attachment} kind={kind} />;
  }
  return <FileChip attachment={attachment} />;
}

/** A message's files, the user's or the peko's (its `Attach` tool). */
export function MessageAttachments({ attachments }: { attachments: ChatLogAttachment[] }) {
  if (attachments.length === 0) return null;
  return (
    <div className="mt-1.5 flex flex-wrap items-end gap-1.5">
      {attachments.map((a, i) => (
        // A file that isn't on this computer has no path to tell it by.
        <AttachmentView key={a.path || `${i}:${a.name}`} attachment={a} />
      ))}
    </div>
  );
}
