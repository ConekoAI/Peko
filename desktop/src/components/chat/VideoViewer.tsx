import { useEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { listen } from "@tauri-apps/api/event";
import { ExternalLink, X } from "lucide-react";

import { attachmentOpen, videoClose, videoOpen, videoPlace, type VideoPlace } from "../../lib/api";
import { ViewerButton } from "./ImageViewer";
import { IS_MAC } from "../TitleBar";

/** Numbers grow across reloads too, so a player left behind can be closed. */
let lastId = 0;
function nextId(): number {
  lastId = Math.max(lastId + 1, Date.now());
  return lastId;
}

function placeOf(el: HTMLElement): VideoPlace {
  const { x, y, width, height } = el.getBoundingClientRect();
  return { x, y, width, height, pageWidth: window.innerWidth, pageHeight: window.innerHeight };
}

/**
 * A video over the whole window, like an image (ImageViewer), played by
 * the Mac's own player: a native view laid over this one's empty stage.
 * It covers whatever the page draws there, which is why it opens over the
 * window and not inside the conversation, where menus and scrolling
 * would run into it.
 */
export default function VideoViewer({
  path,
  name,
  onClose,
  onCantPlay,
}: {
  path: string;
  name: string;
  onClose: () => void;
  onCantPlay: () => void;
}) {
  const { t } = useTranslation();
  const stage = useRef<HTMLDivElement>(null);
  const handlers = useRef({ onClose, onCantPlay });
  handlers.current = { onClose, onCantPlay };

  useEffect(() => {
    const el = stage.current;
    if (!el) return;
    const id = nextId();
    let live = true;
    const previous = document.activeElement as HTMLElement | null;
    videoOpen(id, path, placeOf(el)).then(
      // The window may have changed size while it opened.
      () => live && void videoPlace(id, placeOf(el)),
      () => live && handlers.current.onCantPlay(),
    );
    const follow = () => void videoPlace(id, placeOf(el));
    window.addEventListener("resize", follow);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        handlers.current.onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    // The player usually has the keyboard; it passes Escape on.
    const unlisten = listen<number>("video-escape", (e) => {
      if (e.payload === id) handlers.current.onClose();
    });
    return () => {
      live = false;
      window.removeEventListener("resize", follow);
      window.removeEventListener("keydown", onKey, true);
      void unlisten.then((stop) => stop());
      void videoClose(id).finally(() => previous?.focus?.());
    };
  }, [path]);

  return createPortal(
    <div
      role="dialog"
      aria-modal="true"
      aria-label={name}
      className="fixed inset-0 z-[60] flex flex-col bg-black"
      data-testid="video-viewer"
    >
      <div className={`flex shrink-0 items-center gap-2 py-3 pr-4 text-white/90 ${IS_MAC ? "pl-20" : "pl-4"}`}>
        <span className="min-w-0 flex-1 truncate text-sm font-medium" title={name}>
          {name}
        </span>
        <ViewerButton
          label={t("chat.imageViewer.openExternal")}
          onClick={() => {
            onClose();
            void attachmentOpen(path).catch(() => {});
          }}
        >
          <ExternalLink className="h-4 w-4" />
        </ViewerButton>
        <ViewerButton label={t("common.close")} onClick={onClose}>
          <X className="h-4 w-4" />
        </ViewerButton>
      </div>
      <div ref={stage} className="mx-4 mb-4 min-h-0 flex-1" />
    </div>,
    document.body,
  );
}
