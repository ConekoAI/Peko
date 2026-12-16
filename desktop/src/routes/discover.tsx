import { createFileRoute } from "@tanstack/react-router";
import Hub from "../pages/Hub";

// The Hub page. Its address is still `/discover`, the page's first name.
export const Route = createFileRoute("/discover")({
  component: Hub,
});
