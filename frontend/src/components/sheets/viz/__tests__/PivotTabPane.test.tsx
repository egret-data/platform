import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetColumnMeta, SheetTab, VizRunResponse } from "@/api/generated/model";
import { refreshSource } from "../linking";
import { PivotTabPane } from "../PivotTabPane";

const h = vi.hoisted(() => ({ open: vi.fn(), run: vi.fn(), drill: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
  sheetsDrillViz: (...args: unknown[]) => h.drill(...args),
}));

const col = (id: string, type: SheetColumnMeta["type"]): SheetColumnMeta => ({ id, title: id, type, key: false, masked: false, calc: false, formula: null, error: null });
const RESULT: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }, { name: "__grp_0", type: "integer" }],
  rows: [["EMEA", 100, 0], ["AMER", 50, 0], [null, 150, 1]],
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
};
const data: SheetTab = { key: "t1", name: "Sales", kind: "data" };
const pivot: SheetTab = {
  key: "p1", name: "Revenue by region", kind: "pivot",
  viz: { source: { tab: "t1" }, viz_type: "pivot_table", filters: [],
    params: { version: 2, spec: {}, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] } } },
} as SheetTab;

function setup(tabs: SheetTab[] = [data, pivot], over: { maxTabs?: number; writable?: boolean } = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const onChange = vi.fn();
  const onDrilled = vi.fn();
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<PivotTabPane workbookId="wb1" tab={pivot} tabs={tabs} writable={over.writable ?? true} maxTabs={over.maxTabs ?? 20} onChange={onChange} onDrilled={onDrilled} />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return { client, onChange, onDrilled, u: userEvent.setup() };
}

