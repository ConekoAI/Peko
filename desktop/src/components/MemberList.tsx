import { useRef, useState } from "react";
import {
  useChangeChannelWakes,
  useChannelInfo,
  useChannelMembers,
  useChannelWakes,
  useRemoveGroupMember,
  useSetChannelWake,
  useSetGroupAdmin,
  useTransferGroup,
} from "../hooks/useChannels";
import type { ChannelInfo, ChannelPerson, ChannelWakes, WakePolicy } from "../lib/api";
import { isGroupAdmin, isGroupOwner, memberPowers, type MemberPowers } from "../lib/channelPeople";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { Check, Crown, Gauge, Loader2, ShieldMinus, ShieldPlus, UserMinus, UserRound } from "lucide-react";
import ConfirmModal from "./modals/ConfirmModal";
import { useTranslation } from "react-i18next";
import { usePekoDirectory } from "../hooks/usePekoDirectory";
import PekoAvatar from "./peko/PekoAvatar";
import { PersonFace, PersonProfileModal } from "./PersonFace";
import ContextMenu, { MenuDivider } from "./ContextMenu";
import PekoProfileModal from "./modals/PekoProfileModal";
import RuntimeBadge from "./RuntimeBadge";
import type { MemberProvenance } from "../types";

/**
 * PR-1 read-only member list for a single channel. Renders the
 * principals currently in the channel, grouped into "Local" (on
 * this runtime) and "Remote" (on a peer runtime).
 *
 * PR-3b / P1.2 attribution: when the IPC returns `memberProvenance`
 * (parallel array of `{principal, runtimeId}` rows), the list is
 * split by `runtimeId === null` so remote members are visibly
 * attributable. Pre-PR-3b runtimes omit the field and every member
 * is bucketed as local — preserves the PR-1 fallback behavior.
 *
 * Empty provenance ⇒ every member is local. Empty `members` ⇒ the
 * "No members yet" empty state.
 */
