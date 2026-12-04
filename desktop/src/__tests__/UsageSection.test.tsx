import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const api = vi.hoisted(() => ({
  accessSet: vi.fn(),
  usageReport: vi.fn(),
  modelList: vi.fn(),
  principalList: vi.fn(),
  principalUsage: vi.fn(),
  principalSetLimits: vi.fn(),
}));
vi.mock("../lib/api", () => api);

import UsageSection from "../components/usage/UsageSection";
import { MAX_SERIES, OTHER, daysBetween, niceMax, rangeDays, stack } from "../lib/usageReport";
import type { UsageQuery, UsageRow } from "../types";

function row(keys: UsageRow["keys"], cost: number, extra: Partial<UsageRow> = {}): UsageRow {
  return { keys, calls: 1, input: 1000, cached: 0, output: 100, cost_usd: cost, unpriced_calls: 0, ...extra };
}

function wrap(node: React.ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>);
}

describe("usage report helpers", () => {
  const today = new Date(2026, 11, 4);

  it("names the days each range covers", () => {
    expect(rangeDays("7d", today)).toEqual({ from: "2026-11-28", to: "2026-12-04" });
    expect(rangeDays("30d", today)).toEqual({ from: "2026-11-05", to: "2026-12-04" });
    expect(rangeDays("month", today)).toEqual({ from: "2026-12-01", to: "2026-12-04" });
    expect(rangeDays("lastMonth", today)).toEqual({ from: "2026-11-01", to: "2026-11-30" });
    expect(rangeDays("lastMonth", new Date(2027, 0, 15))).toEqual({ from: "2026-12-01", to: "2026-12-31" });
    expect(daysBetween("2026-11-29", "2026-12-02")).toEqual(["2026-11-29", "2026-11-30", "2026-12-01", "2026-12-02"]);
  });

  it("keeps a series' color whatever else is in the range", () => {
    const days = ["2026-12-01"];
    const order = ["haiku", "opus", "local"];
    const both = stack([row({ day: days[0], model: "opus" }, 3), row({ day: days[0], model: "haiku" }, 1)], "model", days, "spend", order);
    const opusOnly = stack([row({ day: days[0], model: "opus" }, 3)], "model", days, "spend", order);
    const slot = (s: typeof both, key: string) => s.series.find((x) => x.key === key)?.slot;
    expect(slot(both, "haiku")).toBe(1);
    expect(slot(both, "opus")).toBe(2);
    // Alone in the range, opus is the first slot drawn, by catalog order.
    expect(slot(opusOnly, "opus")).toBe(1);
    expect(both.bars[0].total).toBe(4);
    expect(both.bars[0].segments.map((s) => s.key)).toEqual(["haiku", "opus"]);
  });

  it("folds the smallest series into other past the slots", () => {
    const day = "2026-12-01";
    const rows = Array.from({ length: MAX_SERIES + 2 }, (_, i) => row({ day, model: `m${i}` }, i + 1));
    const { series, bars } = stack(rows, "model", [day], "spend");
    expect(series).toHaveLength(MAX_SERIES);
    const other = series.find((s) => s.key === OTHER)!;
    expect(other.slot).toBe(0);
    // m0, m1, m2 (1 + 2 + 3) are the smallest three.
    expect(other.total).toBe(6);
    expect(bars[0].total).toBe(rows.reduce((sum, r) => sum + r.cost_usd, 0));
  });

  it("measures tokens when asked and rounds the scale", () => {
    const day = "2026-12-01";
    const { bars } = stack([row({ day, peko: "p1" }, 0)], "peko", [day, "2026-12-02"], "tokens");
    expect(bars.map((b) => b.total)).toEqual([1100, 0]);
    expect(niceMax(0.37)).toBe(0.5);
    expect(niceMax(1100)).toBe(2000);
    expect(niceMax(0)).toBe(1);
  });
});

