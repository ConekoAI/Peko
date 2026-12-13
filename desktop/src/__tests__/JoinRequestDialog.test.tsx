import { describe, it, expect, vi, beforeEach } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, fireEvent, act } from "@testing-library/react";
import React from "react";

const requestsMock = vi.fn();
const answerMock = vi.fn();
vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  deviceJoinRequests: () => requestsMock(),
  deviceJoinAnswer: (request: string, number: string | null) => answerMock(request, number),
}));
vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: async () => false,
  requestPermission: async () => "denied",
  sendNotification: vi.fn(),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ requestUserAttention: async () => undefined }),
}));

import JoinRequestDialog from "../components/JoinRequestDialog";

function wrapper({ children }: { children: React.ReactNode }) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return React.createElement(QueryClientProvider, { client: qc }, children);
}

const ask = { request: "K7QX", name: "MacBook", kind: "computer", askedAt: "2026-12-12T10:00:00Z" };

beforeEach(() => {
  requestsMock.mockReset();
  answerMock.mockReset();
});

// Runtime ADR-153 D3: a device already on the list approves a new one by
// the number it shows, or says Not me.
describe("JoinRequestDialog", () => {
  it("shows nothing while no device asks", async () => {
    requestsMock.mockResolvedValue({ requests: [], pausedSecs: null });
    render(<JoinRequestDialog />, { wrapper });
    await act(async () => {});
    expect(screen.queryByTestId("join-request")).toBeNull();
  });

  it("approves with the two digits typed", async () => {
    requestsMock.mockResolvedValue({ requests: [ask], pausedSecs: null });
    answerMock.mockResolvedValue("MacBook");
    render(<JoinRequestDialog />, { wrapper });
    expect(await screen.findByText("MacBook wants to sign in as you")).toBeInTheDocument();
    const approve = screen.getByTestId("join-request-approve");
    expect(approve).toBeDisabled();
    fireEvent.change(screen.getByTestId("join-request-number"), { target: { value: "4a7" } });
    expect(approve).not.toBeDisabled();
    await act(async () => {
      fireEvent.click(approve);
    });
    expect(answerMock).toHaveBeenCalledWith("K7QX", "47");
    expect(await screen.findByText("MacBook is on your devices")).toBeInTheDocument();
  });

  it("says plainly when the number did not match", async () => {
    requestsMock.mockResolvedValue({ requests: [ask], pausedSecs: null });
    answerMock.mockRejectedValue("[mismatch] That number doesn't match.");
    render(<JoinRequestDialog />, { wrapper });
    fireEvent.change(await screen.findByTestId("join-request-number"), { target: { value: "12" } });
    await act(async () => {
      fireEvent.click(screen.getByTestId("join-request-approve"));
    });
    expect(await screen.findByText(/doesn't match the one on MacBook/)).toBeInTheDocument();
  });

  it("Not me turns it down", async () => {
    requestsMock.mockResolvedValue({ requests: [ask], pausedSecs: null });
    answerMock.mockResolvedValue(null);
    render(<JoinRequestDialog />, { wrapper });
    await act(async () => {
      fireEvent.click(await screen.findByTestId("join-request-not-me"));
    });
    expect(answerMock).toHaveBeenCalledWith("K7QX", null);
    expect(await screen.findByText("Turned down")).toBeInTheDocument();
  });
});
