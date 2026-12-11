import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { afterPekohubSignIn, runOAuthFlow, type OAuthConnectResult } from "./useRuntimes";
import { useSettings } from "./useSettings";
import {
  accountSignIn,
  accountSignInCancel,
  accountSignInCode,
  configuredHubUrl,
  hubAccount,
  localPerson,
  peopleList,
  personAdd,
  personSwitch,
  type SignInState,
} from "../lib/api";
import { carryProfileToHub } from "./useYourProfile";

/**
 * Where a sign-in stands, for the steps the app shows after the browser
 * (runtime ADR-151 D2): `decide` asks whether this folder's pekos come
 * along (D5), `code` waits for a code from a device already on the
 * account's list.
 */
export type SignInStep = "idle" | "browser" | "decide" | "code";

/**
 * Signing in to PekoHub, wherever it is offered: the profile menu and the
 * first-run setup. It opens PekoHub in the browser (where a new person
 * makes their account too), waits to be sent back, and has the engine
 * sign this folder in: the computer joins the account's device list on
 * the spot, as its first device or with a code from one already on it.
 * Until then nothing is kept.
 *
 * Starting again while an attempt waits (its browser page never loaded,
 * say) begins a new one; the old one ends without a word, and only the
 * latest sets the state.
 */
export function usePekohubSignIn() {
  const { t } = useTranslation();
  const { data: settings } = useSettings();
  const queryClient = useQueryClient();
  const [step, setStep] = useState<SignInStep>("idle");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [state, setState] = useState<SignInState | null>(null);
  // The sign-in the engine still waits on: in memory only.
  const pending = useRef<OAuthConnectResult | null>(null);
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

  /** Go where the engine's answer says. */
  async function follow(answer: SignInState) {
    setState(answer);
    if (answer.state === "signedIn") {
      pending.current = null;
      setStep("idle");
      await afterPekohubSignIn(queryClient);
      void queryClient.invalidateQueries({ queryKey: ["account-devices"] });
      void queryClient.invalidateQueries({ queryKey: ["principals"] });
      void carryProfile();
      return;
    }
    setStep(answer.state === "needsCode" ? "code" : "decide");
  }

  function failed(err: unknown, fallback: string) {
    setError(err instanceof Error ? err.message : typeof err === "string" ? err : fallback);
  }

  async function signIn() {
    const mine = ++attempt.current;
    setError(null);
    setStep("browser");
    setBusy(true);
    try {
      const result = await runOAuthFlow({ baseUrl, scope });
      if (mine !== attempt.current) return;
      pending.current = result;
      await follow(result.state);
    } catch (err) {
      if (mine !== attempt.current) return;
      setStep("idle");
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      if (mine === attempt.current) setBusy(false);
    }
  }

  /** D5: this folder's pekos come along. */
  async function bring() {
    const signIn = pending.current;
    if (!signIn) return;
    setError(null);
    setBusy(true);
    try {
      await follow(await accountSignIn(signIn.hub, signIn.token, signIn.bundle, true));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /**
   * D5's other answer: this folder's pekos stay here, and the account
   * signs in on a folder of its own: the one it has on this computer
   * already, else a new one (D6).
   */
  async function keepHere() {
    const signIn = pending.current;
    if (!signIn) return;
    setError(null);
    setBusy(true);
    try {
      const handle = signIn.state.handle ?? "";
      const theirs = (await peopleList()).find(
        (p) => !p.open && !!handle && p.handle === handle,
      );
      if (theirs) await personSwitch(theirs.home);
      else await personAdd(handle || "person");
      // Everything read so far was the other folder's.
      await queryClient.resetQueries();
      await follow(await accountSignIn(signIn.hub, signIn.token, signIn.bundle, false));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** D2: finish with a code from a device already on the list. */
  async function submitCode(code: string) {
    setError(null);
    setBusy(true);
    try {
      await follow(await accountSignInCode(code));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** Stop: nothing of this sign-in is kept. */
  async function cancel() {
    const waiting = step === "code";
    ++attempt.current;
    pending.current = null;
    setStep("idle");
    setState(null);
    setError(null);
    setBusy(false);
    if (waiting) await accountSignInCancel().catch(() => undefined);
  }

  return {
    signIn,
    bring,
    keepHere,
    submitCode,
    cancel,
    step,
    state,
    busy,
    /** The browser step is under way. */
    signingIn: step === "browser",
    error,
  };
}
