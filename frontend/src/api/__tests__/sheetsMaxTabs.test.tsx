import { renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DEFAULT_MAX_TABS, useSheetsMaxTabs } from "../sheets";

function wrapper({ children }: { children: ReactNode }) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return <QueryClientProvider client={qc}>{children}</QueryClientProvider>;
}

function settings(max_tabs: unknown) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async () =>
    new Response(JSON.stringify({ max_tabs, window_max_rows: 500, copy_max_cells: 100000 }), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }),
  );
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useSheetsMaxTabs", () => {
  it("takes the workspace's max_tabs when it is a whole number of at least 1", async () => {
    const fetch = settings(1);
    const { result } = renderHook(() => useSheetsMaxTabs("acme"), { wrapper });
    await waitFor(() => expect(fetch).toHaveBeenCalled());
    await waitFor(() => expect(result.current).toBe(1));
  });

  it.each([0, -3, 2.5, "7", null])("falls back to the default for max_tabs %j", async (bad) => {
    const fetch = settings(bad);
    const { result } = renderHook(() => useSheetsMaxTabs("acme"), { wrapper });
    await waitFor(() => expect(fetch).toHaveBeenCalled());
    // Give the answer time to land: the value must stay the default, not become the bad one.
    await new Promise((r) => setTimeout(r, 50));
    expect(result.current).toBe(DEFAULT_MAX_TABS);
  });
});