export default function MemberList({
  channelId,
  runtimeId,
}: {
  channelId: string;
  runtimeId?: string;
}) {
  const { t } = useTranslation();
  const { data, isLoading } = useChannelMembers(channelId, runtimeId);
  const directory = usePekoDirectory();
  const { data: info } = useChannelInfo(channelId);
  // Wake policy per peko hosted here, by local id (groups only: a DM
  // always wakes on human posts).
  const wakeOf = new Map(
    info?.kind === "group" ? info.pekos.map((p) => [p.localId, p] as const) : [],
  );

  if (isLoading) {
    return (
      <div className="flex items-center gap-2 p-4 text-xs text-fg-subtle">
        <Loader2 className="h-3.5 w-3.5 animate-spin" />
        {t("channel.members.loading")}
      </div>
    );
  }

  // The runtime's roster names everyone once, those on other computers
  // too (runtime ChannelInfo `people`).
  if (info?.people && info.people.length > 0) {
    return (
      <PeopleList channelId={channelId} people={info.people} wakeOf={wakeOf} info={info} />
    );
  }

  const members = data?.members ?? [];
  const provenance = data?.memberProvenance;

  if (members.length === 0) {
    return (
      <div className="p-4 text-xs text-fg-subtle">
        {t("channel.members.empty")}
      </div>
    );
  }

  // Build a lookup so we can tell local vs remote when attribution
  // is present. If attribution is missing, fall back to the PR-1
  // "everyone is local" rendering for back-compat.
  const provenanceByPrincipal = new Map<string, MemberProvenance>();
  provenance?.forEach((row) => provenanceByPrincipal.set(row.principal, row));

  const local: string[] = [];
  const remote: MemberProvenance[] = [];
  for (const principal of members) {
    const row = provenanceByPrincipal.get(principal);
    if (row && row.runtimeId !== null) {
      remote.push(row);
    } else {
      local.push(principal);
    }
    // If `row` is undefined (attribution missing for this principal),
    // we treat the principal as local — matches the PR-1 fallback.
  }

  const hasAttribution = provenanceByPrincipal.size > 0;

  return (
    <div className="p-3">
      <section data-testid="channel-members-local">
        <div className="eyebrow mb-1.5 px-2">
          {t("channel.members.local")} — {local.length}
        </div>
        <ul className="flex flex-col gap-0.5">
          {local.map((did) => {
            const who = directory.resolve(did);
            return (
              <MemberRow
                key={did}
                channelId={channelId}
                address={did}
                who={who}
                wakePeko={wakeOf.get(did.replace(/^principal:(local:)?/, ""))}
              />
            );
          })}
        </ul>
      </section>

      {remote.length > 0 && (
        <section className="mt-3" data-testid="channel-members-remote">
          <div className="eyebrow mb-1.5 px-2">
            {t("channel.members.remote")} — {remote.length}
          </div>
          <ul className="flex flex-col gap-0.5">
            {remote.map((row) => (
              <MemberRow
                key={row.principal}
                channelId={channelId}
                address={row.principal}
                who={directory.resolve(row.principal)}
                badge={
                  <RuntimeBadge runtimeId={row.runtimeId ?? "local"} showLabel={hasAttribution} />
                }
              />
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}

type Who = ReturnType<ReturnType<typeof useChannelDirectory>["resolve"]>;
type WakePeko = { name: string; localId: string; wake: WakePolicy };

/** Everyone in the group once: on this computer, then elsewhere. */
function PeopleList({
  channelId,
  people,
  wakeOf,
  info,
}: {
  channelId: string;
  people: ChannelPerson[];
  wakeOf: Map<string, WakePeko>;
  /** The group: who owns it, who its admins are, and how you stand in it. */
  info: ChannelInfo;
}) {
  const { t } = useTranslation();
  const directory = useChannelDirectory(channelId);
  const here = people.filter((p) => p.here || p.you);
  const elsewhere = people.filter((p) => !p.here && !p.you);
  const row = (p: ChannelPerson) => {
    const localId = p.address.match(/^principal:local:(.+)$/)?.[1];
    return (
      <MemberRow
        key={p.address}
        channelId={channelId}
        address={p.address}
        who={directory.resolve(p.address)}
        wakePeko={localId ? wakeOf.get(localId) : undefined}
        rank={isGroupOwner(info, p) ? "owner" : isGroupAdmin(info, p) ? "admin" : null}
        powers={memberPowers(info, p)}
      />
    );
  };
  return (
    <div className="p-3">
      <section data-testid="channel-members-local">
        <div className="eyebrow mb-1.5 px-2">
          {t("channel.members.here")} — {here.length}
        </div>
        <ul className="flex flex-col gap-0.5">{here.map(row)}</ul>
      </section>
      {elsewhere.length > 0 && (
        <section className="mt-3" data-testid="channel-members-remote">
          <div className="eyebrow mb-1.5 px-2">
            {t("channel.members.elsewhere")} — {elsewhere.length}
          </div>
          <ul className="flex flex-col gap-0.5">{elsewhere.map(row)}</ul>
        </section>
      )}
    </div>
  );
}

const NO_POWERS: MemberPowers = { makeAdmin: false, removeAdmin: false, handOver: false, remove: false };

/**
 * One member: their face and name, a person and a peko alike. A click
 * opens their profile. What you may set about them is in the menu a
 * right-click opens: when one of your pekos replies here and how often
 * others may wake it, who is an admin, handing the group over, and
 * taking them out of it. One of your pekos also carries its spend meter.
 */
function MemberRow({
  channelId,
  address,
  who,
  wakePeko,
  rank = null,
  powers = NO_POWERS,
  badge,
}: {
  channelId: string;
  address: string;
  who: Who;
  /** Set for a peko of yours on this computer, in a group. */
  wakePeko?: WakePeko;
  rank?: "owner" | "admin" | null;
  powers?: MemberPowers;
  badge?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const setAdmin = useSetGroupAdmin(channelId);
  const transfer = useTransferGroup(channelId);
  const remove = useRemoveGroupMember(channelId);
  const setWake = useSetChannelWake(channelId);
  const { data: wakes } = useChannelWakes(wakePeko ? channelId : undefined, wakePeko?.name);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  // The profile card opens beside the row.
  const row = useRef<HTMLLIElement>(null);
  const [profile, setProfile] = useState(false);
  const [limit, setLimit] = useState(false);
  const [handing, setHanding] = useState(false);
  const [removing, setRemoving] = useState(false);

  const name = who.label;
  const isPerson = !who.peko;
  // A person's card comes from PekoHub; a peko's, from this computer when it is yours.
  const hasProfile = isPerson || !!wakePeko;
  const manages = powers.makeAdmin || powers.removeAdmin || powers.handOver;
  const hasMenu = hasProfile || !!wakePeko || manages || powers.remove;
  const error = setAdmin.error ?? transfer.error ?? remove.error ?? setWake.error;
  const wake = wakePeko ? (setWake.isPending ? (setWake.variables?.wake ?? wakePeko.wake) : wakePeko.wake) : null;

  function pick(run: () => void) {
    setMenu(null);
    run();
  }

  return (
    <li
      ref={row}
      className={[
        "rounded-lg text-sm text-fg-soft transition-colors hover:bg-surface-sunken",
        profile ? "bg-surface-sunken" : "",
      ].join(" ")}
      data-testid={`channel-member-${address}`}
      onContextMenu={(e) => {
        if (!hasMenu) return;
        e.preventDefault();
        setMenu({ x: e.clientX, y: e.clientY });
      }}
    >
      <div className="flex items-center gap-1 pr-1">
        <button
          type="button"
          onClick={() => hasProfile && setProfile((was) => !was)}
          aria-expanded={hasProfile ? profile : undefined}
          aria-haspopup={hasMenu ? "menu" : undefined}
          className="flex min-w-0 flex-1 items-center gap-2.5 rounded-lg px-2 py-1.5 text-left"
        >
          {who.peko ? (
            <PekoAvatar peko={who.peko} size="md" />
          ) : (
            <PersonFace address={address} name={name} isYou={who.isYou} size="md" />
          )}
          <span className="min-w-0 flex-1 truncate font-medium">
            {name}
            {who.handle && (
              <span className="ml-1.5 text-xs font-normal text-fg-muted" data-testid="member-handle">
                @{who.handle}
              </span>
            )}
          </span>
        </button>
        {rank && (
          <span className="badge-neutral shrink-0" data-testid={`member-rank-${address}`}>
            {t(`channel.members.${rank}`)}
          </span>
        )}
        {badge}
      </div>
      {error && (
        <p role="alert" className="px-2 pb-1.5 text-2xs text-danger">
          {error.message}
        </p>
      )}

      {menu && (
        <ContextMenu
          at={menu}
          label={t("channel.members.manage.title", { name })}
          onClose={() => setMenu(null)}
          testId={`member-menu-${address}`}
        >
          {hasProfile && (
            <button type="button" role="menuitem" className="menu-item" onClick={() => pick(() => setProfile(true))}>
              <UserRound className="h-4 w-4 text-fg-subtle" />
              {t("sidebar.profile")}
            </button>
          )}
          {wakePeko && (
            <>
              {hasProfile && <MenuDivider />}
              <div className="px-2.5 pb-1 pt-1.5 text-xs font-medium text-fg-muted">
                {t("channel.members.wakeLabel", { name: wakePeko.name })}
              </div>
              {WAKE_OPTIONS.map((o) => (
                <button
                  key={o}
                  type="button"
                  role="menuitemradio"
                  aria-checked={wake === o}
                  title={t(`channel.members.wake.${o}.hint`)}
                  data-testid={`wake-${o}-${wakePeko.name}`}
                  className="menu-item"
                  onClick={() =>
                    pick(() => {
                      if (wake !== o) setWake.mutate({ pekoName: wakePeko.name, wake: o });
                    })
                  }
                >
                  <Check className={["h-4 w-4", wake === o ? "text-brand-text" : "invisible"].join(" ")} />
                  {t(`channel.members.wake.${o}.label`)}
                </button>
              ))}
            </>
          )}
          {manages && (
            <>
              <MenuDivider />
              {powers.makeAdmin && (
                <button
                  type="button"
                  role="menuitem"
                  className="menu-item"
                  data-testid={`make-admin-${address}`}
                  onClick={() =>
                    pick(() => {
                      transfer.reset();
                      setAdmin.mutate({ member: address, remove: false });
                    })
                  }
                >
                  <ShieldPlus className="h-4 w-4 text-fg-subtle" />
                  {t("channel.members.manage.makeAdmin")}
                </button>
              )}
              {powers.removeAdmin && (
                <button
                  type="button"
                  role="menuitem"
                  className="menu-item"
                  data-testid={`remove-admin-${address}`}
                  onClick={() =>
                    pick(() => {
                      transfer.reset();
                      setAdmin.mutate({ member: address, remove: true });
                    })
                  }
                >
                  <ShieldMinus className="h-4 w-4 text-fg-subtle" />
                  {t("channel.members.manage.removeAdmin")}
                </button>
              )}
              {powers.handOver && (
                <button
                  type="button"
                  role="menuitem"
                  className="menu-item"
                  data-testid={`hand-over-${address}`}
                  onClick={() => pick(() => setHanding(true))}
                >
                  <Crown className="h-4 w-4 text-fg-subtle" />
                  {t("channel.members.manage.handOver")}
                </button>
              )}
            </>
          )}
          {powers.remove && (
            <>
              <MenuDivider />
              <button
                type="button"
                role="menuitem"
                className="menu-item-danger"
                data-testid={`remove-member-${address}`}
                title={t("channel.members.remove.title", { name })}
                onClick={() => pick(() => setRemoving(true))}
              >
                <UserMinus className="h-4 w-4" />
                {t("channel.members.remove.button")}
              </button>
            </>
          )}
        </ContextMenu>
      )}

      {profile && isPerson && (
        <PersonProfileModal
          address={address}
          name={name}
          handle={who.handle}
          isYou={who.isYou}
          anchor={row.current}
          onClose={() => setProfile(false)}
        />
      )}
      {wakePeko && (
        <>
          <PekoProfileModal
            open={profile}
            principalName={wakePeko.name}
            anchor={row.current}
            onClose={() => setProfile(false)}
            // How often other pekos woke it here, in its usage card (runtime ADR-128).
            usageExtra={
              wakes
                ? (close) => (
                    <WakeLimitRow
                      pekoName={wakePeko.name}
                      wakes={wakes}
                      onOpen={() => {
                        close();
                        setProfile(false);
                        setLimit(true);
                      }}
                    />
                  )
                : undefined
            }
          />
          {limit && (
            <WakeLimitDialog channelId={channelId} pekoName={wakePeko.name} onClose={() => setLimit(false)} />
          )}
        </>
      )}
      <ConfirmModal
        open={handing}
        variant="danger"
        title={t("channel.members.manage.handOverTitle", { name })}
        message={t("channel.members.manage.handOverBody", { name })}
        confirmText={t("channel.members.manage.handOverYes")}
        onCancel={() => setHanding(false)}
        onConfirm={() => {
          setHanding(false);
          setAdmin.reset();
          transfer.mutate({ to: address });
        }}
      />
      {/* Runtime ADR-133 D11: their copy keeps what it had, and nothing new reaches them. */}
      <ConfirmModal
        open={removing}
        variant="danger"
        title={t("channel.members.remove.title", { name })}
        message={t("channel.members.remove.confirm", { name })}
        confirmText={t("channel.members.remove.yes")}
        onCancel={() => setRemoving(false)}
        onConfirm={() => {
          setRemoving(false);
          remove.mutate({ member: address });
        }}
      />
    </li>
  );
}

const WAKE_OPTIONS: WakePolicy[] = ["mention", "human", "off"];

/** A limit as the runtime sends it (`"60"`, `"none"`) for a number field. */
function limitField(limit: string): string {
  return limit === "none" ? "" : limit;
}

/** A number field's text as the runtime takes it; `null` when it is not a whole number. */
function limitValue(field: string): string | null {
  const text = field.trim();
  if (text === "") return "none";
  return /^\d{1,6}$/.test(text) ? String(Number(text)) : null;
}

/**
 * In a peko's usage card: how often other pekos may wake it in this group
 * (runtime ADR-128), with what is spent of the hourly limit. Not shown on
 * an engine that does not know the request.
 */
function WakeLimitRow({
  pekoName,
  wakes,
  onOpen,
}: {
  pekoName: string;
  wakes: ChannelWakes;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="border-t border-line pt-2">
      <button
        type="button"
        className="menu-item -mx-2.5 w-[calc(100%+1.25rem)] py-1.5 text-xs"
        aria-label={t("channel.members.wakeLimit.title", { name: pekoName })}
        data-testid={`wake-limit-${pekoName}`}
        onClick={onOpen}
      >
        <Gauge className={["h-3.5 w-3.5", wakes.held > 0 ? "text-warn" : "text-fg-muted"].join(" ")} />
        <span className="min-w-0 flex-1">{t("channel.members.wakeLimit.menu")}</span>
        <span className={["shrink-0 tabular-nums", wakes.held > 0 ? "text-warn" : "text-fg-muted"].join(" ")}>
          {wakes.perHour === "none"
            ? t("channel.members.wakeLimit.noLimit")
            : t("channel.members.wakeLimit.spent", { spent: wakes.spentHour, limit: wakes.perHour })}
        </span>
      </button>
    </div>
  );
}

/** The two numbers of a peko's wake limit. An empty field is no limit. */
function WakeLimitDialog({
  channelId,
  pekoName,
  onClose,
}: {
  channelId: string;
  pekoName: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { data: wakes } = useChannelWakes(channelId, pekoName);
  const change = useChangeChannelWakes(channelId);
  const [hour, setHour] = useState(() => limitField(wakes?.perHour ?? "none"));
  const [day, setDay] = useState(() => limitField(wakes?.perDay ?? "none"));
  const perHour = limitValue(hour);
  const perDay = limitValue(day);
  const valid = perHour !== null && perDay !== null;
  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <form
        role="dialog"
        aria-label={t("channel.members.wakeLimit.title", { name: pekoName })}
        className="modal-panel w-full max-w-sm space-y-3 p-5 text-sm"
        data-testid={`wake-limit-form-${pekoName}`}
        onSubmit={(e) => {
          e.preventDefault();
          if (!valid) return;
          change.mutate({ pekoName, perHour: perHour!, perDay: perDay! }, { onSuccess: onClose });
        }}
      >
        <p className="text-fg-soft">{t("channel.members.wakeLimit.intro", { name: pekoName })}</p>
        <label className="flex items-center justify-between gap-2">
          <span>{t("channel.members.wakeLimit.perHour")}</span>
          <input
            inputMode="numeric"
            value={hour}
            onChange={(e) => setHour(e.target.value)}
            placeholder={t("channel.members.wakeLimit.none")}
            aria-label={t("channel.members.wakeLimit.perHour")}
            className="input input-sm w-24 text-right"
          />
        </label>
        <label className="flex items-center justify-between gap-2">
          <span>{t("channel.members.wakeLimit.perDay")}</span>
          <input
            inputMode="numeric"
            value={day}
            onChange={(e) => setDay(e.target.value)}
            placeholder={t("channel.members.wakeLimit.none")}
            aria-label={t("channel.members.wakeLimit.perDay")}
            className="input input-sm w-24 text-right"
          />
        </label>
        {wakes && (
          <p className="text-xs text-fg-muted">
            {t("channel.members.wakeLimit.used", { hour: wakes.spentHour, day: wakes.spentDay })}
          </p>
        )}
        {change.error && (
          <p role="alert" className="text-xs text-danger">
            {change.error.message}
          </p>
        )}
        <div className="flex justify-end gap-2 pt-1">
          <button type="button" className="btn-secondary btn-sm" onClick={onClose}>
            {t("channel.members.wakeLimit.cancel")}
          </button>
          <button type="submit" className="btn-primary btn-sm" disabled={!valid || change.isPending}>
            {t("channel.members.wakeLimit.save")}
          </button>
        </div>
      </form>
    </div>
  );
}
