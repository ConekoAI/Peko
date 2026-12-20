import { createFileRoute } from "@tanstack/react-router";
import Communities from "../pages/Communities";

export const Route = createFileRoute("/c/{-$community}/{-$channel}")({
  component: CommunityRoute,
});

function CommunityRoute() {
  const { community, channel } = Route.useParams();
  return <Communities slug={community} selected={channel} />;
}
