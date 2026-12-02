import { useQuery } from "@tanstack/react-query";

import { avatarGet, type AvatarSource } from "../lib/api";
import { pictureHash } from "../lib/avatarPresets";

/**
 * An uploaded picture (`img:<hash>`, runtime ADR-137) as a `data:` URL,
 * through the engine: this computer's pekos, its cache, the peko's
 * computer, or PekoHub's copy of a public one. A picture never changes
 * under its name, so it is kept for the session; `null` while loading or
 * when it can't be had (the face shows initials).
 */
export function useAvatarPicture(avatar: string | null | undefined, source?: AvatarSource) {
  const hash = pictureHash(avatar);
  const { data } = useQuery({
    queryKey: [
      "avatar-picture",
      hash,
      source?.name ?? null,
      source?.principalDid ?? null,
      source?.runtimeId ?? null,
      source?.hubId ?? null,
      source?.public ?? false,
    ],
    queryFn: () => avatarGet(hash as string, source),
    enabled: hash !== null,
    staleTime: Infinity,
    gcTime: 30 * 60_000,
    retry: false,
  });
  return data ?? null;
}