beforeEach(() => {
  h.open.mockReset();
  h.run.mockReset();
  h.drill.mockReset();
  h.open.mockImplementation(async () => ({ status: 200, data: { kind: "data", session: "sess-1", columns: [col("region", "s"), col("amount", "n")], data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
  h.run.mockImplementation(async () => ({ status: 200, data: RESULT }));
});

describe("PivotTabPane", () => {
  it("opens the pivot's data tab and draws the pivot over its session", async () => {
    setup();
    expect(await screen.findByTestId("pivot-result")).toHaveTextContent("EMEA");
    expect(h.open).toHaveBeenCalledWith("acme", "wb1", "t1", expect.anything());
    expect(h.run.mock.calls[0]![2]).toBe("p1");
    expect(h.run.mock.calls[0]![3]).toMatchObject({ session: "sess-1" });
  });

  it("says so when the data tab behind the pivot was deleted, and opens nothing", async () => {
    setup([pivot]);
    expect(await screen.findByRole("alert")).toHaveTextContent("The data tab this pivot uses was deleted.");
    expect(h.open).not.toHaveBeenCalled();
  });

  it("shows the Ask-for-access panel when the viewer may not read the source", async () => {
    h.open.mockImplementation(async () => { throw new ApiError(403, "forbidden", "source_forbidden", { code: "source_forbidden", details: { object: "Sales" } }); });
    setup();
    await waitFor(() => expect(screen.getByRole("link", { name: "Access requests" })).toBeInTheDocument());
    expect(h.run).not.toHaveBeenCalled();
  });

  it("says the source could not be opened for any other failure", async () => {
    h.open.mockImplementation(async () => { throw new ApiError(503, "down", "engine_unavailable", {}); });
    setup();
    expect(await screen.findByRole("alert")).toHaveTextContent("The data tab could not be opened. Try again.");
  });

  describe("drill-through", () => {
    const DRILLED: SheetTab = { key: "", name: "Sales – EMEA", kind: "data", filters: [{ column: "region", op: "eq", values: ["EMEA"] }] };
    beforeEach(() => { h.drill.mockImplementation(async () => ({ status: 200, data: { tab: DRILLED } })); });
    const cellOf = async (text: string) => within(await screen.findByTestId("pivot-result")).getByText(text);

    it("double-click on a value posts the cell with the source session and hands the returned tab up", async () => {
      const { u, onDrilled } = setup();
      await u.dblClick(await cellOf("100"));
      await waitFor(() => expect(onDrilled).toHaveBeenCalledWith(DRILLED));
      expect(h.drill).toHaveBeenCalledTimes(1);
      const [ws, wb, tab, body] = h.drill.mock.calls[0]!;
      expect([ws, wb, tab]).toEqual(["acme", "wb1", "p1"]);
      expect(body).toEqual({ session: "sess-1", cell: { region: "EMEA" } });
    });

    it("double-click on the grand total posts an empty cell", async () => {
      const { u, onDrilled } = setup();
      await u.dblClick(await cellOf("150"));
      await waitFor(() => expect(onDrilled).toHaveBeenCalled());
      expect(h.drill.mock.calls[0]![3].cell).toEqual({});
    });

    it("a NULL region drills with null, not the label '(blank)'", async () => {
      h.run.mockImplementation(async () => ({ status: 200, data: { ...RESULT, rows: [[null, 7, 0], [null, 7, 1]] } }));
      const { u, onDrilled } = setup();
      const result = await screen.findByTestId("pivot-result");
      await u.dblClick(within(result).getAllByText("7")[0]!);
      await waitFor(() => expect(onDrilled).toHaveBeenCalled());
      expect(h.drill.mock.calls[0]![3].cell).toEqual({ region: null });
    });

    it("410 says the data changed and offers Refresh, which opens the source again and re-runs the pivot", async () => {
      h.drill.mockImplementationOnce(async () => { throw new ApiError(410, "The data changed.", "viz_source_changed", {}); });
      let n = 1;
      h.open.mockImplementation(async () => ({ status: 200, data: { kind: "data", session: `sess-${n++}`, columns: [col("region", "s"), col("amount", "n")], data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
      const { u, onDrilled } = setup();
      await u.dblClick(await cellOf("100"));
      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent("The data changed since this pivot was calculated.");
      expect(onDrilled).not.toHaveBeenCalled();
      await u.click(within(alert).getByRole("button", { name: "Refresh" }));
      await waitFor(() => expect(h.run.mock.calls.at(-1)![3]).toMatchObject({ session: "sess-2" }));
      await waitFor(() => expect(screen.queryByText(/The data changed since/)).toBeNull());
      await u.dblClick(await cellOf("100"));
      await waitFor(() => expect(onDrilled).toHaveBeenCalled());
      expect(h.drill.mock.calls.at(-1)![3].session).toBe("sess-2");
    });

    it("another failure says the rows could not be opened, with no engine text", async () => {
      h.drill.mockImplementation(async () => { throw new ApiError(500, "SELECT * FROM secret.t", "internal", {}); });
      const { u, onDrilled } = setup();
      await u.dblClick(await cellOf("100"));
      const alert = await screen.findByRole("alert");
      expect(alert).not.toHaveTextContent("SELECT");
      expect(alert).toHaveTextContent("The rows behind this cell could not be opened.");
      expect(onDrilled).not.toHaveBeenCalled();
    });

    it("a viewer cannot save the tab, so a double-click does nothing", async () => {
      const { u, onDrilled } = setup([data, pivot], { writable: false });
      await u.dblClick(await cellOf("100"));
      expect(h.drill).not.toHaveBeenCalled();
      expect(onDrilled).not.toHaveBeenCalled();
    });

    it("at the tab limit it says so and does not call the server", async () => {
      const { u, onDrilled } = setup([data, pivot], { maxTabs: 2 });
      await u.dblClick(await cellOf("100"));
      expect(await screen.findByRole("alert")).toHaveTextContent("A workbook can have at most 2 tabs. Delete one to open these rows.");
      expect(h.drill).not.toHaveBeenCalled();
      expect(onDrilled).not.toHaveBeenCalled();
    });

    it("a second double-click while the first is still running does not open two tabs", async () => {
      let release!: () => void;
      h.drill.mockImplementation(() => new Promise(resolve => { release = () => resolve({ status: 200, data: { tab: DRILLED } }); }));
      const { u, onDrilled } = setup();
      const cell = await cellOf("100");
      await u.dblClick(cell);
      await u.dblClick(cell);
      expect(h.drill).toHaveBeenCalledTimes(1);
      await act(async () => release());
      await waitFor(() => expect(onDrilled).toHaveBeenCalledTimes(1));
    });
  });

  it("stale_viz_response_after_refresh_is_ignored: an answer for the old session lands late and is not drawn", async () => {
    const pending: { session: string; resolve: (r: VizRunResponse) => void }[] = [];
    h.run.mockImplementation((_ws: string, _wb: string, _tab: string, body: { session: string }) =>
      new Promise(resolve => { pending.push({ session: body.session, resolve: r => resolve({ status: 200, data: r }) }); }));
    let n = 1;
    h.open.mockImplementation(async () => ({ status: 200, data: { kind: "data", session: `sess-${n++}`, columns: [col("region", "s"), col("amount", "n")], data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
    const { client } = setup();
    await waitFor(() => expect(pending.map(p => p.session)).toEqual(["sess-1"]));
    await act(async () => { await refreshSource(client, "acme", "wb1", "t1"); });
    await waitFor(() => expect(pending.map(p => p.session)).toEqual(["sess-1", "sess-2"]));
    // The new session answers first, the old one late with different numbers.
    await act(async () => pending[1]!.resolve({ ...RESULT, rows: [["EMEA", 111, 0], [null, 111, 1]] }));
    await act(async () => pending[0]!.resolve({ ...RESULT, rows: [["EMEA", 999, 0], [null, 999, 1]] }));
    const result = await screen.findByTestId("pivot-result");
    expect(result).toHaveTextContent("111");
    expect(result).not.toHaveTextContent("999");
  });
});
