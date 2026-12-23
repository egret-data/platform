import type { ReactNode } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { OpenTabResponse } from "@/api/generated/model";
import { refreshSource, seedSource, useSourceSession } from "../linking";

const h = vi.hoisted(() => ({ open: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
}));

const opened = (session: string): OpenTabResponse => ({ kind: "data", session, columns: [], data_as_of: "2026-12-23T00:00:00Z", pinned: true }) as OpenTabResponse;
let n = 0;
beforeEach(() => {
  n = 0;
  h.open.mockReset();
  h.open.mockImplementation(async () => ({ status: 200, data: opened(`sess-${++n}`) }));
});

function setup() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes><Route path="/explore/:workspace/sheets/:id" element={<>{children}</>} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
  return { client, wrapper };
}

describe("useSourceSession", () => {
  it("keeps one session per data tab key: a pivot and a chart on the same tab share one open", async () => {
    const { wrapper } = setup();
    const pivot = renderHook(() => useSourceSession("wb1", "t1"), { wrapper });
    await waitFor(() => expect(pivot.result.current.data?.session).toBe("sess-1"));
    expect(h.open).toHaveBeenCalledTimes(1);
  });

  it("two panes mounted together open the tab once and hold the same session", async () => {
    const { wrapper } = setup();
    const both = renderHook(() => [useSourceSession("wb1", "t1"), useSourceSession("wb1", "t1")] as const, { wrapper });
    await waitFor(() => expect(both.result.current[1].data?.session).toBe("sess-1"));
    expect(both.result.current[0].data?.session).toBe("sess-1");
    expect(h.open).toHaveBeenCalledTimes(1);
  });

  it("another data tab gets its own session", async () => {
    const { wrapper } = setup();
    const t = renderHook(() => [useSourceSession("wb1", "t1"), useSourceSession("wb1", "t2")] as const, { wrapper });
    await waitFor(() => expect(t.result.current[1].data).toBeDefined());
    expect(h.open).toHaveBeenCalledTimes(2);
    expect(t.result.current[0].data?.session).not.toBe(t.result.current[1].data?.session);
  });

  it("opens nothing without a tab key", () => {
    const { wrapper } = setup();
    const t = renderHook(() => useSourceSession("wb1", null), { wrapper });
    expect(t.result.current.data).toBeUndefined();
    expect(h.open).not.toHaveBeenCalled();
  });

  it("refreshSource replaces the session for every subscriber of that tab only", async () => {
    const { wrapper, client } = setup();
    const t = renderHook(() => [useSourceSession("wb1", "t1"), useSourceSession("wb1", "t1"), useSourceSession("wb1", "t2")] as const, { wrapper });
    await waitFor(() => expect(t.result.current[2].data?.session).toBeDefined());
    const other = t.result.current[2].data!.session;
    await act(async () => { await refreshSource(client, "acme", "wb1", "t1"); });
    await waitFor(() => expect(t.result.current[0].data?.session).toBe("sess-3"));
    expect(t.result.current[1].data?.session).toBe("sess-3");
    expect(t.result.current[2].data?.session).toBe(other);
  });

  it("seedSource hands a session the data tab's own grid opened to the panes without another open", async () => {
    const { wrapper, client } = setup();
    const t = renderHook(() => useSourceSession("wb1", "t1"), { wrapper });
    await waitFor(() => expect(t.result.current.data?.session).toBe("sess-1"));
    act(() => seedSource(client, "acme", "wb1", "t1", opened("grid-sess")));
    await waitFor(() => expect(t.result.current.data?.session).toBe("grid-sess"));
    expect(h.open).toHaveBeenCalledTimes(1);
  });

  it("reports the server's refusal (source_forbidden) instead of a session", async () => {
    h.open.mockImplementation(async () => { throw new ApiError(403, "no", "source_forbidden", {}); });
    const { wrapper } = setup();
    const t = renderHook(() => useSourceSession("wb1", "t1"), { wrapper });
    await waitFor(() => expect(t.result.current.error).toBeDefined());
    expect(t.result.current.data).toBeUndefined();
  });
});
