import { createFileRoute } from "@tanstack/react-router";
import Communities from "../pages/Communities";

export const Route = createFileRoute("/c/{-$community}/{-$channel}")({
  // ADR-159 D2a: an invite link's code, from `peko://c/<slug>?invite=<code>`.
  validateSearch: (search: Record<string, unknown>): { invite?: string } =>
    typeof search.invite === "string" && /^[A-Za-z0-9_-]{16,64}$/.test(search.invite)
      ? { invite: search.invite }
      : {},
  component: CommunityRoute,
});

function CommunityRoute() {
  const { community, channel } = Route.useParams();
  const { invite } = Route.useSearch();
  return <Communities slug={community} selected={channel} invite={invite} />;
}
