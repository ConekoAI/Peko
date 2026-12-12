// Runtime ADR-151 D6: one Peko folder per person on a computer, and the
// profile menu switches between them.
import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import React from "react";

const peopleListMock = vi.fn();
const personSwitchMock = vi.fn();
const personAddMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  peopleList: () => peopleListMock(),
  personSwitch: (home: string) => personSwitchMock(home),
  personAdd: (name: string) => personAddMock(name),
}));

import PeopleOnThisComputer from "../components/PeopleOnThisComputer";

function renderIt(onSwitched = vi.fn(), onAdded = vi.fn()) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    React.createElement(
      QueryClientProvider,
      { client: qc },
      React.createElement(PeopleOnThisComputer, { onSwitched, onAdded }),
    ),
  );
  return { onSwitched, onAdded };
}

beforeEach(() => {
  peopleListMock.mockReset().mockResolvedValue([
    { home: "/u/.peko", open: true, name: "Ray", handle: "rlsn", account: true, signedOut: false },
    { home: "/u/.peko-miz", open: false, name: "Miz", handle: "miz", account: true, signedOut: true },
    { home: "/u/.peko-kid", open: false, name: "Kid", handle: null, account: false, signedOut: false },
  ]);
  personSwitchMock.mockReset().mockResolvedValue(undefined);
  personAddMock.mockReset().mockResolvedValue("/u/.peko-person");
});

describe("people on this computer", () => {
  it("lists the others, and switches to one", async () => {
    const { onSwitched } = renderIt();
    expect(await screen.findByText("Miz")).toBeInTheDocument();
    expect(screen.getByText("@miz · signed out")).toBeInTheDocument();
    expect(screen.getByText("On this computer only")).toBeInTheDocument();
    expect(screen.queryByText("Ray")).toBeNull();
    fireEvent.click(screen.getByText("Miz"));
    await waitFor(() => expect(onSwitched).toHaveBeenCalled());
    expect(personSwitchMock).toHaveBeenCalledWith("/u/.peko-miz");
  });

  it("adds a person, who then signs in", async () => {
    const { onAdded } = renderIt();
    fireEvent.click(await screen.findByTestId("person-add"));
    await waitFor(() => expect(onAdded).toHaveBeenCalled());
    expect(personAddMock).toHaveBeenCalledTimes(1);
  });

  it("says why a switch did not happen", async () => {
    personSwitchMock.mockRejectedValue("PEKO_HOME names the folder this app uses");
    const { onSwitched } = renderIt();
    fireEvent.click(await screen.findByText("Miz"));
    expect(await screen.findByText(/Couldn't switch: PEKO_HOME/)).toBeInTheDocument();
    expect(onSwitched).not.toHaveBeenCalled();
  });
});