describe("Settings → Usage", () => {
  function answer(query: UsageQuery) {
    const visitor = { who: "person", actor: "visitor:local:+15550100" };
    const total = row(undefined, 0.25, { calls: 21, input: 688_500, cached: 567_200, output: 8_600, unpriced_calls: 2 });
    const byWhat: Record<string, UsageRow[]> = {
      model: [row({ day: "2026-12-04", model: "haiku" }, 0.25, { labels: { model: "Claude Haiku" } } as Partial<UsageRow>)],
      peko: [row({ day: "2026-12-04", peko: "prin_1" }, 0.25)],
      who: [row({ day: "2026-12-04", who: "owner" }, 0.21), row({ day: "2026-12-04", who: "person" }, 0.04)],
    };
    const [first, second] = query.by;
    if (first === "day") return { rows: byWhat[second!], total, estimated_before: "2026-12-04T10:55:41Z" };
    if (first === "model") {
      return { rows: [{ ...row({ model: "haiku", provider: "Anthropic" }, 0.25), labels: { model: "Claude Haiku" } }], total };
    }
    if (first === "peko") return { rows: [{ ...row({ peko: "prin_1" }, 0.25), labels: { peko: "bea" } }], total };
    return {
      rows: [
        { ...row({ who: "owner", actor: "user:local:local" }, 0.21), labels: { actor: "rlsn" } },
        { ...row(visitor, 0.04) },
        { ...row({ who: "owner", actor: "none" }, 0) },
      ],
      total,
    };
  }

  it("shows the total, a bar a day, and the tables", async () => {
    api.usageReport.mockImplementation(async (q: UsageQuery) => answer(q));
    api.modelList.mockResolvedValue([{ id: "haiku" }]);
    api.principalList.mockResolvedValue([{ name: "bea", localId: "prin_1" }]);
    wrap(<UsageSection today={new Date(2026, 11, 4)} />);

    expect(await screen.findByTestId("usage-total-spend")).toHaveTextContent("$0.25");
    expect(screen.getByTestId("usage-unpriced")).toHaveTextContent("2 calls on models without a price");
    expect(screen.getByTestId("usage-started")).toBeInTheDocument();
    // 30 days by default, cut in this machine's timezone.
    expect(screen.getAllByTestId("usage-bar")).toHaveLength(30);
    const first = api.usageReport.mock.calls[0][0] as UsageQuery;
    expect(first).toMatchObject({ from: "2026-11-05", to: "2026-12-04", by: ["day", "model"] });

    const models = await screen.findByTestId("usage-by-model");
    expect(within(models).getByText("Claude Haiku")).toBeInTheDocument();
    expect(within(models).getByText("Anthropic")).toBeInTheDocument();
    expect(within(await screen.findByTestId("usage-by-peko")).getByText("bea")).toBeInTheDocument();
    const who = await screen.findByTestId("usage-by-who");
    expect(within(who).getByText("rlsn")).toBeInTheDocument();
    expect(within(who).getByText("visitor:local:+15550100")).toBeInTheDocument();
    expect(within(who).getByText("Peko upkeep")).toBeInTheDocument();
    expect(within(who).getAllByText("People")).toHaveLength(1);
  });

  it("breaks the bars down by who it was for, and changes the range", async () => {
    api.usageReport.mockImplementation(async (q: UsageQuery) => answer(q));
    api.modelList.mockResolvedValue([]);
    api.principalList.mockResolvedValue([]);
    wrap(<UsageSection today={new Date(2026, 11, 4)} />);
    await screen.findByTestId("usage-chart");

    fireEvent.click(screen.getByRole("button", { name: "Who for" }));
    const legend = await screen.findByRole("list", { name: "Series" });
    expect(within(legend).getByText("You")).toBeInTheDocument();
    expect(within(legend).getByText("People")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "7 days" }));
    expect(await screen.findAllByTestId("usage-bar")).toHaveLength(7);
    const asked = api.usageReport.mock.calls.map((c) => c[0] as UsageQuery);
    expect(asked.some((q) => q.from === "2026-11-28" && q.by.join() === "day,who")).toBe(true);
  });

  it("sets a budget for someone from the who table", async () => {
    api.usageReport.mockImplementation(async (q: UsageQuery) => answer(q));
    api.modelList.mockResolvedValue([]);
    api.principalList.mockResolvedValue([{ name: "bea", localId: "prin_1", runtimeId: "local" }]);
    api.accessSet.mockResolvedValue({ applied: "chg_1", summary: "every visitor: each may spend $2.00 a week", risks: [] });
    wrap(<UsageSection today={new Date(2026, 11, 4)} />);
    const who = await screen.findByTestId("usage-by-who");
    // Only people, pekos and groups get one; never you or upkeep.
    const buttons = within(who).getAllByTestId("usage-set-budget");
    expect(buttons).toHaveLength(1);
    fireEvent.click(buttons[0]);
    const dialog = await screen.findByTestId("budget-dialog");
    fireEvent.change(within(dialog).getByTestId("budget-amount"), { target: { value: "2" } });
    fireEvent.change(within(dialog).getByTestId("budget-period"), { target: { value: "week" } });
    fireEvent.click(within(dialog).getByTestId("budget-for-visitors"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Save budget" }));
    expect(await screen.findByTestId("budget-done")).toHaveTextContent("each may spend $2.00 a week");
    expect(api.accessSet).toHaveBeenCalledWith("bea", [
      { column: "visitors", setting: "budget", value: "2.00/week" },
    ]);
  });

  it("says so when there is nothing in the range, or the engine refuses", async () => {
    api.usageReport.mockResolvedValue({ rows: [], total: row(undefined, 0, { calls: 0, input: 0, output: 0 }) });
    api.modelList.mockResolvedValue([]);
    api.principalList.mockResolvedValue([]);
    const { unmount } = wrap(<UsageSection />);
    expect(await screen.findByTestId("usage-empty")).toBeInTheDocument();
    expect(screen.queryByTestId("usage-chart")).not.toBeInTheDocument();
    unmount();

    api.usageReport.mockRejectedValue("[permission_denied] local callers only");
    wrap(<UsageSection />);
    expect(await screen.findByTestId("usage-error")).toHaveTextContent("local callers only");
  });
});
