import { useEffect, useState } from "react";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { AlertTriangle, ExternalLink, Loader2, MessageCircle, Search as SearchIcon } from "lucide-react";

import { usePekohubBundle } from "../../hooks/useRuntimes";
import { hubPerson, personDmOpen } from "../../lib/api";
import { deepLinkFor, seedUrlFor } from "../../lib/discovery";
import { hubPosts, newPostUrlFor, pekoOfHandle, type HubPost } from "../../lib/hubPosts";
import {
  SEARCH_GROUPS,
  hubSearchAll,
  moneyText,
  resultCount,
  type PekoHit,
  type PersonHit,
  type SearchGroup,
  type SeedRow,
} from "../../lib/hubSearch";
import { openSettings } from "../../lib/settingsModal";
import { Swatches } from "../Mods";
import { offerMod } from "../../lib/mods";
import { pekoIdentity } from "../../lib/pekoIdentity";
import { HandleFace } from "../PersonFace";
import PekoAvatar from "../peko/PekoAvatar";
import ExactCard from "./ExactCard";
import { EmptyState, PostRow, RowSkeletons } from "./HubPosts";
import PostModal from "./PostModal";

/** How long typing rests before the hub is asked. */
const SEARCH_DELAY_MS = 300;

const FILTERS = [null, ...SEARCH_GROUPS] as const;

/**
 * The Hub page under its title: one field that searches everything
 * people chose to show on the selected PekoHub (pekohub ADR-016), and a
 * row of kinds to narrow it to.
 *
 * - With nothing typed: the newest posts, under "New on the Hub".
 * - With words: what an exact ID finds first, then services, posts,
 *   pekos, people and seeds, each under its heading with a count. A row
 *   ends with the one thing you can do with it: talk to a peko, open a
 *   post, message a person, open a seed on the hub's website.
 *
 * The app reads the hub; writing a post, replying and agreeing on a deal
 * happen on its website. A hub from before the one search still answers
 * here: its posts, its seeds and its exact IDs, as the page read them
 * before.
 */
