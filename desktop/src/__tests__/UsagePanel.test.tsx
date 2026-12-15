import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const api = vi.hoisted(() => ({
  principalUsage: vi.fn(),
  principalSetLimits: vi.fn(),
}));
vi.mock("../lib/api", () => api);

import UsagePanel, { BUDGET_STEPS, formatTokens, formatUsd, nearestStep } from "../components/peko/UsagePanel";
import UsageMeter from "../components/peko/UsageMeter";
import { spendTone } from "../hooks/usePekoUsage";

function usage(cost: number, budget?: number) {
  return {
    state: {
      window_start: "2026-10-30T00:00:00Z",
      window_end: "2026-10-31T00:00:00Z",
      cycle: "daily",
      input_tokens: 81676,
      output_tokens: 19,
      request_count: 2,
      cost_usd: cost,
    },
    config: { cycle: "daily", ...(budget != null && { budget_per_cycle: budget }) },
  };
}

function wrap(node: React.ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>);
}

describe("UsagePanel", () => {
  it("formats money and tokens", () => {
    expect(formatUsd(0)).toBe("$0");
    expect(formatUsd(0.0042)).toBe("$0.0042");
    expect(formatUsd(0.0915)).toBe("$0.09");
    expect(formatTokens(81676)).toBe("81.7K");
  });

  it("shows spend against the budget and says when it is over", async () => {
    api.principalUsage.mockResolvedValue(usage(0.0915, 0.06));
    wrap(<UsagePanel name="seer" priced />);
    expect(await screen.findByTestId("usage-spend")).toHaveTextContent("$0.09 of $0.06 budget");
    expect(screen.getByTestId("usage-over-budget")).toBeInTheDocument();
    expect(screen.getByText(/81.7K in · 19 out · 2 requests/)).toBeInTheDocument();
    expect(screen.queryByTestId("usage-cached")).not.toBeInTheDocument();
  });

  it("names the cached part of the input", async () => {
    const data = usage(0.01);
    api.principalUsage.mockResolvedValue({
      ...data,
      state: { ...data.state, cache_read_tokens: 75000 },
    });
    wrap(<UsagePanel name="seer" priced />);
    expect(await screen.findByTestId("usage-cached")).toHaveTextContent("(75.0K cached)");
  });

  it("puts a typed budget at the nearest slider stop", () => {
    expect(nearestStep(undefined)).toBe(0);
    expect(nearestStep(5)).toBe(BUDGET_STEPS.indexOf(5));
    expect(nearestStep(7)).toBe(BUDGET_STEPS.indexOf(5));
    expect(nearestStep(8)).toBe(BUDGET_STEPS.indexOf(10));
    expect(nearestStep(5000)).toBe(BUDGET_STEPS.length - 1);
  });

  it("sets a budget with the slider, and clears it at the first stop", async () => {
    api.principalUsage.mockResolvedValue(usage(0.01, 5));
    api.principalSetLimits.mockResolvedValue(usage(0.01, 20));
    wrap(<UsagePanel name="seer" priced />);
    const slider = await screen.findByTestId("usage-budget-slider");
    expect(slider).toHaveValue(String(BUDGET_STEPS.indexOf(5)));
    fireEvent.change(slider, { target: { value: String(BUDGET_STEPS.indexOf(20)) } });
    expect(screen.getByLabelText("Budget")).toHaveValue("20");
    fireEvent.change(slider, { target: { value: "0" } });
    expect(screen.getByLabelText("Budget")).toHaveValue("");
    fireEvent.change(slider, { target: { value: String(BUDGET_STEPS.indexOf(20)) } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(api.principalSetLimits).toHaveBeenCalledWith("seer", { cycle: "daily", budget_per_cycle: 20 }),
    );
  });

  it("colours spend amber from 80% of the budget and red at it", () => {
    expect(spendTone(1, undefined)).toBe("ok");
    expect(spendTone(0.79, 1)).toBe("ok");
    expect(spendTone(0.8, 1)).toBe("near");
    expect(spendTone(1, 1)).toBe("over");
  });

  it("shows the chat meter as a ring, with the numbers and the way to settings behind a click", async () => {
    api.principalUsage.mockResolvedValue(usage(1.27, 1.5));
    const open = vi.fn();
    wrap(<UsageMeter name="seer" onOpen={open} />);
    const meter = await screen.findByTestId("usage-meter");
    expect(meter).toHaveAccessibleName("Today: $1.27 / $1.50");
    expect(meter).toHaveAttribute("data-tone", "near");
    expect(screen.queryByTestId("usage-card")).not.toBeInTheDocument();

    fireEvent.click(meter);
    expect(open).not.toHaveBeenCalled();
    const card = screen.getByTestId("usage-card");
    expect(card).toHaveTextContent("$1.27 of $1.50 budget");
    expect(screen.getByTestId("usage-percent")).toHaveTextContent("85%");
    expect(card).toHaveTextContent(/resets/i);
    expect(card).toHaveTextContent("81.7K in · 19 out");
    expect(card).toHaveTextContent("2 requests");

    // The same click closes it again; Escape does too.
    fireEvent.click(meter);
    expect(screen.queryByTestId("usage-card")).not.toBeInTheDocument();
    fireEvent.click(meter);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("usage-card")).not.toBeInTheDocument();

    fireEvent.click(meter);
    fireEvent.click(screen.getByRole("button", { name: "Usage settings" }));
    expect(open).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("usage-card")).not.toBeInTheDocument();
  });

  it("says when the budget is spent", async () => {
    api.principalUsage.mockResolvedValue(usage(1.8, 1.5));
    wrap(<UsageMeter name="seer" onOpen={() => {}} />);
    const meter = await screen.findByTestId("usage-meter");
    expect(meter).toHaveAttribute("data-tone", "over");
    fireEvent.click(meter);
    expect(screen.getByTestId("usage-percent")).toHaveTextContent("120%");
    expect(screen.getByTestId("usage-card")).toHaveTextContent(/Over budget/);
  });

  it("shows the chat meter's spend without a budget, and nothing when nothing was used", async () => {
    api.principalUsage.mockResolvedValue(usage(0.42));
    const { unmount } = wrap(<UsageMeter name="seer" onOpen={() => {}} />);
    const meter = await screen.findByTestId("usage-meter");
    expect(meter).toHaveAccessibleName("Today: $0.42 today");
    fireEvent.click(meter);
    expect(screen.getByTestId("usage-card")).toHaveTextContent("$0.42 spent");
    expect(screen.getByTestId("usage-percent")).toHaveTextContent("No limit");
    unmount();
    api.principalUsage.mockResolvedValue({
      ...usage(0),
      state: { ...usage(0).state, input_tokens: 0, output_tokens: 0 },
    });
    const quiet = wrap(<UsageMeter name="seer" onOpen={() => {}} />);
    await waitFor(() => expect(api.principalUsage).toHaveBeenCalledTimes(2));
    expect(screen.queryByTestId("usage-meter")).not.toBeInTheDocument();
    quiet.unmount();

    // The chat header's meter shows anyway: the way to the numbers stays.
    wrap(<UsageMeter name="seer" onOpen={() => {}} onSeeAll={() => {}} />);
    expect(await screen.findByTestId("usage-meter")).toHaveAccessibleName("Today: $0 today");
  });

  // One of yours on another computer: the same meter, read from its host.
  it("shows a peko on another computer its host's numbers, read only", async () => {
    api.principalUsage.mockClear();
    api.principalUsage.mockResolvedValue(usage(0.62, 2));
    wrap(<UsageMeter name="maac" runtimeId="hub:https://pekohub.org" header setOn="Mei's Mac mini" />);
    const meter = await screen.findByTestId("usage-meter");
    expect(api.principalUsage).toHaveBeenCalledWith("maac", "hub:https://pekohub.org");
    expect(meter).toHaveTextContent("31%");
    fireEvent.click(meter);
    const card = screen.getByTestId("usage-card");
    expect(card).toHaveTextContent("$0.62");
    expect(screen.getByTestId("usage-set-on")).toHaveTextContent("Limits are set on Mei's Mac mini.");
    // Nothing here changes a limit, and this computer's record doesn't hold its use.
    expect(screen.queryByTestId("usage-settings")).toBeNull();
    expect(screen.queryByTestId("usage-see-all")).toBeNull();
  });

  it("shows nothing while the other computer hasn't answered", async () => {
    api.principalUsage.mockClear();
    api.principalUsage.mockRejectedValue("The computer hosting this peko did not answer; it may be offline");
    wrap(<UsageMeter name="maac" runtimeId="hub:https://pekohub.org" header setOn="Mei's Mac mini" />);
    await waitFor(() => expect(api.principalUsage).toHaveBeenCalled());
    expect(screen.queryByTestId("usage-meter")).toBeNull();
  });

  it("sets a budget, keeping the other limits", async () => {
    api.principalUsage.mockResolvedValue({
      ...usage(0.01),
      config: { cycle: "daily", input_tokens: 500000 },
    });
    api.principalSetLimits.mockResolvedValue(usage(0.01, 5));
    wrap(<UsagePanel name="seer" priced={false} />);
    expect(await screen.findByText(/once the peko's model has a price/)).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Budget"), { target: { value: "5" } });
    fireEvent.change(screen.getByLabelText("Budget period"), { target: { value: "monthly" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(api.principalSetLimits).toHaveBeenCalledWith("seer", {
        cycle: "monthly",
        input_tokens: 500000,
        budget_per_cycle: 5,
      }),
    );
  });
});
