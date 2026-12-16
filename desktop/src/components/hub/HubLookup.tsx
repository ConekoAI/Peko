import { useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Trans, useTranslation } from "react-i18next";
import {
  Search as SearchIcon,
  Loader2,
  AlertTriangle,
  ExternalLink,
  Plus,
  ArrowRight,
  Sprout,
  UserRound,
  Bot,
} from "lucide-react";
import {
  hubSearch,
  deepLinkFor,
  shareUrlFor,
  seedUrlFor,
  type ExactHit,
} from "../../lib/discovery";
import { AvatarGlyph } from "../peko/PekoAvatar";

/** What a lookup is for: seeds, or people and pekos. */
export type LookupScope = "seeds" | "people";

const EXAMPLES = {
  seeds: [["seed", Sprout, "alice/ada"]],
  people: [
    ["peko", Bot, "@alice/ada"],
    ["person", UserRound, "@alice"],
  ],
} as const;

/**
 * Find a seed, or a person or a peko, on the selected PekoHub.
 *
 * The hub lists no one (pekohub ADR-009): people and public pekos are
 * found by their exact ID — `@alice`, `@alice/ada` — and seeds by text.
 * One search answers both; each tab of the Hub page shows its half. A
 * peko found here can be added to the app: "Add to Peko Chat" invokes
 * the same `peko://add-peko` deep link a share link does, so it goes
 * through `installDeepLinkHandler` like a link clicked elsewhere. People
 * and seeds open on the hub's website.
 */
export default function HubLookup({ scope, hubUrl }: { scope: LookupScope; hubUrl: string }) {
  const { t } = useTranslation();
  const field = useRef<HTMLInputElement>(null);
  const [input, setInput] = useState("");
  const [q, setQ] = useState("");

  const search = useQuery({
    queryKey: ["hub-search", { hubUrl, q }] as const,
    queryFn: () => hubSearch(hubUrl, q),
    enabled: q.length > 0,
    retry: 1,
  });

  const data = search.data;
  const exact = (data?.exact ?? []).filter((hit) => (hit.kind === "seed") === (scope === "seeds"));
  // A query the hub read as a person's or a peko's ID matches no seed by text.
  const byId = data?.queryKind === "person" || data?.queryKind === "peko";
  const seeds = scope === "seeds" && !byId ? (data?.items ?? []) : [];

  return (
    <div>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          setQ(input.trim());
        }}
      >
        <div className="relative">
          <SearchIcon className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-subtle" />
          <input
            type="search"
            ref={field}
            autoFocus
            value={input}
            onChange={(e) => {
              setInput(e.target.value);
              if (!e.target.value.trim()) setQ("");
            }}
            placeholder={t(`discover.${scope}.placeholder`)}
            aria-label={t(`discover.${scope}.label`)}
            className="input pl-10 pr-12"
          />
          <button
            type="submit"
            aria-label={t("common.search")}
            disabled={!input.trim()}
            className="btn-primary btn-xs absolute right-1.5 top-1/2 h-7 w-7 -translate-y-1/2 justify-center p-0"
          >
            <ArrowRight className="size-4" />
          </button>
        </div>
      </form>

      <section className="pt-4">
        {!q ? (
          <div>
            <div className="rows">
              {EXAMPLES[scope].map(([kind, Icon, example]) => (
                <button
                  key={kind}
                  type="button"
                  className="flex w-full items-center gap-3 px-4 py-3 text-sm hover:bg-surface-sunken"
                  onClick={() => {
                    setInput(example);
                    field.current?.focus();
                    field.current?.select();
                  }}
                >
                  <Icon className="size-4 text-brand-text" />
                  <span className="first-letter:uppercase">{t(`discover.kind.${kind}`)}</span>
                  <code className="ml-auto text-xs text-fg-muted">{example}</code>
                </button>
              ))}
            </div>
            <p className="mt-4 text-center text-xs leading-relaxed text-fg-muted">
              <Trans i18nKey={`discover.${scope}.empty`} components={{ code: <code /> }} />
            </p>
          </div>
        ) : search.isLoading ? (
          <div className="flex min-h-[30vh] items-center justify-center text-fg-muted">
            <Loader2 className="h-6 w-6 animate-spin" />
          </div>
        ) : search.error ? (
          <div className="note-warn">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
            <div>
              {t("discover.unreachable")}
              <p className="mt-1 text-xs">
                {search.error instanceof Error ? search.error.message : t("errors.unknown")}
              </p>
            </div>
          </div>
        ) : exact.length === 0 && seeds.length === 0 ? (
          <div className="rounded-xl border border-dashed border-line-strong p-12 text-center text-sm text-fg-muted">
            {scope === "people" ? t("discover.people.none", { id: q }) : t("discover.seeds.none")}
          </div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,19rem),1fr))] gap-3">
            {exact.map((hit) => (
              <ExactCard key={`${hit.kind}:${hit.id}`} hit={hit} hubUrl={hubUrl} />
            ))}
            {seeds.map((seed) => (
              <ResultCard
                key={`seed:${seed.namespace}/${seed.name}`}
                kind="seed"
                title={seed.name}
                id={`${seed.namespace}/${seed.name}`}
                description={seed.description ?? null}
                href={seedUrlFor(hubUrl, seed)}
              />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

function ExactCard({ hit, hubUrl }: { hit: ExactHit; hubUrl: string }) {
  if (hit.kind === "peko") {
    return (
      <ResultCard
        kind="peko"
        title={hit.displayName}
        avatar={hit.avatar}
        id={hit.id}
        description={hit.description}
        href={shareUrlFor(hubUrl, hit)}
        addLink={deepLinkFor(hubUrl, hit)}
      />
    );
  }
  return (
    <ResultCard
      kind={hit.kind}
      title={hit.displayName ?? hit.id}
      id={hit.id}
      description={hit.kind === "seed" ? hit.description : null}
      href={hit.url}
    />
  );
}

function ResultCard({
  kind,
  title,
  avatar,
  id,
  description,
  href,
  addLink,
}: {
  kind: ExactHit["kind"];
  title: string;
  avatar?: string | null;
  id: string;
  description: string | null;
  href: string;
  addLink?: string;
}) {
  const { t } = useTranslation();
  return (
    <article className="card card-hover flex flex-col p-5">
      <header className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 className="h-section truncate">
            {avatar && (
              <AvatarGlyph avatar={avatar} source={{ public: true }} className="mr-1.5 select-none" />
            )}
            {title}
          </h3>
          <p className="mt-0.5 truncate font-mono text-xs text-fg-muted">{id}</p>
        </div>
        <span className="badge-neutral shrink-0">{t(`discover.kind.${kind}`)}</span>
      </header>

      {description && (
        <p className="mt-3 line-clamp-2 text-[13px] leading-relaxed text-fg-muted">{description}</p>
      )}

      <footer className="mt-auto flex flex-wrap items-center justify-between gap-2 pt-4">
        <a
          href={href}
          target="_blank"
          rel="noopener noreferrer"
          className="link inline-flex items-center gap-1 text-xs font-medium"
        >
          <ExternalLink className="h-3 w-3" />
          {t("discover.openInBrowser")}
        </a>
        {addLink && (
          <a href={addLink} className="btn-secondary btn-sm">
            <Plus className="h-3 w-3" />
            {t("discover.add")}
          </a>
        )}
      </footer>
    </article>
  );
}
