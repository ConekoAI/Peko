import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { afterPekohubSignIn, runOAuthFlow } from "./useRuntimes";
import { useSettings } from "./useSettings";
import { configuredHubUrl, hubAccount, localPerson } from "../lib/api";
import { carryProfileToHub } from "./useYourProfile";

/**
 * Signing in to PekoHub, wherever it is offered: the profile menu and the
 * first-run setup. It opens PekoHub in the browser (where a new person
 * makes their account too), waits to be sent back, and links this
 * computer to the account.
 *
 * Starting again while an attempt waits (its browser page never loaded,
 * say) begins a new one; the old one ends without a word, and only the
 * latest sets the state.
 */
export function usePekohubSignIn() {
  const { t } = useTranslation();
  const { data: settings } = useSettings();
  const queryClient = useQueryClient();
  const [signingIn, setSigningIn] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const attempt = useRef(0);

  const baseUrl = configuredHubUrl(settings);
  const scope = settings?.find((s) => s.key === "pekohub.oauth_scope")?.value ?? "runtimes:read";

  /**
   * Just signed in: a picture or bio you set up on this computer goes to
   * PekoHub when it has none, so your profile carries over.
   */
  async function carryProfile() {
    try {
      const [account, person] = await Promise.all([hubAccount(baseUrl), localPerson()]);
      if (!account) return;
      await carryProfileToHub(baseUrl, person, account);
      await queryClient.invalidateQueries({ queryKey: ["hub-account"] });
    } catch {
      // Best effort: PekoHub's profile stays as it is.
    }
  }

  async function signIn() {
    const mine = ++attempt.current;
    setError(null);
    setSigningIn(true);
    try {
      const result = await runOAuthFlow({ baseUrl, scope });
      if (mine !== attempt.current) return;
      // The token is stored now: show it (the cached "not signed in"
      // would otherwise stand until something refetched it).
      await afterPekohubSignIn(queryClient);
      void carryProfile();
      if (!result.registered) {
        setError(t("hub.menu.connectFailed", { error: result.error ?? t("hub.menu.unknownError") }));
      }
    } catch (err) {
      if (mine !== attempt.current) return;
      setError(err instanceof Error ? err.message : t("hub.menu.signInFailed"));
    } finally {
      if (mine === attempt.current) setSigningIn(false);
    }
  }

  return { signIn, signingIn, error };
}
