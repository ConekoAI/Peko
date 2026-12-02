/**
 * The avatar presets bundled with the app (`public/avatars/<set>/`). A
 * peko's `identity.avatar` names one as `<set>:<id>`, e.g. `garden:aloe`;
 * the runtime picks one at random for a peko made without an avatar
 * (`principal::config::AVATAR_PRESETS`). Anything else in `avatar` is a
 * legacy emoji or monogram and is drawn as text.
 */

export interface AvatarPreset {
  /** What `identity.avatar` holds: `garden:aloe`. */
  value: string;
  /** Shown as the picker button's label. */
  name: string;
  /** Image URL under the app's public assets. */
  src: string;
}

const GARDEN: Array<[id: string, name: string]> = [
  ["aloe", "Aloe"],
  ["sage", "Sage"],
  ["dill", "Dill"],
  ["kale", "Kale"],
  ["leek", "Leek"],
  ["chard", "Chard"],
  ["yuzu", "Yuzu"],
  ["pear", "Pear"],
  ["peach", "Peach"],
  ["maize", "Maize"],
  ["cacao", "Cacao"],
  ["strawberry", "Strawberry"],
  ["acorn", "Acorn"],
  ["iris", "Iris"],
  ["rose", "Rose"],
  ["poppy", "Poppy"],
  ["tulip", "Tulip"],
  ["pansy", "Pansy"],
  ["lotus", "Lotus"],
  ["daisy", "Daisy"],
  ["lupin", "Lupin"],
  ["moss", "Moss"],
  ["fern", "Fern"],
  ["bunny-ear-cactus", "Bunny Ear Cactus"],
  ["maple", "Maple"],
  ["hosta", "Hosta"],
  ["kudzu", "Kudzu"],
  ["venus-flytrap", "Venus Flytrap"],
  ["tree-frog", "Tree Frog"],
  ["rabbit", "Rabbit"],
  ["hedgehog", "Hedgehog"],
  ["squirrel", "Squirrel"],
  ["field-mouse", "Field Mouse"],
  ["duckling", "Duckling"],
  ["tortoise", "Tortoise"],
];

export const AVATAR_PRESETS: readonly AvatarPreset[] = GARDEN.map(([id, name]) => ({
  value: `garden:${id}`,
  name,
  src: `${import.meta.env.BASE_URL}avatars/garden/${id}.png`,
}));

const BY_VALUE = new Map(AVATAR_PRESETS.map((p) => [p.value, p]));

/** The preset `avatar` names, if it names one this app ships. */
export function avatarPreset(avatar: string | null | undefined): AvatarPreset | null {
  return (avatar && BY_VALUE.get(avatar.trim())) || null;
}

/** A preset picked at random, for a new peko's starting face. */
export function randomAvatarPreset(): AvatarPreset {
  return AVATAR_PRESETS[Math.floor(Math.random() * AVATAR_PRESETS.length)];
}

/**
 * The hash an uploaded picture's avatar names (`img:<hash>`, runtime
 * ADR-137): 26 characters of lowercase base32. `null` for anything else.
 */
export function pictureHash(avatar: string | null | undefined): string | null {
  const match = avatar?.trim().match(/^img:([a-z2-7]{26})$/);
  return match ? match[1] : null;
}
