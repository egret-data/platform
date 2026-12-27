import { act, render, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetTab, SheetViz, VizRunResponse } from "@/api/generated/model";
import { ChartPane } from "../ChartPane";
import { refreshSource } from "../linking";
import { PivotTabPane } from "../PivotTabPane";

/** What a chart tab and a pivot tab show from the moment their source is refused until it answers again. */
const h = vi.hoisted(() => ({ open: vi.fn(), run: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async orig => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
}));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: ({ rows }: { rows: unknown[][] }) => <div data-testid="chart">{JSON.stringify(rows)}</div> }));

const columns = [["region", "s"], ["amount", "n"]].map(([id, type]) => ({ id, title: id, type, key: false, masked: false, calc: false, formula: null, error: null }));
const answer = (region: string): VizRunResponse => ({
  columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }, { name: "__grp_0", type: "integer" }],
  rows: [[region, 100, 0], [null, 100, 1]] as unknown as VizRunResponse["rows"], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
});
const refusal = () => new ApiError(403, "You do not have access to Sales.", "source_forbidden", { code: "source_forbidden", object: "Sales" });
const data: SheetTab = { key: "t1", name: "Sales", kind: "data" };
const params = { version: 2, spec: { dimensions: ["region"], metrics: ["sum:amount"] }, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] } };
const vizTab = (kind: "chart" | "pivot"): SheetTab => ({ key: "v1", name: "Mine", kind, viz: { source: { tab: "t1" }, viz_type: kind === "chart" ? "bar" : "pivot_table", filters: [], params } as unknown as SheetViz });

let opens = 0;
beforeEach(() => {
  opens = 0;
  h.open.mockReset().mockImplementation(async () => ({ status: 200, data: { kind: "data", session: `sess-${++opens}`, columns, data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
  h.run.mockReset().mockImplementation(async () => ({ status: 200, data: answer("EMEA") }));
});

function setup(kind: "chart" | "pivot") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const edit: { now: (viz: SheetViz) => void } = { now: () => undefined };
  function Pane() {
    const [tab, setTab] = useState(() => vizTab(kind));
    edit.now = viz => setTab(t => ({ ...t, viz }));
    return kind === "chart" ? <ChartPane workbookId="wb1" tab={tab} tabs={[data, tab]} writable={false} onChange={() => undefined} /> : <PivotTabPane workbookId="wb1" tab={tab} tabs={[data, tab]} writable={false} maxTabs={20} onChange={() => undefined} onDrilled={() => undefined} />;
  }
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<Pane />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  const refresh = () => act(async () => refreshSource(client, "acme", "wb1", "t1").catch(() => undefined));
  return {
    refresh,
    again: { "its source is refreshed": refresh, "it is changed": () => act(async () => edit.now({ ...vizTab(kind).viz!, filters: [{ column: "region", op: "is_not_null" }] as never })), "it is run again": () => act(async () => void client.invalidateQueries({ queryKey: ["sheetsRunViz", "acme", "wb1", "v1"] })) },
    kept: () => JSON.stringify(client.getQueryCache().findAll({ queryKey: ["sheetsRunViz"] }).map(q => q.state.data ?? null)),
  };
}
const page = () => document.body.textContent!;

describe.each(["chart", "pivot"] as const)("a %s tab whose source was refused", kind => {
  it.each(["its source is refreshed", "it is changed", "it is run again"] as const)("starts empty when %s", async how => {
    const pane = setup(kind);
    await waitFor(() => expect(page()).toContain("EMEA"));
    h.run.mockImplementation(async () => { throw refusal(); });
    await pane.again["it is run again"]();
    await waitFor(() => expect(page()).toMatch(/do not have access/));
    expect(page()).not.toContain("EMEA");
    expect(pane.kept()).not.toContain("EMEA");
    let land!: () => void;
    h.run.mockImplementation(() => new Promise(r => (land = () => r({ status: 200, data: answer("APAC") }))));
    const before = h.run.mock.calls.length;
    await pane.again[how]();
    await waitFor(() => expect(h.run.mock.calls.length).toBeGreaterThan(before));
    expect(page()).not.toContain("EMEA");
    await act(async () => land());
    await waitFor(() => expect(page()).toContain("APAC"));
  });

  it("starts empty when the open was refused and is asked again", async () => {
    const pane = setup(kind);
    await waitFor(() => expect(page()).toContain("EMEA"));
    const open = h.open.getMockImplementation()!;
    h.open.mockImplementation(async () => { throw refusal(); });
    await pane.refresh();
    await waitFor(() => expect(page()).toMatch(/do not have access|Access requests/));
    expect(page()).not.toContain("EMEA");
    expect(pane.kept()).not.toContain("EMEA");
    h.open.mockImplementation(open);
    h.run.mockImplementation(() => new Promise(() => undefined));
    const before = h.run.mock.calls.length;
    await pane.refresh();
    await waitFor(() => expect(h.run.mock.calls.length).toBeGreaterThan(before));
    expect(page()).not.toContain("EMEA");
  });

  it("any other failure keeps the last result for the next run", async () => {
    const pane = setup(kind);
    await waitFor(() => expect(page()).toContain("EMEA"));
    h.run.mockImplementation(async () => { throw new ApiError(503, "busy", "viz_timeout", {}); });
    await pane.refresh();
    await waitFor(() => expect(page()).toContain("took more than 60 seconds"));
    h.run.mockImplementation(() => new Promise(() => undefined));
    await pane.refresh();
    await waitFor(() => expect(page()).toContain("EMEA"));
  });
});
