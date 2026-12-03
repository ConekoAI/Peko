import { useEffect, useRef, useState } from "react";
import { Loader2, LogIn, LogOut, Pencil, RefreshCw, Unplug, User } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import {
  afterPekohubSignIn,
  usePekohubBundle,
  usePekohubLogout,
  runOAuthFlow,
} from "../hooks/useRuntimes";
import { useSettings } from "../hooks/useSettings";
import { configuredHubUrl, hubAccount, localPerson, runtimeHubDisconnect } from "../lib/api";
import { carryProfileToHub, useYourProfile } from "../hooks/useYourProfile";
import ConfirmModal from "./modals/ConfirmModal";
import { YourFace, YourProfileCard, YourProfileModal } from "./YourProfile";
import { PEKOHUB_SIGN_IN_EVENT } from "../lib/pekohubSignIn";

/** The disconnect confirmation on screen, if any. */
type DisconnectStep = { kind: "confirm" } | { kind: "unsent"; count: number };

/**
 * Chrome-level profile menu — top of the AppRail, accessible from any
 * route. Owns the PekoHub OAuth sign-in / signed-in / sign-in-flight /
 * sign-out lifecycle, replacing the buried Settings → Connected
 * Runtimes → "Sign in with PekoHub" button (and the now-removed
 * Registry → Log In modal).
 *
 * States:
 *   - loading:  usePekohubBundle.isPending (avatar skeleton)
 *   - signed-out:   no bundle stored (User icon)
 *   - signing-in:   runOAuthFlow in flight (spinner)
 *   - signed-in:    bundle stored (indigo checkmark)
 *
 * Reuses (no new auth code):
 *   - usePekohubBundle / usePekohubLogout / runOAuthFlow from useRuntimes.ts
 *   - Pekohub base URL / OAuth scope from useSettings() (same keys
 *     Settings.tsx read — the Add Remote modal still needs them)
 *   - start_oauth_callback_listener Tauri command is already called
 *     by runOAuthFlow.
 */
