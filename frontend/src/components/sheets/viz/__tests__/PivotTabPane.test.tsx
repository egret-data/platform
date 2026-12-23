import { render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetColumnMeta, SheetTab, VizRunResponse } from "@/api/generated/model";
import { PivotTabPane } from "../PivotTabPane";

const h = vi.hoisted(() => ({ open: vi.fn(), run: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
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

function setup(tabs: SheetTab[] = [data, pivot]) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const onChange = vi.fn();
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<PivotTabPane workbookId="wb1" tab={pivot} tabs={tabs} writable onChange={onChange} />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return { client, onChange };
}

beforeEach(() => {
  h.open.mockReset();
  h.run.mockReset();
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
});
