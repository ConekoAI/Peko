import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";

import { useSettings } from "../../hooks/useSettings";
import { configuredHubUrl } from "../../lib/api";
import { deepLinkFor } from "../../lib/discovery";
import { hubLinkInfo, hubLinksIn, type FoundLink, type LinkInfo } from "../../lib/hubLinks";
import { authorName, factsLine, pekoOfHandle } from "../../lib/hubPosts";
import { moneyText } from "../../lib/hubSearch";
import { pekoIdentity } from "../../lib/pekoIdentity";
import { KindBadge } from "../hub/HubPosts";
import PekoAvatar from "../peko/PekoAvatar";

/** Whether a message's text may hold a link at all: asked before anything is read. */
export function mayHoldLinks(text: string | null | undefined): boolean {
  return !!text && text.includes("://");
}

/**
 * Under a message: one small card for each link to PekoHub in it (a
 * post, a seed, a peko, a person), three at most. A peko that went to
 * the Hub and came back with options writes three links; they read as
 * three cards.
 *
 * Each is read once and kept for as long as the app is open. While it is
 * on its way a card is one grey line; when the Hub has nothing for it,
 * or can't be reached, there is no card, and the link stays in the text.
 */
export default function HubLinkCards({ text }: { text: string | null | undefined }) {
  const { data: settings } = useSettings();
  const hub = configuredHubUrl(settings);
  const links = useMemo(() => hubLinksIn(text, hub), [text, hub]);
  if (links.length === 0) return null;
  return (
    <div className="mt-1.5 max-w-md space-y-1.5" data-testid="hub-link-cards">
      {links.map((found) => (
        <LinkCard key={`${found.hub}|${found.url}`} found={found} />
      ))}
    </div>
  );
}

function LinkCard({ found }: { found: FoundLink }) {
  const { data, isLoading } = useQuery({
    queryKey: ["hub-link", found.hub, found.link] as const,
    queryFn: () => hubLinkInfo(found),
    // Asked once: what a link names does not change while you read.
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });
  if (isLoading) return <div className="skeleton h-4 w-56" aria-busy="true" data-testid="hub-link-loading" />;
  if (!data) return null;
  return <Card info={data} found={found} />;
}

function Card({ info, found }: { info: LinkInfo; found: FoundLink }) {
  const { t, i18n } = useTranslation();
  const open = (
    <button type="button" className="btn-secondary btn-sm" onClick={() => void openUrl(found.url)}>
      {info.kind === "person" ? t("chat.hubCard.theirPage") : t("discover.posts.openOnHub")}
    </button>
  );

  if (info.kind === "post") {
    const { post } = info;
    const answering = post.peko ? pekoOfHandle(post.peko.handle) : null;
    const facts = [factsLine(post.facts, i18n.language), authorName(post.author)].filter(Boolean).join(" · ");
    return (
      <Shell kind="post">
        <Title badge={<KindBadge kind={post.kind} />}>{post.title}</Title>
        {facts && <Facts>{facts}</Facts>}
        <Buttons>
          {open}
          {answering && post.peko && (
            <a href={deepLinkFor(found.hub, answering)} className="btn-secondary btn-sm" data-testid="hub-link-talk">
              {t("discover.posts.talkTo", { name: post.peko.name || post.peko.handle })}
            </a>
          )}
        </Buttons>
      </Shell>
    );
  }

  if (info.kind === "seed") {
    const { seed } = info;
    const facts = [
      seed.publisher,
      seed.price ? moneyText(seed.price, i18n.language) : t("discover.search.free"),
      seed.downloads != null ? t("discover.search.downloads", { count: seed.downloads }) : "",
    ]
      .filter(Boolean)
      .join(" · ");
    return (
      <Shell kind="seed">
        <Title badge={<span className="badge-neutral shrink-0">{t("chat.hubCard.seed")}</span>}>
          {seed.displayName || seed.name}
        </Title>
        <Facts>{facts}</Facts>
        <Buttons>{open}</Buttons>
      </Shell>
    );
  }

  if (info.kind === "peko") {
    const { peko } = info;
    const owner = peko.owner?.name || (peko.owner?.handle ? `@${peko.owner.handle}` : "");
    const facts = [owner, peko.about || ""].filter(Boolean).join(" · ");
    const named = peko.avatar && /^(garden|img):/.test(peko.avatar) ? peko.avatar : null;
    return (
      <Shell kind="peko">
        <Title
          face={
            <PekoAvatar
              peko={pekoIdentity({ name: peko.name, avatar: named, source: { public: true } })}
              size="sm"
              presence={peko.online ? "online" : undefined}
            />
          }
        >
          {peko.name}
        </Title>
        {facts && <Facts>{facts}</Facts>}
        <Buttons>
          {open}
          <a
            href={deepLinkFor(found.hub, { owner: peko.ownerHandle, name: peko.pekoName })}
            className="btn-secondary btn-sm"
            data-testid="hub-link-talk"
          >
            {t("discover.posts.talkTo", { name: peko.name })}
          </a>
        </Buttons>
      </Shell>
    );
  }

  const { person } = info;
  const name = person.displayName || person.handle;
  return (
    <Shell kind="person">
      <Title
        face={
          <PekoAvatar
            peko={pekoIdentity({ name, avatar: person.preset, source: {} })}
            picture={person.preset ? null : person.picture}
            size="sm"
          />
        }
      >
        {name}
      </Title>
      <Facts>@{person.handle}</Facts>
      <Buttons>{open}</Buttons>
    </Shell>
  );
}

function Shell({ kind, children }: { kind: LinkInfo["kind"]; children: React.ReactNode }) {
  return (
    <article className="card px-3 py-2.5" data-testid="hub-link-card" data-kind={kind}>
      {children}
    </article>
  );
}

function Title({
  badge,
  face,
  children,
}: {
  badge?: React.ReactNode;
  face?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <div className="flex min-w-0 items-center gap-2">
      {face}
      {badge}
      <h4 className="min-w-0 truncate text-sm font-medium text-fg">{children}</h4>
    </div>
  );
}

/** The one line of facts. */
function Facts({ children }: { children: React.ReactNode }) {
  return <p className="mt-1 truncate text-xs text-fg-muted">{children}</p>;
}

function Buttons({ children }: { children: React.ReactNode }) {
  return <div className="mt-2 flex flex-wrap justify-end gap-2">{children}</div>;
}
