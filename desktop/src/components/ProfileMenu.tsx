import { useEffect, useRef, useState } from "react";
import { Loader2, LogIn, LogOut, Pencil, RefreshCw, Unplug, User } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { usePekohubBundle, usePekohubLogout } from "../hooks/useRuntimes";
import { useSettings } from "../hooks/useSettings";
import { usePekohubSignIn } from "../hooks/usePekohubSignIn";
import { configuredHubUrl, runtimeHubDisconnect } from "../lib/api";
import { useYourProfile } from "../hooks/useYourProfile";
import ConfirmModal from "./modals/ConfirmModal";
import SignInSteps from "./SignInSteps";
import PeopleOnThisComputer from "./PeopleOnThisComputer";
import { YourFace, YourProfileCard, YourProfileModal } from "./YourProfile";
import { PEKOHUB_SIGN_IN_EVENT } from "../lib/pekohubSignIn";

/** The disconnect confirmation on screen, if any. */
type DisconnectStep = { kind: "confirm" } | { kind: "unsent"; count: number };

/**
 * Chrome-level profile menu — in the profile bar at the foot of the left
 * panel, accessible from any route. Owns the PekoHub OAuth sign-in / signed-in / sign-in-flight /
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
export default function ProfileMenu({
  variant = "face",
}: {
  /**
   * `face` is your face alone; `bar` adds your name and handle beside it,
   * for the profile bar under the chat list.
   */
  variant?: "face" | "bar";
} = {}) {
  const { t } = useTranslation();
  const { data: settings } = useSettings();
  const { data: bundle, isPending } = usePekohubBundle();
  const logout = usePekohubLogout();
  const queryClient = useQueryClient();

  const [open, setOpen] = useState(false);
  const signInFlow = usePekohubSignIn();
  const { signIn: handleSignIn, signingIn } = signInFlow;
  // The steps after the browser show their own error.
  const oauthError = signInFlow.step === "idle" ? signInFlow.error : null;
  const [disconnect, setDisconnect] = useState<DisconnectStep | null>(null);
  const [disconnecting, setDisconnecting] = useState(false);
  const [disconnectError, setDisconnectError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);

  const containerRef = useRef<HTMLDivElement>(null);

  const pekohubBaseUrl = configuredHubUrl(settings);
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
    <div ref={containerRef} className={variant === "bar" ? "relative min-w-0 flex-1" : "relative"}>
      <button
        onClick={() => setOpen((v) => !v)}
        disabled={isPending}
        aria-label={t("hub.menu.label")}
        aria-haspopup="menu"
        aria-expanded={open}
        title={
          isPending
            ? t("hub.menu.loading")
            : signedIn
              ? handle
                ? t("hub.menu.signedInAs", { handle })
                : t("hub.menu.signedIn")
              : t("hub.menu.signIn")
        }
        className={
          variant === "bar"
            ? "flex w-full min-w-0 items-center gap-2 rounded-lg p-1 text-left transition-colors hover:bg-surface-sunken"
            : "flex rounded-full transition-opacity hover:opacity-80"
        }
        data-testid="your-face"
      >
        <span
          className={[
            "flex h-8 w-8 shrink-0 items-center justify-center overflow-hidden rounded-full",
            isPending ? "animate-pulse bg-surface-sunken" : "",
            !isPending && (!profile || signingIn) ? "bg-surface-sunken text-fg-soft" : "",
          ].join(" ")}
        >
          {isPending ? null : signingIn ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : profile ? (
            <YourFace profile={profile} size="md" />
          ) : (
            <User className="h-4 w-4" />
          )}
        </span>
        {variant === "bar" && !isPending && (
          <span className="min-w-0 flex-1" data-testid="your-bar-name">
            <span className="block truncate text-sm font-semibold leading-tight text-fg">
              {profile?.name ?? t("hub.menu.signIn")}
            </span>
            {profile && (
              <span className="block truncate text-xs leading-tight text-fg-muted">
                {handle ? `@${handle}` : signedIn ? "PekoHub" : t("hub.profile.notOnHub")}
              </span>
            )}
          </span>
        )}
      </button>

      {editing && profile && (
        <YourProfileModal profile={profile} onClose={() => setEditing(false)} />
      )}

      {open && (
        <div
          role="menu"
          className="popover absolute bottom-full left-0 z-50 mb-3 max-h-[calc(100vh-8rem)] w-72 overflow-y-auto"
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
          <PeopleOnThisComputer
            onSwitched={() => setOpen(false)}
            onAdded={() => void handleSignIn()}
          />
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

      <SignInSteps signIn={signInFlow} onKeepHere={() => void signInFlow.keepHere()} />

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