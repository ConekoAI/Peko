// Where a model's account stands on its card: balance, and the limits
// the last reply reported as meters with when they fill up again.

import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";

import ModelStanding, { leftTone } from "../components/models/ModelStanding";
import { timeUntil } from "../lib/format";

const now = Date.now();
const at = (ms: number) => new Date(now + ms).toISOString();

describe("ModelStanding", () => {
  it("shows nothing when the provider said nothing", () => {
    const { container } = render(<ModelStanding id="m" left={{}} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("shows requests and tokens left of their limits, with when they reset", () => {
    render(
      <ModelStanding
        id="m"
        left={{
          limits: {
            requestsRemaining: 41,
            requestsLimit: 50,
            tokensRemaining: 6200,
            tokensLimit: 40000,
            tokensResetAt: at(3 * 60_000 + 5_000),
            seenAt: at(-5 * 60_000),
          },
        }}
      />,
    );
    expect(screen.getByTestId("model-card-requests-m")).toHaveTextContent("41 of 50 left");
    expect(screen.getByTestId("model-card-requests-m")).not.toHaveTextContent("resets");
    expect(screen.getByTestId("model-card-tokens-m")).toHaveTextContent("6.2K of 40K leftresets in 3 minutes");
    expect(screen.getByText("As of the last reply, 5 minutes ago")).toBeInTheDocument();
    expect(screen.getAllByRole("meter")).toHaveLength(2);
  });

  it("shows a balance alone", () => {
    render(<ModelStanding id="m" left={{ balance: { remaining: 18.4, currency: "USD" } }} />);
    expect(screen.getByTestId("model-card-left-m")).toHaveTextContent("Balance: $18.40");
    expect(screen.queryByRole("meter")).not.toBeInTheDocument();
  });

  it("colours a limit low from 20% left and out from 5%", () => {
    expect(leftTone(0.5)).toBe("ok");
    expect(leftTone(0.2)).toBe("low");
    expect(leftTone(0.05)).toBe("out");
  });

  it("says how long until a time, and nothing for one that passed", () => {
    expect(timeUntil(at(30_000), now)).toBe("in under a minute");
    expect(timeUntil(at(2 * 3600_000 + 60_000), now)).toBe("in 2 hours");
    expect(timeUntil(at(-1000), now)).toBe("");
  });
});
