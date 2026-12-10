import type { ChannelInfo, ChannelPerson } from "./api";

/**
 * Who a channel member is, by any form they appear as: their address, or
 * one of its aliases (a remote peko's `did:key`, a person's Hub address).
 */
export function findPerson(
  actor: string,
  people: ChannelPerson[] | undefined,
): ChannelPerson | null {
  if (!people) return null;
  return people.find((p) => p.address === actor || p.aliases.includes(actor)) ?? null;
}

/** Names of the group's pekos one can `@mention`, here or on other computers. */
export function mentionablePekos(people: ChannelPerson[] | undefined): string[] {
  const names: string[] = [];
  for (const p of people ?? []) {
    if (p.kind === "principal" && p.name && !names.includes(p.name)) names.push(p.name);
  }
  return names;
}

/**
 * The handles of a group's other people, to mention them as `@handle`.
 * A mention of a person is what it is between people: a way to say who
 * you mean. It starts nothing.
 */
export function mentionablePeople(people: ChannelPerson[] | undefined): string[] {
  const handles: string[] = [];
  for (const p of people ?? []) {
    if (p.kind === "user" && !p.you && p.handle && !handles.includes(p.handle)) handles.push(p.handle);
  }
  return handles;
}

/**
 * A post's `@<address>` mentions as `@name`: pekos write each other's
 * addresses (`@principal:hub:<id>`); people read names.
 */
export function namedMentions(text: string, people: ChannelPerson[] | undefined): string {
  if (!people?.length || !text.includes("@")) return text;
  return text.replace(/@((?:principal|user|peko):[\w:.@-]+[\w-])/g, (whole, address: string) => {
    const candidate = address.startsWith("peko:") ? `principal:${address.slice(5)}` : address;
    const who = findPerson(candidate, people);
    return who?.name ? `@${who.name}` : whole;
  });
}

/**
 * The group's owner when you manage it from here: you own it yourself
 * (runtime ADR-149 D1), or this computer is its home and the owner is one
 * of your pekos (runtime ADR-092 D1). Only then can you take members out
 * (ADR-133 D11).
 */
export function managedHere(info: ChannelInfo | undefined): string | null {
  const group = info?.group;
  if (!info || info.kind !== "group" || !group?.homeHere) return null;
  if (findPerson(group.owner, info.people)?.you) return group.owner;
  const ownerId = group.owner.match(/^principal:(?:local:)?(.+)$/)?.[1];
  return ownerId && info.pekos.some((p) => p.localId === ownerId) ? group.owner : null;
}
