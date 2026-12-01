// The live watch on a peko's thread (usePrincipalLogWatch).

import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

// Each started watch: the thread it follows, and whether it was stopped.
const watches: { name: string; since: string | null; stopped: boolean }[] = [];

vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  principalLogWatch: async (name: string, _peer: string | undefined, since: string | null) => {
    const watch = { name, since, stopped: false };
    watches.push(watch);
    return () => {
      watch.stopped = true;
    };
  },
}));

import { usePrincipalLogWatch } from "../hooks/usePrincipals";

function renderWatch(initial: { name: string; since: string | null | undefined }) {
  const qc = new QueryClient();
  return renderHook(
    ({ name, since }: { name: string; since: string | null | undefined }) =>
      usePrincipalLogWatch(name, "user:local", "local", since),
    {
      initialProps: initial,
      wrapper: ({ children }) => <QueryClientProvider client={qc}>{children}</QueryClientProvider>,
    },
  );
}

describe("usePrincipalLogWatch", () => {
  beforeEach(() => {
    watches.length = 0;
  });

  it("waits for the thread to be read, then follows it from the newest row", async () => {
    const { rerender } = renderWatch({ name: "nova", since: undefined });
    await Promise.resolve();
    expect(watches).toHaveLength(0);
    rerender({ name: "nova", since: "41" });
    await waitFor(() => expect(watches).toHaveLength(1));
    expect(watches[0]).toMatchObject({ name: "nova", since: "41", stopped: false });
  });

  // A thread that couldn't be read goes back to pending each time it is
  // read again. Stopping the watch then, and starting it again from the
  // top, replayed every row and refetched the thread once more: the chat
  // spun for good and never showed its Retry.
  it("keeps following a thread that goes back to loading", async () => {
    const { rerender } = renderWatch({ name: "nova", since: null });
    await waitFor(() => expect(watches).toHaveLength(1));
    rerender({ name: "nova", since: undefined });
    rerender({ name: "nova", since: null });
    await new Promise((r) => setTimeout(r, 20));
    expect(watches).toHaveLength(1);
    expect(watches[0].stopped).toBe(false);
  });

  it("starts over for another peko's thread, once that one is read", async () => {
    const { rerender } = renderWatch({ name: "nova", since: "3" });
    await waitFor(() => expect(watches).toHaveLength(1));
    rerender({ name: "pip", since: undefined });
    await waitFor(() => expect(watches[0].stopped).toBe(true));
    expect(watches).toHaveLength(1);
    rerender({ name: "pip", since: "9" });
    await waitFor(() => expect(watches).toHaveLength(2));
    expect(watches[1]).toMatchObject({ name: "pip", since: "9", stopped: false });
  });
});