export default function ProfileMenu() {
  const { t } = useTranslation();
  const { data: settings } = useSettings();
  const { data: bundle, isPending } = usePekohubBundle();
  const logout = usePekohubLogout();
  const queryClient = useQueryClient();

  const [open, setOpen] = useState(false);
  const [signingIn, setSigningIn] = useState(false);
  const [oauthError, setOauthError] = useState<string | null>(null);
  const [disconnect, setDisconnect] = useState<DisconnectStep | null>(null);
  const [disconnecting, setDisconnecting] = useState(false);
  const [disconnectError, setDisconnectError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);

  const containerRef = useRef<HTMLDivElement>(null);
  // The latest sign-in attempt. Pressing Sign in again while one waits
  // (its browser page never loaded, say) starts a new one; the old one
  // ends without a word, and only the latest attempt sets the state.
  const attempt = useRef(0);

  const pekohubBaseUrl =
    configuredHubUrl(settings);
  const oauthScope =
    settings?.find((s) => s.key === "pekohub.oauth_scope")?.value ??
    "runtimes:read";

  const signedIn = bundle !== null && bundle !== undefined && !isPending;
  // You, for the rail button and the card: your PekoHub profile while
  // signed in, else the one on this computer.
  const { profile } = useYourProfile();
  const handle = profile?.onHub ? profile.handle : null;

  // Elsewhere in the app (a fresh computer's empty chat page) asks to
  // sign in: open the menu and start, so this menu stays the one owner
  // of the sign-in state.
  useEffect(() => {
    function handleRequest() {
      setOpen(true);
      void handleSignIn();
    }
    window.addEventListener(PEKOHUB_SIGN_IN_EVENT, handleRequest);
    return () => window.removeEventListener(PEKOHUB_SIGN_IN_EVENT, handleRequest);
  });

  // Outside-click + Escape close the dropdown.
  useEffect(() => {
    if (!open) return;
    function handleMouseDown(e: MouseEvent) {
      if (
        containerRef.current &&
        !containerRef.current.contains(e.target as Node)
      ) {
        setOpen(false);
      }
    }
    function handleKey(e: KeyboardEvent) {
      if (e.key === "Escape") setOpen(false);
    }
    document.addEventListener("mousedown", handleMouseDown);
    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("mousedown", handleMouseDown);
      document.removeEventListener("keydown", handleKey);
    };
  }, [open]);

  /**
   * Just signed in: a picture or bio you set up on this computer goes to
   * PekoHub when it has none, so your profile carries over.
   */
  async function carryProfile() {
    try {
      const [account, person] = await Promise.all([hubAccount(pekohubBaseUrl), localPerson()]);
      if (!account) return;
      await carryProfileToHub(pekohubBaseUrl, person, account);
      await queryClient.invalidateQueries({ queryKey: ["hub-account"] });
    } catch {
      // Best effort: PekoHub's profile stays as it is.
    }
  }

  async function handleSignIn() {
    const mine = ++attempt.current;
    setOauthError(null);
    setSigningIn(true);
    try {
      const result = await runOAuthFlow({
        baseUrl: pekohubBaseUrl,
        scope: oauthScope,
      });
      if (mine !== attempt.current) return;
      // The token is stored now: show it (the cached "not signed in"
      // would otherwise stand until something refetched it).
      await afterPekohubSignIn(queryClient);
      void carryProfile();
      if (!result.registered) {
        setOauthError(
          t("hub.menu.connectFailed", { error: result.error ?? t("hub.menu.unknownError") }),
        );
      }
    } catch (err) {
      if (mine !== attempt.current) return;
      setOauthError(
        err instanceof Error
          ? err.message
          : t("hub.menu.signInFailed"),
      );
    } finally {
      if (mine === attempt.current) setSigningIn(false);
    }
  }

  function handleSignOut() {
    logout.mutate(pekohubBaseUrl);
    setOpen(false);
  }

  /**
   * Disconnect this computer (runtime ADR-091 D5), then sign out. A first
   * try changes nothing while messages are undelivered; the second
   * confirmation names them and goes on anyway.
   */
  async function handleDisconnect(discardUnsent: boolean) {
    setDisconnecting(true);
    setDisconnectError(null);
    try {
      const result = await runtimeHubDisconnect(pekohubBaseUrl, discardUnsent);
      if (!result.done && result.unsent) {
        setDisconnect({ kind: "unsent", count: result.unsent });
        return;
      }
      setDisconnect(null);
      // The local user is no longer linked to the account.
      void queryClient.invalidateQueries({ queryKey: ["local-user-account"] });
      logout.mutate(pekohubBaseUrl);
    } catch (err) {
      setDisconnect(null);
      setDisconnectError(err instanceof Error ? err.message : String(err));
      setOpen(true);
    } finally {
      setDisconnecting(false);
    }
  }

  function handleMenuItemClose() {
    setOpen(false);
  }

  return (
    <div ref={containerRef} className="relative">
      <button
        onClick={() => setOpen((v) => !v)}
        disabled={isPending}
        aria-label={t("hub.menu.label")}
        title={
          isPending
            ? t("hub.menu.loading")
            : signedIn
              ? handle
                ? t("hub.menu.signedInAs", { handle })
                : t("hub.menu.signedIn")
              : t("hub.menu.signIn")
        }
        className={[
          "flex h-11 w-11 items-center justify-center overflow-hidden rounded-full transition-all duration-200",
          isPending
            ? "animate-pulse bg-surface-sunken"
            : "ring-2 ring-transparent hover:ring-fg-subtle/60",
          !isPending && !profile ? "bg-surface-sunken text-fg-soft" : "",
        ].join(" ")}
        data-testid="your-face"
      >
        {isPending ? null : signingIn ? (
          <Loader2 className="h-5 w-5 animate-spin" />
        ) : profile ? (
          <YourFace profile={profile} size="xl" />
        ) : (
          <User className="h-5 w-5" />
        )}
      </button>

      {editing && profile && (
        <YourProfileModal profile={profile} onClose={() => setEditing(false)} />
      )}

      {open && (
        <div
          role="menu"
          className="popover absolute bottom-0 left-full z-50 ml-3 max-h-[calc(100vh-3rem)] w-72 overflow-y-auto"
        >
          {profile && (
            <>
              <YourProfileCard profile={profile} />
              <button
                role="menuitem"
                data-testid="edit-your-profile"
                onClick={() => {
                  setEditing(true);
                  setOpen(false);
                }}
                className="menu-item"
              >
                <Pencil className="h-4 w-4" />
                {t("hub.menu.editProfile")}
              </button>
              <div className="my-1 h-px bg-line" />
            </>
          )}
          <div className="px-2.5 pb-1.5 pt-1 text-xs font-medium text-fg-muted">
            {signedIn
              ? handle
                ? t("hub.menu.headerHandle", { handle })
                : t("hub.menu.signedIn")
              : t("hub.menu.notSignedIn")}
          </div>

          {!signedIn && (
            <button
              role="menuitem"
              data-testid="pekohub-signin"
              onClick={handleSignIn}
              className="menu-item"
            >
              {signingIn ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <LogIn className="h-4 w-4" />
              )}
              {signingIn ? t("hub.menu.signInAgain") : t("hub.menu.signInWith")}
            </button>
          )}

          {signedIn && (
            <button
              role="menuitem"
              data-testid="pekohub-signout"
              onClick={handleSignOut}
              disabled={logout.isPending}
              className="menu-item hover:bg-danger-soft hover:text-danger"
            >
              {logout.isPending ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <LogOut className="h-4 w-4" />
              )}
              {t("hub.menu.signOut")}
            </button>
          )}

          {signedIn && (
            <button
              role="menuitem"
              data-testid="pekohub-disconnect"
              onClick={() => {
                setDisconnect({ kind: "confirm" });
                setOpen(false);
              }}
              disabled={disconnecting}
              className="menu-item hover:bg-danger-soft hover:text-danger"
            >
              {disconnecting ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <Unplug className="h-4 w-4" />
              )}
              {t("hub.menu.disconnect")}
            </button>
          )}

          {signedIn && (
            <>
              <div className="my-1 h-px bg-line" />
              <button
                role="menuitem"
                onClick={() => {
                  handleSignIn();
                  handleMenuItemClose();
                }}
                disabled={signingIn}
                className="menu-item"
              >
                {signingIn ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <RefreshCw className="h-4 w-4" />
                )}
                {t("hub.menu.relink")}
              </button>
            </>
          )}

          {(signingIn || oauthError) && (
            <div className="note-info mx-1 mb-1 mt-2 block text-xs">
              {signingIn &&
                t("hub.menu.waiting")}
              {oauthError && (
                <span className="block text-danger">
                  {oauthError}
                </span>
              )}
            </div>
          )}

          {disconnectError && (
            <div
              data-testid="pekohub-disconnect-error"
              className="note-danger mx-1 mb-1 mt-2 block text-xs"
            >
              {t("hub.menu.disconnectFailed", { error: disconnectError })}
            </div>
          )}
        </div>
      )}

      <ConfirmModal
        open={disconnect?.kind === "confirm"}
        title={t("hub.disconnect.title")}
        message={t("hub.disconnect.message")}
        confirmText={disconnecting ? t("hub.disconnect.confirming") : t("hub.disconnect.confirm")}
        variant="danger"
        onConfirm={() => void handleDisconnect(false)}
        onCancel={() => setDisconnect(null)}
      />
      <ConfirmModal
        open={disconnect?.kind === "unsent"}
        title={t("hub.disconnect.unsentTitle")}
        message={t("hub.disconnect.unsentMessage", {
          count: disconnect?.kind === "unsent" ? disconnect.count : 0,
        })}
        confirmText={disconnecting ? t("hub.disconnect.confirming") : t("hub.disconnect.anyway")}
        cancelText={t("hub.disconnect.wait")}
        variant="danger"
        onConfirm={() => void handleDisconnect(true)}
        onCancel={() => setDisconnect(null)}
      />
    </div>
  );
}