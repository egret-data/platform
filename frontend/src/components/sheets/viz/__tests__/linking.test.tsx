import type { ReactNode } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { OpenTabResponse } from "@/api/generated/model";
import type { SheetTab } from "@/api/generated/model";
import { alsoDeleteText, dashboardWarnings, pivotCellKeys, refreshSources, refreshSource, seedSource, useSourceSession } from "../linking";

const h = vi.hoisted(() => ({ open: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
}));

const opened = (session: string): OpenTabResponse => ({ kind: "data", session, columns: [], data_as_of: "2026-12-23T00:00:00Z", pinned: true, stale: [], warnings: [], refresh_mode: "on_open", point_at: null }) as OpenTabResponse;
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

  it("refreshSources opens again only the named data tabs (each open writes a sheet.open audit), not every source the workbook holds", async () => {
    const { wrapper, client } = setup();
    const t = renderHook(() => [useSourceSession("wb1", "t1"), useSourceSession("wb1", "t2"), useSourceSession("wb1", "t3")] as const, { wrapper });
    await waitFor(() => expect(t.result.current.every(x => x.data !== undefined)).toBe(true));
    expect(h.open).toHaveBeenCalledTimes(3);
    h.open.mockClear();
    await act(async () => { await refreshSources(client, "acme", "wb1", ["t2"]); });
    expect(h.open).toHaveBeenCalledTimes(1);
    expect(h.open.mock.calls[0]![1]).toBe("wb1");
    expect(h.open.mock.calls[0]![2]).toBe("t2");
    h.open.mockClear();
    await act(async () => { await refreshSources(client, "acme", "wb1", []); });
    expect(h.open).not.toHaveBeenCalled();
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

describe("pivotCellKeys", () => {
  it("names a leaf cell by every row and column dimension it sits under", () => {
    expect(pivotCellKeys(["region", "day"], ["North", "2026-03-01"], ["channel"], ["web"])).toEqual({ region: "North", day: "2026-03-01", channel: "web" });
  });
  it("a subtotal row omits the dimensions it rolls up, a total column omits all column dimensions", () => {
    expect(pivotCellKeys(["region", "day"], ["North"], ["channel"], [])).toEqual({ region: "North" });
  });
  it("the grand total has no keys at all", () => {
    expect(pivotCellKeys(["region"], [], ["channel"], [])).toEqual({});
  });
  it("keeps a NULL dimension value as null (the server turns it into is_null)", () => {
    expect(pivotCellKeys(["region"], [null], [], [])).toEqual({ region: null });
  });
});

describe("dashboardWarnings", () => {
  const chart = (key: string, name: string): SheetTab => ({ key, name, kind: "chart" });
  const dash = (id: string, tab_keys: string[]) => ({ dashboard_id: id, name: id, tab_keys });
  it("says how many dashboards show each chart that goes", () => {
    const items = [dash("d1", ["c1"]), dash("d2", ["c1", "c2"]), dash("d3", ["c9"])];
    expect(dashboardWarnings(items, [chart("c1", "Revenue chart"), chart("c2", "Cost chart")])).toEqual([
      "Revenue chart is on 2 dashboards: d1 and d2", "Cost chart is on 1 dashboard: d2",
    ]);
  });
  it("names up to four dashboards, and of more the first three", () => {
    const on = (n: number) => dashboardWarnings(Array.from({ length: n }, (_, i) => dash(`B${i + 1}`, ["c1"])), [chart("c1", "Costs")])[0];
    expect(on(4)).toBe("Costs is on 4 dashboards: B1, B2, B3 and B4");
    expect(on(7)).toBe("Costs is on 7 dashboards: B1, B2, B3 and 4 more");
  });
  it("is silent for a chart on no dashboard and for tabs that are not charts", () => {
    expect(dashboardWarnings([dash("d1", ["c9"])], [chart("c1", "Revenue chart"), { key: "p1", name: "Pivot 1", kind: "pivot" }])).toEqual([]);
  });
});

describe("alsoDeleteText", () => {
  it("names one, two or three dependents the way a sentence does", () => {
    expect(alsoDeleteText(["Revenue chart"])).toBe("Also delete Revenue chart?");
    expect(alsoDeleteText(["Revenue by region", "Revenue chart"])).toBe("Also delete Revenue by region and Revenue chart?");
    expect(alsoDeleteText(["A", "B", "C"])).toBe("Also delete A, B and C?");
  });
});
