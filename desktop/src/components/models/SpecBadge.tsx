// src/components/models/SpecBadge.tsx
//
// Compact capability chip used in the model gallery card and the
// model pickers. Every capability is the same neutral chip: what a
// model can do is a fact, not a status, so it gets no colour
// (DESIGN.md §2.5). The label tells them apart.

import type { SpecBadgeKind } from "../../lib/model-spec";

interface SpecBadgeProps {
  kind: SpecBadgeKind;
  label: string;
  testId: string;
}

const COLOR_TIERS: Record<SpecBadgeKind, string> = {
  vision:
    "border-line bg-surface-sunken text-fg-muted",
  audio:
    "border-line bg-surface-sunken text-fg-muted",
  video:
    "border-line bg-surface-sunken text-fg-muted",
  tools:
    "border-line bg-surface-sunken text-fg-muted",
  thinking:
    "border-line bg-surface-sunken text-fg-muted",
  json:
    "border-line bg-surface-sunken text-fg-muted",
  pricing:
    "border-line bg-surface-sunken text-fg-muted",
};

export default function SpecBadge({ kind, label, testId }: SpecBadgeProps) {
  return (
    <span
      data-testid={testId}
      className={[
        "rounded-md border px-1.5 py-0.5 text-2xs font-medium",
        COLOR_TIERS[kind],
      ].join(" ")}
    >
      {label}
    </span>
  );
}
