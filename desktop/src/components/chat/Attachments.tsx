import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { convertFileSrc } from "@tauri-apps/api/core";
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

import { attachmentOpen, attachmentPendingPreview, attachmentPreview } from "../../lib/api";
import type { ChatLogAttachment } from "../../types";
import ImageViewer from "./ImageViewer";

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
      className={`${CHIP} hover:bg-surface-sunken`}
    >
      <Icon className="h-3.5 w-3.5 shrink-0 text-fg-subtle" />
      <span className="truncate">{attachment.name}</span>
      {attachment.size > 0 && (
        <span className="shrink-0 text-fg-subtle">{formatSize(attachment.size)}</span>
      )}
    </button>
  );
}

/**
 * Audio or video: its chip, and a play button that loads the file into
 * an inline player (loaded only on demand; files can be large).
 */
function Playable({ attachment, kind }: { attachment: ChatLogAttachment; kind: "audio" | "video" }) {
  const { t } = useTranslation();
  const [playing, setPlaying] = useState(false);
  const [failed, setFailed] = useState(false);
  if (playing && !failed) {
    // The asset protocol streams the engine's copy (WebKit plays neither
    // data: nor blob: media here).
    const src = convertFileSrc(attachment.path);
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
        onClick={() => setPlaying(true)}
        disabled={failed}
        aria-label={t("chat.attachments.play", { name: attachment.name })}
        title={failed ? t("chat.attachments.cantPlay") : t("chat.attachments.play", { name: attachment.name })}
        className="inline-flex h-7 w-7 items-center justify-center rounded-full bg-brand text-brand-fg hover:bg-brand-hover disabled:opacity-40"
      >
        <Play className="h-3.5 w-3.5" />
      </button>
      <FileChip attachment={attachment} />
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
  const src = convertFileSrc(attachment.path, "pekopage");
  const frame = (className: string) => (
    <iframe
      src={src}
      title={attachment.name}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      className={className}
      data-testid="page-frame"
    />
  );
  return (
    <div className="w-full max-w-[40rem] overflow-hidden rounded-xl border border-line bg-surface-card" data-testid="page-view">
      <div className="flex items-center gap-1.5 border-b border-line px-2.5 py-1.5 text-xs text-fg-soft">
        <AppWindow className="h-3.5 w-3.5 shrink-0 text-fg-subtle" />
        <span className="min-w-0 flex-1 truncate">{attachment.name}</span>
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
      {frame("block h-80 w-full bg-white")}
      {full && (
        <div className="modal-backdrop" role="dialog" aria-label={attachment.name}>
          <div className="modal-panel flex h-[90vh] w-[90vw] max-w-none flex-col">
            <div className="modal-header shrink-0 justify-between">
              <h2 className="modal-title truncate">{attachment.name}</h2>
              <button onClick={() => setFull(false)} aria-label={t("common.close")} className="btn-icon -mr-1.5" title={t("common.close")}>
                <X className="h-4 w-4" />
              </button>
            </div>
            {frame("block min-h-0 w-full flex-1 bg-white")}
          </div>
        </div>
      )}
    </div>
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

/** One file: an image as a thumbnail (opening in the viewer), audio or video playable, else a chip. */
export function AttachmentView({ attachment }: { attachment: ChatLogAttachment }) {
  if (!attachment.path) return <MissingChip attachment={attachment} />;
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
