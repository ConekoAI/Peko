import { useState, useEffect } from "react";
import { useLocation, useNavigate } from "@tanstack/react-router";
import AppRail from "./AppRail";
import ProfileBar from "./ProfileBar";
import Settings from "../pages/Settings";
import { closeSettings, useSettingsOpen } from "../lib/settingsModal";
import PrincipalSidebar from "./PrincipalSidebar";
import StatusBar from "./StatusBar";
import QuickSwitch from "./QuickSwitch";
import TitleBar from "./TitleBar";
import EngineFailureCard from "./EngineFailureCard";
import VersionMismatchBanner from "./VersionMismatchBanner";
import DeviceListBanner from "./DeviceListBanner";
import SignedOutWatch from "./SignedOutWatch";
import { useDropForeignSignIn } from "../hooks/useDropForeignSignIn";
import FirstRunWalkthrough from "./FirstRunWalkthrough";
import JoinRequestDialog from "./JoinRequestDialog";
import CreatePrincipalModal from "./modals/CreatePrincipalModal";
import AddRemotePrincipalModal from "./modals/AddRemotePrincipalModal";
import ImportPekoModal from "./modals/ImportPekoModal";
import ChannelCreateModal from "./modals/ChannelCreateModal";
import { useEngineStatus } from "../hooks/useEngine";
import { useDmActivity } from "../hooks/useDmActivity";
import { useEngineVersionMismatch } from "../hooks/useEngine";
import { applyTheme } from "../lib/theme";
import { ModHost } from "./Mods";
import { installDeepLinkHandler } from "../lib/deepLink";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { traySetLabels } from "../lib/api";