export default function HubSearch({ hubUrl }: { hubUrl: string }) {
  const { t } = useTranslation();
  const [input, setInput] = useState("");
  const [q, setQ] = useState("");
  const [group, setGroup] = useState<SearchGroup | null>(null);
  const [includeClosed, setIncludeClosed] = useState(false);
  const [open, setOpen] = useState<HubPost | null>(null);

  useEffect(() => {
    const next = input.trim();
    if (!next) {
      setQ("");
      return;
    }
    const timer = setTimeout(() => setQ(next), SEARCH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [input]);

  return (
    <div>
      <div className="relative">
        <SearchIcon className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-subtle" />
        <input
          type="search"
          autoFocus
          value={input}
          onChange={(e) => setInput(e.target.value)}
          placeholder={t("discover.search.placeholder")}
          aria-label={t("discover.search.placeholder")}
          className="input pl-10"
          data-testid="hub-search-field"
        />
      </div>
      <div className="mt-3 max-w-full overflow-x-auto">
        <div role="radiogroup" aria-label={t("discover.search.filter")} className="segmented">
          {FILTERS.map((name) => (
            <button
              key={name ?? "all"}
              type="button"
              role="radio"
              aria-checked={group === name}
              onClick={() => setGroup(name)}
              className={["segment whitespace-nowrap", group === name ? "segment-active" : ""].join(" ")}
            >
              {t(`discover.search.kinds.${name ?? "all"}`)}
            </button>
          ))}
        </div>
      </div>
      {group === "mods" && (
        <button className="btn-ghost btn-sm mt-2" onClick={() => openSettings("appearance")}>
          {t("settings.title")} → {t("settings.appearance.title")}
        </button>
      )}
      {q && (group === null || group === "posts") && (
        <label className="mt-2 inline-flex items-center gap-2 text-xs text-fg-muted">
          <input
            type="checkbox"
            checked={includeClosed}
            onChange={(e) => setIncludeClosed(e.target.checked)}
            data-testid="hub-include-closed"
          />
          {t("discover.search.includeClosed")}
        </label>
      )}

      <div className="pt-5">
        {q || group ? (
          <Results hubUrl={hubUrl} q={q} group={group} includeClosed={includeClosed} onOpenPost={setOpen} />
        ) : (
          <Newest hubUrl={hubUrl} onOpenPost={setOpen} />
        )}
      </div>

      {open && <PostModal post={open} hubUrl={hubUrl} onClose={() => setOpen(null)} />}
    </div>
  );
}

/** A group's heading: its name and how many it holds. */
function GroupHeading({ id, name, count, more }: { id?: string; name: string; count?: number; more?: boolean }) {
  return (
    <h2 id={id} className="eyebrow mb-2 flex items-center gap-1.5">
      <span>{name}</span>
      {count !== undefined && (
        <span className="font-medium normal-case tracking-normal" data-testid="hub-group-count">
          {count}
          {more ? "+" : ""}
        </span>
      )}
    </h2>
  );
}

/**
 * Nothing typed: the newest posts on the hub. A hub with no posts to
 * read (an older one, or one out of reach) is not an error here: the
 * page says posts are not on it yet.
 */
function Newest({ hubUrl, onOpenPost }: { hubUrl: string; onOpenPost: (post: HubPost) => void }) {
  const { t } = useTranslation();
  const list = useQuery({
    queryKey: ["hub-posts", { hubUrl }] as const,
    queryFn: () => hubPosts(hubUrl),
    staleTime: 30_000,
    retry: false,
  });
  const data = list.data;
  return (
    <section aria-labelledby="hub-newest" data-testid="hub-newest">
      <GroupHeading id="hub-newest" name={t("discover.search.newOnHub")} />
      {list.isLoading ? (
        <RowSkeletons />
      ) : list.error ? (
        <Unreachable error={list.error} />
      ) : !data?.available ? (
        <EmptyState text={t("discover.posts.notHere")} />
      ) : data.posts.length === 0 ? (
        <EmptyState text={t("discover.posts.none")}>
          <button type="button" className="btn-secondary btn-sm" onClick={() => void openUrl(newPostUrlFor(hubUrl))}>
            <ExternalLink className="h-3.5 w-3.5" />
            {t("discover.newPost")}
          </button>
        </EmptyState>
      ) : (
        <ul className="rows">
          {data.posts.map((post) => (
            <li key={post.id}>
              <PostRow post={post} onOpen={() => onOpenPost(post)} />
            </li>
          ))}
        </ul>
      )}
      <p className="mt-4 text-center text-xs leading-relaxed text-fg-muted">{t("discover.search.hint")}</p>
    </section>
  );
}

function Unreachable({ error }: { error: unknown }) {
  const { t } = useTranslation();
  return (
    <div className="note-warn">
      <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
      <div>
        {t("discover.unreachable")}
        <p className="mt-1 text-xs">{error instanceof Error ? error.message : t("errors.unknown")}</p>
      </div>
    </div>
  );
}

/** What the words found: exact IDs first, then each kind under its heading. */
function Results({
  hubUrl,
  q,
  group,
  includeClosed = false,
  onOpenPost,
}: {
  hubUrl: string;
  q: string;
  group: SearchGroup | null;
  includeClosed?: boolean;
  onOpenPost: (post: HubPost) => void;
}) {
  const { t } = useTranslation();
  const search = useQuery({
    queryKey: ["hub-search-all", { hubUrl, q, group, includeClosed }] as const,
    queryFn: () => hubSearchAll(hubUrl, q, group, includeClosed),
    // What was found stays while the next words load: no flash per letter.
    placeholderData: keepPreviousData,
    staleTime: 30_000,
    retry: 1,
  });
  const data = search.data;

  if (search.isLoading) return <RowSkeletons />;
  if (search.error || !data) return <Unreachable error={search.error} />;
  if (resultCount(data) === 0) {
    // An ID names one thing: say that no one public has it.
    const byId = /^@\S+$/.test(q);
    return (
      <EmptyState text={byId ? t("discover.people.none", { id: q }) : t("discover.search.none")} />
    );
  }

  return (
    <div className="space-y-6" data-testid="hub-results">
      {data.exact.length > 0 && (
        <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,19rem),1fr))] gap-3">
          {data.exact.map((hit) => (
            <ExactCard key={`${hit.kind}:${hit.id}`} hit={hit} hubUrl={hubUrl} />
          ))}
        </div>
      )}
      {SEARCH_GROUPS.map((name) => {
        const rows = data.groups[name];
        if (rows.length === 0) return null;
        return (
          <section key={name} aria-labelledby={`hub-group-${name}`} data-testid={`hub-group-${name}`}>
            <GroupHeading
              id={`hub-group-${name}`}
              name={t(`discover.search.kinds.${name}`)}
              count={rows.length}
              more={data.more[name]}
            />
            <ul className="rows">
              {name === "mods" ? data.groups.mods.map(mod => (
                <li key={mod.theme.id} className="flex items-center justify-between gap-2 p-4 text-sm">
                  <Swatches theme={mod.theme} />
                  <span className="min-w-0 flex-1 truncate">{mod.theme.name} · v{mod.theme.version}</span>
                  <button className="btn-secondary btn-sm" onClick={() => offerMod(mod.manifest)}>{t("settings.mods.preview")}</button>
                </li>
              )) : name === "posts"
                ? data.groups.posts.map((post) => (
                    <li key={post.id}>
                      <PostRow post={post} onOpen={() => onOpenPost(post)} />
                    </li>
                  ))
                : name === "people"
                  ? data.groups.people.map((person) => (
                      <li key={person.handle}>
                        <PersonRow person={person} hubUrl={hubUrl} />
                      </li>
                    ))
                  : name === "seeds"
                    ? data.groups.seeds.map((seed) => (
                        <li key={`${seed.namespace}/${seed.name}`}>
                          <SeedResult seed={seed} hubUrl={hubUrl} />
                        </li>
                      ))
                    : data.groups[name].map((peko) => (
                        <li key={peko.handle}>
                          <PekoRow peko={peko} hubUrl={hubUrl} />
                        </li>
                      ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

/** A result's row: a face or nothing, what it is in up to three lines, and one button. */
function Row({
  face,
  children,
  action,
  testId,
}: {
  face?: React.ReactNode;
  children: React.ReactNode;
  action: React.ReactNode;
  testId: string;
}) {
  return (
    <div className="flex items-center gap-3 px-4 py-3" data-testid={testId}>
      {face && <div className="shrink-0 self-start pt-0.5">{face}</div>}
      <div className="min-w-0 flex-1">{children}</div>
      <div className="shrink-0">{action}</div>
    </div>
  );
}

/**
 * A listed peko. One that answers for a business says what it does, and
 * for what and where; any other shows its description. Its owner is
 * always named. "Talk to" is the link that adds a peko to Peko Chat.
 */
function PekoRow({ peko, hubUrl }: { peko: PekoHit; hubUrl: string }) {
  const { t } = useTranslation();
  const id = pekoOfHandle(peko.handle);
  const named = [peko.avatar, peko.avatarUrl].find((a) => !!a && /^(garden|img):/.test(a));
  const about = peko.about || peko.description || "";
  const facts = [...(peko.topics ?? []), peko.place ?? ""].filter(Boolean).join(" · ");
  const owner = peko.owner ? peko.owner.name || `@${peko.owner.handle}` : "";
  return (
    <Row
      testId="hub-peko-row"
      face={
        <PekoAvatar
          peko={pekoIdentity({ name: peko.name, avatar: named ?? null, source: { public: true } })}
          size="md"
          presence={peko.online === undefined ? undefined : peko.online ? "online" : "offline"}
        />
      }
      action={
        id && (
          <a href={deepLinkFor(hubUrl, id)} className="btn-secondary btn-sm" data-testid="hub-peko-talk">
            <MessageCircle className="h-3.5 w-3.5" />
            {t("discover.posts.talkTo", { name: peko.name })}
          </a>
        )
      }
    >
      <div className="flex min-w-0 items-baseline gap-2">
        <span className="truncate text-sm font-medium text-fg">{peko.name}</span>
        {owner && <span className="truncate text-xs text-fg-muted">{t("discover.search.by", { owner })}</span>}
      </div>
      {about && <p className="mt-0.5 line-clamp-2 text-xs leading-relaxed text-fg-soft">{about}</p>}
      {facts && <p className="mt-1 truncate text-xs text-fg-muted">{facts}</p>}
    </Row>
  );
}

/**
 * A listed person. "Message" starts a chat with them by their ID, the
 * way the chat list's "message a person" does: they get a message
 * request, and the chat opens here at once.
 */
function PersonRow({ person, hubUrl }: { person: PersonHit; hubUrl: string }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const { data: bundle, isPending: bundlePending } = usePekohubBundle();
  const start = useMutation({
    mutationFn: async () => {
      // People are reached through PekoHub.
      if (!bundle) throw new Error(t("people.signInFirst"));
      const found = await hubPerson(hubUrl, person.handle);
      if (!found) throw new Error(t("people.noSuchHandle", { handle: person.handle }));
      return personDmOpen(found.id, person.name || found.displayName || undefined);
    },
    onSuccess: (channelId) => {
      void qc.invalidateQueries({ queryKey: ["person-dms"] });
      void navigate({ to: "/people/$channelId", params: { channelId }, search: { runtimeId: "local" } });
    },
  });
  return (
    <Row
      testId="hub-person-row"
      face={<HandleFace handle={person.handle} name={person.name || person.handle} size="md" />}
      action={
        <button
          type="button"
          className="btn-secondary btn-sm"
          disabled={bundlePending || start.isPending}
          onClick={() => start.mutate()}
          data-testid="hub-person-message"
        >
          {start.isPending && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {t("people.message")}
        </button>
      }
    >
      <div className="flex min-w-0 items-baseline gap-2">
        <span className="truncate text-sm font-medium text-fg">{person.name || person.handle}</span>
        <span className="truncate text-xs text-fg-muted">@{person.handle}</span>
      </div>
      {person.bio && <p className="mt-0.5 line-clamp-2 text-xs leading-relaxed text-fg-soft">{person.bio}</p>}
      {start.error && (
        <p role="alert" className="mt-1 text-xs text-danger">
          {start.error instanceof Error ? start.error.message : String(start.error)}
        </p>
      )}
    </Row>
  );
}

/**
 * A public seed. It opens on the hub's website, where a free one is
 * downloaded and a priced one is got from its publisher at its price.
 */
function SeedResult({ seed, hubUrl }: { seed: SeedRow; hubUrl: string }) {
  const { t, i18n } = useTranslation();
  const price = moneyText(seed.price, i18n.language);
  const facts = [
    price || t("discover.search.free"),
    typeof seed.pullCount === "number" ? t("discover.search.downloads", { count: seed.pullCount }) : "",
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <Row
      testId="hub-seed-row"
      action={
        <button
          type="button"
          className="btn-secondary btn-sm"
          onClick={() => void openUrl(seedUrlFor(hubUrl, seed))}
          data-testid="hub-seed-open"
        >
          <ExternalLink className="h-3.5 w-3.5" />
          {price ? t("discover.search.getIt", { price }) : t("discover.posts.openOnHub")}
        </button>
      }
    >
      <div className="flex min-w-0 items-baseline gap-2">
        <span className="truncate text-sm font-medium text-fg">{seed.displayName || seed.name}</span>
        <span className="truncate font-mono text-xs text-fg-muted">
          {seed.namespace}/{seed.name}
        </span>
      </div>
      {seed.description && (
        <p className="mt-0.5 line-clamp-2 text-xs leading-relaxed text-fg-soft">{seed.description}</p>
      )}
      <p className="mt-1 truncate text-xs text-fg-muted">{facts}</p>
    </Row>
  );
}
