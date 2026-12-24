import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetColumnMeta, SheetTab, VizRunResponse } from "@/api/generated/model";
import { ChartPane } from "../ChartPane";
import { PivotTabPane } from "../PivotTabPane";
import { emptyVizParams } from "../vizTabs";

const h = vi.hoisted(() => ({ open: vi.fn(), run: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/sheets/sheets")>()),
  sheetsOpenTab: (...args: unknown[]) => h.open(...args),
  sheetsRunViz: (...args: unknown[]) => h.run(...args),
}));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: () => <div data-testid="chart" /> }));
vi.mock("@/components/chart/StudioPanel", async (orig) => ({
  ...(await orig<typeof import("@/components/chart/StudioPanel")>()),
  StudioPanel: () => <div data-testid="fields">chart fields</div>,
}));

const col = (id: string, type: SheetColumnMeta["type"]): SheetColumnMeta => ({ id, title: id, type, key: false, masked: false, calc: false, formula: null, error: null });
const RESULT: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }, { name: "__grp_0", type: "integer" }],
  rows: [["EMEA", 100, 0], [null, 100, 1]],
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
};
const data = { key: "t1", name: "Sales", kind: "data" } as SheetTab;
const pivot = {
  key: "p1", name: "Revenue by region", kind: "pivot",
  viz: { source: { tab: "t1" }, viz_type: "pivot_table", filters: [],
    params: { version: 2, spec: {}, settings: { "pivot.rows": [], "pivot.cols": [], "pivot.metrics": ["sum:amount"] } } },
} as SheetTab;
const chart = { key: "c1", name: "Chart", kind: "chart", viz: { source: { tab: "t1" }, viz_type: "bar", params: emptyVizParams("bar"), filters: [] } } as SheetTab;

/** A stand-in for the workbook's side panel: the editor draws into the complementary region, the result stays in the tab. */
function Host({ kind, writable, open }: { kind: "pivot" | "chart"; writable: boolean; open: boolean }) {
  const [host, setHost] = useState<HTMLElement | null>(null);
  const tabs = [data, pivot, chart];
  return (
    <div>
      {open && <aside aria-label="Side panel"><div ref={setHost} data-testid="host" /></aside>}
      {kind === "pivot"
        ? <PivotTabPane workbookId="wb1" tab={pivot} tabs={tabs} writable={writable} maxTabs={20} onChange={onChange} onDrilled={() => undefined} editorHost={open ? host : null} />
        : <ChartPane workbookId="wb1" tab={chart} tabs={tabs} writable={writable} onChange={onChange} editorHost={open ? host : null} />}
    </div>
  );
}
const onChange = vi.fn();

function mount(kind: "pivot" | "chart", writable = true, open = true) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const ui = (o: boolean) => (
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/explore/acme/sheets/wb1"]}>
        <Routes><Route path="/explore/:workspace/sheets/:id" element={<Host kind={kind} writable={writable} open={o} />} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
  const view = render(ui(open));
  return { u: userEvent.setup(), setOpen: (o: boolean) => view.rerender(ui(o)) };
}

beforeEach(() => {
  onChange.mockReset();
  h.open.mockReset();
  h.run.mockReset();
  h.open.mockImplementation(async () => ({ status: 200, data: { kind: "data", session: "s1", columns: [col("region", "s"), col("amount", "n")], data_as_of: "2026-12-23T00:00:00Z", pinned: true } }));
  h.run.mockImplementation(async () => ({ status: 200, data: RESULT }));
});

describe("pivot editor in the side panel", () => {
  it("draws the field list and zones in the panel, not in the tab", async () => {
    mount("pivot");
    const panel = screen.getByRole("complementary", { name: "Side panel" });
    expect(await within(panel).findByRole("group", { name: "Rows" })).toBeInTheDocument();
    expect(within(panel).getByRole("group", { name: "Values" })).toBeInTheDocument();
    expect(screen.getAllByRole("group", { name: "Rows" })).toHaveLength(1);
    expect(screen.getByTestId("pivot-pane")).not.toContainElement(screen.getByRole("group", { name: "Rows" }));
  });

  it("adding a field from the panel writes the same pivot update", async () => {
    const { u } = mount("pivot");
    const panel = screen.getByRole("complementary", { name: "Side panel" });
    await within(panel).findByRole("group", { name: "Rows" });
    await u.click(await within(panel).findByRole("button", { name: "Field menu for region" }));
    await u.click(await screen.findByRole("menuitem", { name: "Add to Rows" }));
    const viz = onChange.mock.calls.at(-1)![0] as SheetTab["viz"];
    expect((viz!.params as { settings: Record<string, string[]> }).settings["pivot.rows"]).toEqual(["region"]);
  });

  it("closing the panel keeps the result and the viz mounted", async () => {
    const { setOpen } = mount("pivot");
    await screen.findByTestId("pivot-pane");
    setOpen(false);
    expect(screen.queryByRole("group", { name: "Rows" })).toBeNull();
    expect(screen.getByTestId("pivot-pane")).toBeInTheDocument();
    expect(onChange).not.toHaveBeenCalled();
    setOpen(true);
    expect(await screen.findByRole("group", { name: "Rows" })).toBeInTheDocument();
  });

  it("a viewer still sees the editor, with nothing to remove or drop", async () => {
    mount("pivot", false);
    const panel = screen.getByRole("complementary", { name: "Side panel" });
    expect(await within(panel).findByRole("group", { name: "Rows" })).toBeInTheDocument();
    expect(within(panel).queryByRole("button", { name: /^Remove /i })).toBeNull();
  });
});

describe("chart editor in the side panel", () => {
  it("draws the editor in the panel and the preview in the tab", async () => {
    mount("chart");
    const panel = screen.getByRole("complementary", { name: "Side panel" });
    expect(await within(panel).findByTestId("fields")).toBeInTheDocument();
    expect(screen.getAllByTestId("fields")).toHaveLength(1);
    expect(screen.getByTestId("chart-preview")).toBeInTheDocument();
    expect(within(screen.getByTestId("chart-pane")).queryByTestId("fields")).toBeNull();
  });

  it("closing the panel keeps the preview mounted", async () => {
    const { setOpen } = mount("chart");
    await screen.findByTestId("chart-preview");
    setOpen(false);
    await waitFor(() => expect(screen.queryByTestId("fields")).toBeNull());
    expect(screen.getByTestId("chart-preview")).toBeInTheDocument();
  });

  it("a viewer has no chart editor", async () => {
    mount("chart", false);
    await screen.findByTestId("chart");
    expect(screen.queryByTestId("fields")).toBeNull();
  });
});
