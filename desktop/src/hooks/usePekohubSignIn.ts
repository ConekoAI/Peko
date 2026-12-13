import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { afterPekohubSignIn, runOAuthFlow, type CameFrom, type OAuthConnectResult } from "./useRuntimes";
import { useSettings } from "./useSettings";
import {
  accountSignIn,
  accountSignInCancel,
  accountSignInCode,
  accountSignInRecovery,
  accountSignInStartOver,
  accountSignInWait,
  configuredHubUrl,
  deviceResetStop,
  recoveryKeyMake,
  hubAccount,
  localPerson,
  personPlaceBack,
  personPlaceNew,
  type SignInState,
} from "../lib/api";
import { carryProfileToHub } from "./useYourProfile";

/**
 * Where a sign-in stands, for the steps the app shows after the browser
 * (runtime ADR-151 D2): `decide` asks whether this folder's pekos come
 * along (D5), `code` waits for a code from a device already on the
 * account's list.
 */
export type SignInStep =
  | "idle"
  | "browser"
  | "decide"
  | "approve"
  | "startOver"
  | "startingOver"
  | "code"
  | "recoveryOffer"
  | "recoveryShown";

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
  // D3: the recovery key just made, shown once.
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  // The sign-in the engine still waits on: in memory only.
  const pending = useRef<OAuthConnectResult | null>(null);
  // Runtime ADR-151 §7 A2: where a sign-in that switched places came from,
  // to go back to if it stops.
  const cameFrom = useRef<CameFrom | null>(null);
  const attempt = useRef(0);
  // ADR-153: a wait for approval is under way.
  const waiting = useRef(false);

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

  /**
   * The engine now runs in another place: forget what was read from the
   * last one, except whether the app shows the sign-in screen, which the
   * screen itself decides once the sign-in is done.
   */
  async function resetOtherPlace() {
    await queryClient.resetQueries({ predicate: (q) => q.queryKey[0] !== "app-setup" });
  }

  /** Go where the engine's answer says. */
  async function follow(answer: SignInState) {
    setState(answer);
    if (answer.state === "signedIn") {
      pending.current = null;
      cameFrom.current = null;
      setStep("idle");
      await afterPekohubSignIn(queryClient);
      void queryClient.invalidateQueries({ queryKey: ["account-devices"] });
      void queryClient.invalidateQueries({ queryKey: ["principals"] });
      void carryProfile();
      // Runtime ADR-151 §8 R1: the recovery key is offered in Settings, not here.
      return;
    }
    if (answer.state === "startingOver") {
      // Runtime ADR-151 §8 R2: the wait is the account's, on PekoHub. The
      // person reads the date; closing ends the sign-in, signed out.
      setStep("startingOver");
      return;
    }
    if (answer.state === "needsApproval") {
      setStep("approve");
      if (!answer.ended) void waitForApproval(attempt.current);
      return;
    }
    setStep(answer.state === "needsCode" ? "code" : "decide");
  }

  /**
   * Runtime ADR-153: wait while a device already on the account approves
   * this one. The engine answers every twenty seconds or so; this goes on
   * until it is signed in, the ask ends, or the sign-in stops.
   */
  async function waitForApproval(mine: number) {
    if (waiting.current) return;
    waiting.current = true;
    try {
      while (mine === attempt.current) {
        const answer = await accountSignInWait(false);
        if (mine !== attempt.current) return;
        if (answer.state !== "needsApproval" || answer.ended) {
          waiting.current = false;
          await follow(answer);
          return;
        }
        setState(answer);
      }
    } catch (err) {
      if (mine === attempt.current) failed(err, t("hub.menu.signInFailed"));
    } finally {
      waiting.current = false;
    }
  }

  /** ADR-153: ask again, with a new number, after an ask ended. */
  async function askAgain() {
    setError(null);
    setBusy(true);
    try {
      await follow(await accountSignInWait(true));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** Runtime ADR-151 §8 R2: none of the devices is left; ask before starting over. */
  function confirmStartOver() {
    setError(null);
    setStep("startOver");
  }

  /** Back from the start-over question to the number. */
  function backToApproval() {
    setError(null);
    setStep("approve");
    void waitForApproval(attempt.current);
  }

  /** Runtime ADR-151 §8 R2: start the devices over with this computer as the first. */
  async function startOver() {
    setError(null);
    setBusy(true);
    try {
      ++attempt.current; // the approval wait stops
      await follow(await accountSignInStartOver());
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** R2: *Don't start over*: the reset stops, and the devices are asked again. */
  async function stopStartOver() {
    setError(null);
    setBusy(true);
    try {
      await deviceResetStop();
      await follow(await accountSignInWait(true));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** ADR-153 D5: for one release, a code from an older device still works. */
  function switchToCode() {
    setError(null);
    setStep("code");
  }

  /** D3: make the recovery key, and show it once. */
  async function makeRecoveryKey() {
    setError(null);
    setBusy(true);
    try {
      setRecoveryKey(await recoveryKeyMake());
      setStep("recoveryShown");
      void queryClient.invalidateQueries({ queryKey: ["account-devices"] });
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
  }

  /** D3: finish a sign-in that waits with the recovery key. */
  async function submitRecoveryKey(key: string) {
    setError(null);
    setBusy(true);
    try {
      await follow(await accountSignInRecovery(key));
    } catch (err) {
      failed(err, t("hub.menu.signInFailed"));
    } finally {
      setBusy(false);
    }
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
      // Everything read so far was another place's.
      if (result.switched) await resetOtherPlace();
      cameFrom.current ??= result.cameFrom;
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
   * D5's other answer: the no-account person's pekos stay theirs, and the
   * account signs in on a new place of its own (ADR-151 §7 A2).
   */
  async function keepHere() {
    const signIn = pending.current;
    if (!signIn) return;
    setError(null);
    setBusy(true);
    try {
      const opened = await personPlaceNew(signIn.hub, signIn.token);
      if (!cameFrom.current && opened.before) cameFrom.current = { before: opened.before, created: [] };
      if (opened.created) cameFrom.current?.created.push(opened.created);
      await resetOtherPlace();
      await follow(await accountSignIn(signIn.hub, signIn.token, signIn.bundle, false));
    } catch (err) {
      await goBack();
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

  /**
   * A sign-in that switched places and stopped goes back to the place it
   * came from, as it was; a place made for it goes while it is empty.
   */
  async function goBack() {
    const from = cameFrom.current;
    cameFrom.current = null;
    if (!from) return;
    await personPlaceBack(from.before, from.created).catch(() => undefined);
    await resetOtherPlace();
  }

  /** Stop: nothing of this sign-in is kept, and you are where you were. */
  async function cancel() {
    const engineWaits =
      step === "code" || step === "approve" || step === "startOver" || step === "startingOver";
    ++attempt.current;
    pending.current = null;
    setStep("idle");
    setState(null);
    setRecoveryKey(null);
    setError(null);
    setBusy(false);
    if (engineWaits) await accountSignInCancel().catch(() => undefined);
    await goBack();
  }

  return {
    signIn,
    bring,
    keepHere,
    submitCode,
    askAgain,
    switchToCode,
    confirmStartOver,
    backToApproval,
    startOver,
    stopStartOver,
    submitRecoveryKey,
    makeRecoveryKey,
    recoveryKey,
    cancel,
    step,
    state,
    busy,
    /** The browser step is under way. */
    signingIn: step === "browser",
    error,
  };
}