export default function Layout({ children }: { children: React.ReactNode }) {
  // Runtime ADR-151 D9: a sign-in left for an account this folder is not.
  useDropForeignSignIn();
  // Engine state is invisible on the happy path (ADR-043 §adoption).
  // We still poll `useEngineStatus` so the failure card can surface
  // when the engine is in `Failed` (and so the layout reacts to the
  // CLI-daemon-died scenario for borrowed engines). The badge in
  // the header is gone — version/about links live in Settings → About.
  const { data: engine } = useEngineStatus();
  // Unread counts, the dock badge, and notifications for peko messages.
  useDmActivity();
  const { mismatch, dismiss } = useEngineVersionMismatch();
  // T-105: hoisted CreatePrincipalModal state so the sidebar's
  // empty-state CTA can open it. Chat.tsx and Dashboard.tsx keep
  // their own local instances (each already wired before the hoist);
  // only one modal is open at a time so the duplication is harmless.
  const [createOpen, setCreateOpen] = useState(false);
  // PR #4: layout-level AddRemotePrincipalModal so the sidebar's
  // "Connect" button can open it. Modal mutates the
  // remote-principals JSON table on the desktop; the sidebar
  // re-renders through React Query's invalidation hook.
  const [connectOpen, setConnectOpen] = useState(false);
  // ADR-056: layout-level ImportPekoModal so the sidebar's "Import
  // .peko" footer button can open it. The modal wakes a peko from a
  // package on disk; the backend reloads the daemon itself.
  const [importOpen, setImportOpen] = useState(false);
  // PR-3: layout-level ChannelCreateModal so the channels
  // sidebar's "+ New channel" button can open it. Mirrors the
  // CreatePrincipalModal hoist pattern.
  const [channelCreateOpen, setChannelCreateOpen] = useState(false);
  const location = useLocation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  // PR #6: ephemeral toast surface for deep-link errors. Cleared
  // after 5s so a one-off mistyped URL doesn't leave a banner up
  // forever.
  const [deepLinkError, setDeepLinkError] = useState<string | null>(null);

  // The tray menu is drawn by the system, outside the page: hand it its
  // labels at start and whenever the language changes.
  const { t, i18n } = useTranslation();
  const language = i18n.language;
  useEffect(() => {
    void traySetLabels({
      open: t("layout.tray.open"),
      quit: t("layout.tray.quit"),
    }).catch(() => {
      // No tray (browser preview, or a desktop without one): nothing to relabel.
    });
  }, [language, t]);

  useEffect(() => {
    applyTheme();
  }, []);

  // P1.7 polish: listen for the `peko:open-channel-create` CustomEvent
  // dispatched by `Channels.tsx`'s empty-state CTA + the `?newChannel=1`
  // query-param branch. Lets the channels landing page open the
  // layout-level modal without prop-drilling an opener through the
  // route tree.
  useEffect(() => {
    const handler = () => setChannelCreateOpen(true);
    window.addEventListener("peko:open-channel-create", handler);
    return () => {
      window.removeEventListener("peko:open-channel-create", handler);
    };
  }, []);

  // PR #6: install deep-link handler at layout mount. The unlisten
  // runs at unmount so navigation away from the layout doesn't
  // leak listeners. Also subscribe to the success/error events so
  // a fresh deep-link auto-navigates to the new principal's chat
  // and surfaces failures as a transient toast.
  useEffect(() => {
    let stopLinks: (() => void) | undefined;
    let unlistenHandled: (() => void) | undefined;
    let unlistenError: (() => void) | undefined;
    let unlistenCommunity: (() => void) | undefined;
    let cancelled = false;

    void (async () => {
      try {
        const unlisten = await installDeepLinkHandler();
        if (cancelled) {
          unlisten();
          return;
        }
        stopLinks = unlisten;
        // The `installDeepLinkHandler` already wired the live path;
        // here we add the success/error event subscriptions.
        const { listen } = await import("@tauri-apps/api/event");
        unlistenHandled = await listen<{
          kind: string;
          shareUrl: string;
        }>("deep-link-handled", () => {
          // Invalidate the remote-principal query so the sidebar
          // picks up the new row immediately, then navigate to
          // the chat. The principal_name is not in the event
          // payload (just the shareUrl); we re-parse it here so
          // the router can target the right page.
          void qc.invalidateQueries({ queryKey: ["remote-principals"] });
        });
        unlistenCommunity = await listen<{ slug: string; channel?: string; invite?: string }>(
          "deep-link-community",
          ({ payload }) =>
            void navigate({
              to: "/c/{-$community}/{-$channel}",
              params: { community: payload.slug, channel: payload.channel },
              search: payload.invite ? { invite: payload.invite } : {},
            }),
        );
        unlistenError = await listen<string>("deep-link-error", (event) => {
          setDeepLinkError(event.payload);
          window.setTimeout(() => setDeepLinkError(null), 5_000);
        });
      } catch (e) {
        // Plugin not registered (dev / non-desktop). Silently
        // ignore — the user will see the modal's manual paste
        // path as a fallback.
        if (!cancelled) {
          console.warn("[peko-desktop] deep-link install failed:", e);
        }
      }
    })();

    return () => {
      cancelled = true;
      stopLinks?.();
      unlistenHandled?.();
      unlistenCommunity?.();
      unlistenError?.();
    };
  }, [qc, navigate]);

  const engineFailed = engine?.kind === "failed";
  const settings = useSettingsOpen();

  const isChatRoute =
    location.pathname === "/" ||
    location.pathname === "/chat" ||
    location.pathname.startsWith("/chat/") ||
    // Runtime ADR-095 D6: DMs with people sit with the chats.
    location.pathname.startsWith("/people/") ||
    location.pathname === "/channels" ||
    location.pathname.startsWith("/channels/");
  // Keep Chats beside Hub search as well.
  const communityOpen = /^\/c\/[^/]+/.test(location.pathname);
  const showChats = isChatRoute || location.pathname === "/discover";

  // The app is UI, not a document: text stays unselectable (no accidental
  // highlights on labels, lists, or buttons). Conversations are the
  // exception, so their text can be copied (Settings does the same for
  // its own pages). Inputs and textareas are re-enabled globally in
  // styles/index.css.

  return (
    <div className="flex h-screen w-screen select-none flex-col overflow-hidden bg-surface">
      <ModHost />
      {/* Custom title bar */}
      <TitleBar>
        <QuickSwitch onCreate={() => setCreateOpen(true)} onGroup={() => setChannelCreateOpen(true)} />
      </TitleBar>

      {/* PR #6: deep-link error toast. Sits at z-50 above the
          title bar so a failed share-link import gets seen even
          on first-run flows. Auto-clears via the 5s timeout in
          the listener. */}
      {deepLinkError && (
        <div className="note-danger fixed right-4 top-12 z-50 max-w-sm text-xs shadow-pop">
          {deepLinkError}
        </div>
      )}

      <div className="relative flex flex-1 overflow-hidden bg-surface-rail">
        {/* Far left: app rail (always visible) */}
        <AppRail chatsActive={isChatRoute} foot={!showChats && !communityOpen} />
        {/* You, floating over the foot of the rail and the chat list. */}
        <ProfileBar wide={showChats || communityOpen} />

        {/* Everything right of the rail sits on one framed panel. */}
        <div className="flex min-w-0 flex-1 overflow-hidden rounded-tl-xl border-l border-t border-line bg-surface">
        {showChats && (
          <PrincipalSidebar
            onCreateGroup={() => setChannelCreateOpen(true)}
            onCreateClick={() => setCreateOpen(true)}
            onConnectClick={() => setConnectOpen(true)}
            onImportClick={() => setImportOpen(true)}
          />
        )}

        {/* Main content area */}
        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          {/* Content */}
          {/* A column: the banners take their own height and the page
              gets what is left. With the page a plain `h-full` child
              under a banner, it stood a banner taller than the window
              and a chat's composer fell off the bottom. */}
          <main
            className={[
              "flex min-h-0 flex-1 flex-col overflow-hidden",
              isChatRoute ? "select-text" : "",
            ].join(" ")}
          >
            {/* Engine failure card. Only renders on Failed. On every
                other state (Stopped, Starting, Restarting, Running)
                the engine is invisible in the chrome — the user only
                needs to think about it when something needs action. */}
            {engineFailed && engine && (
              <div className="shrink-0 px-6 pb-3 pt-4">
                <EngineFailureCard
                  message={engine.message}
                />
              </div>
            )}

            {/* Version mismatch is full-width, above the page content
                so it stays visible even on chat routes where there's
                no padding scroll area. */}
            {mismatch && (
              <div className="shrink-0 px-6 pb-3 pt-4">
                <VersionMismatchBanner
                  actual={mismatch.actual}
                  expected={mismatch.expected}
                  reason={mismatch.reason}
                  onDismiss={dismiss}
                />
              </div>
            )}
            {/* The account's devices are being started over from elsewhere. */}
            <SignedOutWatch />
            <div className="shrink-0 px-6 pt-4 empty:hidden">
              <DeviceListBanner />
            </div>
            {/* Chats and groups manage their own scrolling; full pages
                (Settings) scroll here. One overflow class each: with both,
                `overflow-hidden` won and Settings could not scroll. */}
            <div
              data-testid="page-area"
              className={[
                "min-h-0 flex-1",
                isChatRoute || communityOpen ? "overflow-hidden" : "overflow-auto",
              ].join(" ")}
            >
              {children}
            </div>
          </main>

          {/* Status bar — renders only on Failed (matches the
              layout-level failure card) so the happy path has no
              engine chrome at all. */}
          {engineFailed && <StatusBar />}
        </div>
        </div>
      </div>

      {/* T-105: layout-level CreatePrincipalModal so the sidebar's
          empty-state CTA can open it. Chat and Dashboard keep their
          own local instances; only one is open at a time. */}
      <CreatePrincipalModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        onCreated={(name) => navigate({ to: "/chat/$pekoName", params: { pekoName: name } })}
      />
      <AddRemotePrincipalModal open={connectOpen} onClose={() => setConnectOpen(false)} />
      <ImportPekoModal open={importOpen} onClose={() => setImportOpen(false)} />
      <ChannelCreateModal
        open={channelCreateOpen}
        onClose={() => setChannelCreateOpen(false)}
        onCreated={(channelId) =>
          navigate({
            to: "/channels/$channelId",
            params: { channelId },
          })
        }
      />

      {/* The onboarding steps again, only when asked for (Settings →
          About → Replay onboarding). First-run setup shows them, and the
          privacy choice, once; nothing here appears by itself. */}
      <FirstRunWalkthrough />
      {/* Runtime ADR-153: a new device asks to join your account. */}
      <JoinRequestDialog />

      {/* Settings is a window over whatever page is open. */}
      {settings && <Settings key={settings.nonce} initial={settings.tab} onClose={closeSettings} />}
    </div>
  );
}