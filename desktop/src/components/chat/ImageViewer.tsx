import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { ExternalLink, X, ZoomIn, ZoomOut } from "lucide-react";

import { attachmentOpen } from "../../lib/api";
import { IS_MAC } from "../TitleBar";

/**
 * An image shown over the whole window, as chat apps do, instead of in
 * the system's image viewer. It opens fitted to the window; a click on it
 * (or the zoom button) shows it at its actual size, scrollable, centred
 * on the point clicked. Escape, the close button or a click outside the
 * image closes it. An image that is a file in the pekos' folder (`path`)
 * can still be opened in its default app from here.
 */
export default function ImageViewer({
  src,
  name,
  path,
  onClose,
}: {
  src: string;
  name: string;
  path?: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [zoomed, setZoomed] = useState(false);
  // Where on the image (0–1 each way) to centre when zooming in.
  const focus = useRef<{ x: number; y: number } | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    // Capture: the viewer is on top, so its Escape comes before the
    // composer's or a modal's underneath.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    closeButton.current?.focus();
    return () => previous?.focus?.();
  }, []);

  useLayoutEffect(() => {
    const el = stage.current;
    if (!el) return;
    const at = focus.current ?? { x: 0.5, y: 0.5 };
    focus.current = null;
    if (!zoomed) return;
    el.scrollLeft = at.x * el.scrollWidth - el.clientWidth / 2;
    el.scrollTop = at.y * el.scrollHeight - el.clientHeight / 2;
  }, [zoomed]);

  function toggleZoom(e?: MouseEvent<HTMLImageElement>) {
    if (e && !zoomed) {
      const box = e.currentTarget.getBoundingClientRect();
      if (box.width > 0 && box.height > 0) {
        focus.current = {
          x: (e.clientX - box.left) / box.width,
          y: (e.clientY - box.top) / box.height,
        };
      }
    }
    setZoomed((z) => !z);
  }

  const zoomLabel = zoomed ? t("chat.imageViewer.fit") : t("chat.imageViewer.actualSize");

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={name}
      className="fixed inset-0 z-[60] flex animate-fade-in flex-col bg-black/85"
      data-testid="image-viewer"
    >
      <div className={`flex shrink-0 items-center gap-2 py-3 pr-4 text-white/90 ${IS_MAC ? "pl-20" : "pl-4"}`}>
        <span className="min-w-0 flex-1 truncate text-sm font-medium" title={name}>
          {name}
        </span>
        <div className="flex items-center gap-0.5 rounded-lg bg-white/10 p-0.5">
          <ViewerButton label={zoomLabel} onClick={() => toggleZoom()}>
            {zoomed ? <ZoomOut className="h-4 w-4" /> : <ZoomIn className="h-4 w-4" />}
          </ViewerButton>
          {path && (
            <ViewerButton
              label={t("chat.imageViewer.openExternal")}
              onClick={() => void attachmentOpen(path).catch(() => {})}
            >
              <ExternalLink className="h-4 w-4" />
            </ViewerButton>
          )}
        </div>
        <ViewerButton label={t("common.close")} onClick={onClose} buttonRef={closeButton}>
          <X className="h-4 w-4" />
        </ViewerButton>
      </div>
      {/* A click on the backdrop closes; one on the image zooms. `m-auto`
          centres the image while still letting a zoomed one scroll from
          its top-left corner. */}
      <div
        ref={stage}
        onClick={(e) => e.target === e.currentTarget && onClose()}
        className="flex min-h-0 flex-1 overflow-auto px-4 pb-4"
      >
        <img
          src={src}
          alt={name}
          draggable={false}
          onClick={(e) => toggleZoom(e)}
          className={
            zoomed
              ? "m-auto block max-w-none cursor-zoom-out"
              : "m-auto block max-h-full max-w-full cursor-zoom-in object-contain"
          }
        />
      </div>
    </div>,
    document.body,
  );
}

export function ViewerButton({
  label,
  onClick,
  buttonRef,
  children,
}: {
  label: string;
  onClick: () => void;
  buttonRef?: React.Ref<HTMLButtonElement>;
  children: React.ReactNode;
}) {
  return (
    <button
      ref={buttonRef}
      type="button"
      onClick={onClick}
      aria-label={label}
      title={label}
      className="inline-flex h-8 w-8 items-center justify-center rounded-md text-white/80 transition-colors hover:bg-white/15 hover:text-white"
    >
      {children}
    </button>
  );
}
