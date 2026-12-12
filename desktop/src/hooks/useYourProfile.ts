import { useQuery, useQueryClient } from "@tanstack/react-query";

import {
  avatarGet,
  configuredHubUrl,
  hubAccount,
  hubAccountAvatarPreset,
  hubAccountAvatarReset,
  hubAccountAvatarSet,
  hubAccountBioSet,
  setPersonName,
  setPersonPicture,
  setPersonProfile,
  type HubAccount,
  type LocalPerson,
} from "../lib/api";
import { pictureHash } from "../lib/avatarPresets";
import { useLocalPerson } from "./usePrincipals";
import { usePekohubBundle } from "./useRuntimes";
import { useSettings } from "./useSettings";

/**
 * Your profile as the app shows it: your PekoHub profile while signed
 * in (PekoHub holds it, and edits go there), else the one on this
 * computer, which starts with a garden preset picked at random.
 */
export interface YourProfile {
  /** Signed in: this is your PekoHub profile. */
  onHub: boolean;
  /** The PekoHub the app signs in to. */
  hub: string;
  name: string;
  handle: string | null;
  /** A garden preset or `img:<hash>` (here); `null` for a picture in `picture`. */
  avatar: string | null;
  /** Your PekoHub picture as a `data:` URL, when it is not a preset. */
  picture: string | null;
  bio: string | null;
  /** Signed in, your picture is your sign-in provider's. */
  signInPicture: boolean;
  /** Signed out, you chose your picture (not the preset picked for you). */
  avatarChosen: boolean;
}

/**
 * The account the app is signed in to at `hub` (`null` when PekoHub no
 * longer takes the sign-in), read while `signedIn`.
 */
export function useHubAccount(hub: string, signedIn: boolean) {
  return useQuery({
    queryKey: ["hub-account", hub],
    queryFn: () => hubAccount(hub),
    enabled: signedIn,
    staleTime: 10 * 60_000,
    retry: false,
  });
}

/** Your profile, once the app knows enough to show it. */
export function useYourProfile(): { profile: YourProfile | null; signedIn: boolean; loading: boolean } {
  const { data: settings } = useSettings();
  const hub = configuredHubUrl(settings);
  const { data: bundle, isPending } = usePekohubBundle();
  const signedIn = bundle !== null && bundle !== undefined && !isPending;
  const { data: account } = useHubAccount(hub, signedIn);
  const { data: person } = useLocalPerson();
  const profile = account && signedIn
    ? hubProfile(hub, account, person)
    : person
      ? localProfile(hub, person)
      : null;
  return { profile, signedIn, loading: isPending };
}

function hubProfile(hub: string, account: HubAccount, person: LocalPerson | undefined): YourProfile {
  return {
    onHub: true,
    hub,
    name: account.displayName ?? person?.name ?? `@${account.handle}`,
    handle: account.handle,
    avatar: account.preset ?? null,
    picture: account.preset ? null : (account.avatar ?? null),
    bio: account.bio ?? null,
    signInPicture: !account.preset && !account.avatarUploaded,
    avatarChosen: true,
  };
}

function localProfile(hub: string, person: LocalPerson): YourProfile {
  return {
    onHub: false,
    hub,
    name: person.name ?? "",
    handle: person.handle,
    avatar: person.avatar ?? null,
    picture: null,
    bio: person.bio ?? null,
    signInPicture: false,
    avatarChosen: !!person.avatarChosen,
  };
}

/** A change to your profile; an absent field stays as it is. */
export interface ProfileChange {
  name?: string;
  bio?: string;
  /** A garden preset, or `""` for your sign-in picture (signed in) or the preset picked for you. */
  avatar?: string;
  /** Your own picture, standard base64 of the cropped image. */
  image?: string;
}

/**
 * Save `change` where your profile lives: PekoHub while signed in, else
 * this computer. Your name always goes through this computer, which
 * passes it on to PekoHub when signed in (runtime ADR-124).
 */
export function useSaveYourProfile() {
  const qc = useQueryClient();
  return async (profile: YourProfile, change: ProfileChange) => {
    if (change.name !== undefined) await setPersonName(change.name);
    if (profile.onHub) {
      if (change.bio !== undefined) await hubAccountBioSet(profile.hub, change.bio);
      if (change.image) await hubAccountAvatarSet(profile.hub, change.image);
      else if (change.avatar === "") await hubAccountAvatarReset(profile.hub);
      else if (change.avatar) await hubAccountAvatarPreset(profile.hub, change.avatar);
    } else {
      if (change.image) await setPersonPicture(change.image);
      if (change.bio !== undefined || (change.avatar !== undefined && !change.image)) {
        await setPersonProfile({
          bio: change.bio,
          avatar: change.image ? undefined : change.avatar,
        });
      }
    }
    await Promise.all([
      qc.invalidateQueries({ queryKey: ["hub-account"] }),
      qc.invalidateQueries({ queryKey: ["local-user-account"] }),
    ]);
  };
}

/**
 * Just signed in: what you set up on this computer and PekoHub lacks —
 * a picture you chose (PekoHub has only your sign-in picture) and a bio —
 * goes to PekoHub, so your profile carries over. Best effort: a failure
 * leaves PekoHub's as it is.
 */
export async function carryProfileToHub(hub: string, person: LocalPerson, account: HubAccount) {
  const tasks: Promise<void>[] = [];
  if (person.bio && !account.bio) tasks.push(hubAccountBioSet(hub, person.bio));
  if (person.avatarChosen && person.avatar && !account.preset && !account.avatarUploaded) {
    const hash = pictureHash(person.avatar);
    if (!hash) {
      tasks.push(hubAccountAvatarPreset(hub, person.avatar));
    } else {
      tasks.push(
        avatarGet(hash).then((dataUrl) => {
          const image = dataUrl?.split(",", 2)[1];
          return image ? hubAccountAvatarSet(hub, image) : undefined;
        }),
      );
    }
  }
  await Promise.allSettled(tasks);
}
