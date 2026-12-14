import { useState, useEffect, useCallback } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Minus, Square, X, Maximize2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import PekoMark from "./PekoMark";
import UpdateButton from "./AppUpdate";
import WhatsNewButton from "./WhatsNew";
import ScheduledButton from "./ScheduledButton";

/**
 * macOS draws its own window buttons over the top-left of the page
 * (`titleBarStyle: Overlay`, `tauri.macos.conf.json`); elsewhere the
 * window has no decorations and this bar draws them.
 */
export const IS_MAC = typeof navigator !== "undefined" && /Macintosh|Mac OS X/.test(navigator.userAgent);

export default function TitleBar({ children }: { children?: React.ReactNode }) {
  const { t } = useTranslation();
  const [isMaximized, setIsMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    win.isMaximized().then(setIsMaximized);

    const unlisten = win.onResized(() => {
      win.isMaximized().then(setIsMaximized);
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  const handleMinimize = useCallback(async () => {
    await getCurrentWindow().minimize();
  }, []);

  const handleMaximize = useCallback(async () => {
    const win = getCurrentWindow();
    if (await win.isMaximized()) {
      await win.unmaximize();
    } else {
      await win.maximize();
    }
  }, []);

  const handleClose = useCallback(async () => {
    await getCurrentWindow().close();
  }, []);

  const handleMouseDown = useCallback(async (e: React.MouseEvent) => {
    // Only left mouse button
    if (e.button !== 0) return;
    // Ignore if clicking on interactive elements
    const target = e.target as HTMLElement;
    // Events from a portal (the switcher or a notification) bubble here too.
    if (!e.currentTarget.contains(target) || target.closest("button, [data-no-drag]")) return;

    const win = getCurrentWindow();
    if (e.detail === 2) {
      // Double click → toggle maximize
      if (await win.isMaximized()) {
        await win.unmaximize();
      } else {
        await win.maximize();
      }
    } else {
      // Single click → start dragging
      await win.startDragging();
    }
  }, []);

  return (
    <div
      onMouseDown={handleMouseDown}
      className="relative flex h-11 shrink-0 select-none items-center justify-between bg-surface-rail"
    >
      {/* Left: app branding. On macOS the window buttons sit here and
          the bar stays empty, like other Mac apps. */}
      {!IS_MAC && (
        <div className="flex items-center gap-2 px-3">
          <PekoMark className="h-4 w-4" />
          <span className="text-xs font-semibold tracking-tight text-fg-soft">Peko</span>
        </div>
      )}

      {children && (
        <div data-no-drag className="absolute left-1/2 w-[32%] max-w-md -translate-x-1/2">
          {children}
        </div>
      )}
      <div className="flex-1" />

      {/* The messages scheduled for later, what's new after an update,
          and the update itself when one is waiting. Each renders nothing
          otherwise. */}
      <div className="flex items-center gap-1 px-2">
        <ScheduledButton />
        <WhatsNewButton />
        <UpdateButton />
      </div>

      {/* Right: window controls (macOS has its own) */}
      {!IS_MAC && (
        <div className="flex items-center">
          <button
            onClick={handleMinimize}
            className="flex h-9 w-9 items-center justify-center text-fg-muted transition-colors hover:bg-surface-sunken hover:text-fg"
            title={t("layout.titleBar.minimize")}
            aria-label={t("layout.titleBar.minimize")}
          >
            <Minus className="h-3.5 w-3.5" />
          </button>
          <button
            onClick={handleMaximize}
            className="flex h-9 w-9 items-center justify-center text-fg-muted transition-colors hover:bg-surface-sunken hover:text-fg"
            aria-label={isMaximized ? t("layout.titleBar.restore") : t("layout.titleBar.maximize")}
            title={isMaximized ? t("layout.titleBar.restore") : t("layout.titleBar.maximize")}
          >
            {isMaximized ? (
              <Square className="h-3 w-3" />
            ) : (
              <Maximize2 className="h-3 w-3" />
            )}
          </button>
          <button
            onClick={handleClose}
            className="flex h-9 w-9 items-center justify-center text-fg-muted transition-colors hover:bg-danger hover:text-danger-fg"
            title={t("layout.titleBar.close")}
            aria-label={t("layout.titleBar.close")}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
    </div>
  );
}
