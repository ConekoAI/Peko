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

/** How you stand in a group, as far as running it goes. */
export type GroupStanding = "owner" | "admin" | null;

/** Whether `person` is the group's owner. */
export function isGroupOwner(info: ChannelInfo | undefined, person: ChannelPerson): boolean {
  const owner = info?.group?.owner;
  return !!owner && (person.address === owner || person.aliases.includes(owner));
}

/** Whether `person` is one of the group's admins. */
export function isGroupAdmin(info: ChannelInfo | undefined, person: ChannelPerson): boolean {
  return (info?.group?.admins ?? []).some((a) => person.address === a || person.aliases.includes(a));
}

/**
 * Whether you run this group from here: as its owner (yourself, or
 * through a peko of yours that owns it), or as one of its admins. An
 * admin runs a group only when it has a signed member list (runtime
 * ADR-149); in an older group everything is its owner's, at its home.
 */
export function yourStanding(info: ChannelInfo | undefined): GroupStanding {
  if (managedHere(info)) return "owner";
  const you = info?.people?.find((p) => p.you);
  if (info?.kind === "group" && info.group?.signed && you && isGroupAdmin(info, you)) return "admin";
  return null;
}

/** What you may do to one member of a group. */
export interface MemberPowers {
  makeAdmin: boolean;
  removeAdmin: boolean;
  handOver: boolean;
  remove: boolean;
}

/**
 * What the engine would let you do to `person`, so nothing is offered
 * that it would refuse (runtime `Roster::may`):
 *
 * - the owner makes and unmakes admins, removes anyone else, and hands
 *   the group to another member;
 * - an admin makes and unmakes admins and removes plain members;
 * - nobody changes the owner, and a group is handed over only when it
 *   has a signed member list.
 */
export function memberPowers(info: ChannelInfo | undefined, person: ChannelPerson): MemberPowers {
  const none = { makeAdmin: false, removeAdmin: false, handOver: false, remove: false };
  const standing = yourStanding(info);
  if (!info || !standing || isGroupOwner(info, person)) return none;
  const signed = !!info.group?.signed;
  const admin = isGroupAdmin(info, person);
  // Without a signed list only the owner chooses admins.
  const chooses = standing === "owner" || signed;
  return {
    makeAdmin: chooses && !admin,
    removeAdmin: chooses && admin,
    handOver: standing === "owner" && signed,
    remove: !person.you && (standing === "owner" || !admin),
  };
}

/** Whether you may rename the group: its owner or an admin, with a signed member list. */
export function mayRename(info: ChannelInfo | undefined): boolean {
  return !!info?.group?.signed && yourStanding(info) !== null;
}
