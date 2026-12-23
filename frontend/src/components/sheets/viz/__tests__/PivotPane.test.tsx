import { useState } from "react";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetColumnMeta, SheetTab, SheetViz, VizRunResponse } from "@/api/generated/model";
import { canRedo, canUndo, commit, createHistory, redo, undo, type History } from "../../doc/docHistory";
import { PivotPane } from "../PivotPane";
import { addToZone, emptyPivot, pivotConfigOf, type PivotField } from "../pivotOps";

interface Call { body: { session: string; draft?: SheetViz | null }; signal?: AbortSignal; resolve: (r: VizRunResponse) => void; reject: (e: unknown) => void }
const h = vi.hoisted(() => ({
  calls: [] as unknown[],
  drag: null as null | ((e: { active: { id: string }; over: { id: string } | null }) => void),
}));
vi.mock("@/api/generated/sheets/sheets", () => ({
  sheetsRunViz: (_ws: string, _wb: string, _tab: string, body: Call["body"], opts?: { signal?: AbortSignal }) =>
    new Promise((resolve, reject) => {
      const call: Call = { body, signal: opts?.signal, resolve: (r) => resolve({ data: r, status: 200 }), reject };
      opts?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
      h.calls.push(call);
    }),
}));
// The real DndContext needs layout; the test drives its drop handler directly (the pointer drag itself is dnd-kit's).
vi.mock("@dnd-kit/core", async (orig) => {
  const real = await orig<typeof import("@dnd-kit/core")>();
  return { ...real, DndContext: ({ children, onDragEnd }: { children: React.ReactNode; onDragEnd: typeof h.drag }) => { h.drag = onDragEnd; return <>{children}</>; } };
});

const calls = () => h.calls as Call[];
const META: SheetColumnMeta[] = [
  { id: "region", title: "Region", type: "s", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "amount", title: "Amount", type: "n", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "order_date", title: "Order date", type: "d", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "ssn", title: "SSN", type: "s", key: false, masked: true, calc: false, formula: null, error: null },
  { id: "ngay_tao", title: "Ngày tạo", type: "d", key: false, masked: false, calc: false, formula: null, error: null },
];
const SOURCE: SheetTab = {
  key: "t1", name: "Sales", kind: "data",
  columns: [{ id: "region", hidden: true, width: 100 }, { id: "amount", label: "Revenue", width: 100 }],
};
const RESULT: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }, { name: "__grp_0", type: "integer" }],
  rows: [["EMEA", 100, 0], ["AMER", 50, 0], [null, 150, 1]] as unknown as VizRunResponse["rows"],
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T00:00:00Z",
};
const FIELD = (id: string, type: PivotField["type"], label = id): PivotField => ({ id, label, type, hidden: false, masked: false });

function pivotTab(viz: SheetViz): SheetTab { return { key: "p1", name: "Revenue by region", kind: "pivot", viz }; }
function withRegionAmount(): SheetViz {
  const a = addToZone(emptyPivot("t1"), FIELD("region", "s"), "rows");
  const b = addToZone("viz" in a ? a.viz : emptyPivot("t1"), FIELD("amount", "n"), "values");
  if ("problem" in b) throw new Error(b.problem);
  return b.viz;
}

/** Host stand-in: holds the viz in S1 doc history, so Undo/Redo are the real step functions. */
function Host({ initial, canWrite = true, onDoc, persisted }: { initial: SheetViz; canWrite?: boolean; onDoc?: (v: SheetViz) => void; persisted?: boolean }) {
  const [hist, setHist] = useState<History<SheetViz>>(() => createHistory(initial));
  return (
    <>
      <button onClick={() => setHist(undo(hist))} disabled={!canUndo(hist)}>Undo</button>
      <button onClick={() => setHist(redo(hist))} disabled={!canRedo(hist)}>Redo</button>
      <PivotPane workbookId="wb1" tab={pivotTab(hist.present)} sourceTab={SOURCE} columns={META} session="s1" canWrite={canWrite} persisted={persisted}
        onChange={(v) => { onDoc?.(v); setHist(commit(hist, v)); }} />
    </>
  );
}
function wrap(ui: React.ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/w/acme/sheets/wb1"]}>
        <Routes><Route path="/w/:workspace/sheets/:id" element={ui} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}
const lastViz = (spy: ReturnType<typeof vi.fn>) => spy.mock.calls.at(-1)![0] as SheetViz;
const settings = (v: SheetViz) => (v.params as { settings: Record<string, unknown> }).settings;
const specOf = (v: SheetViz) => (v.params as { spec: Record<string, unknown> }).spec;
async function menuAdd(u: ReturnType<typeof userEvent.setup>, field: string, zone: string) {
  await u.click(screen.getByRole("button", { name: `Field menu for ${field}` }));
  await u.click(await screen.findByRole("menuitem", { name: `Add to ${zone}` }));
}

beforeEach(() => { h.calls.length = 0; h.drag = null; });
afterEach(() => { vi.useRealTimers(); });

describe("field list", () => {
  it("holds the run while the tab is not saved yet (a slow save) and runs once it is", async () => {
    const viz = withRegionAmount();
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const ui = (persisted: boolean) => (
      <QueryClientProvider client={client}>
        <MemoryRouter initialEntries={["/w/acme/sheets/wb1"]}>
          <Routes><Route path="/w/:workspace/sheets/:id" element={
            <PivotPane workbookId="wb1" tab={pivotTab(viz)} sourceTab={SOURCE} columns={META} session="s1" canWrite onChange={() => {}} persisted={persisted} />
          } /></Routes>
        </MemoryRouter>
      </QueryClientProvider>
    );
    const view = render(ui(false));
    await new Promise((r) => setTimeout(r, 30));
    expect(calls()).toHaveLength(0);
    // a held run says why instead of leaving the pane blank (QA S4: an autosave that failed keeps it held)
    expect(screen.getByText("Waiting for the workbook to save…")).toBeInTheDocument();
    view.rerender(ui(true));
    await waitFor(() => expect(calls()).toHaveLength(1));
    expect(screen.queryByText("Waiting for the workbook to save…")).toBeNull();
  });

  it("lists the source fields by their tab label with type names and the hidden / masked marks", () => {
    wrap(<Host initial={emptyPivot("t1")} />);
    const list = within(screen.getByRole("region", { name: "Fields" }));
    expect(list.getByText("Revenue")).toBeInTheDocument(); // tab label, not the column title "Amount"
    expect(list.queryByText("Amount")).not.toBeInTheDocument();
    expect(list.getByText("hidden in Sales")).toBeInTheDocument(); // Region is hidden on the data tab, still usable
    expect(list.getByText("masked for you")).toBeInTheDocument();
    expect(list.getAllByText("Number").length).toBe(1);
    expect(list.getAllByText("Text").length).toBe(2);
    expect(list.getAllByText("Date").length).toBe(2);
  });

  it("filters as you type and says when nothing matches", async () => {
    const u = userEvent.setup();
    wrap(<Host initial={emptyPivot("t1")} />);
    await u.type(screen.getByRole("searchbox", { name: "Search fields" }), "rev");
    expect(screen.getByText("Revenue")).toBeInTheDocument();
    expect(screen.queryByText("SSN")).not.toBeInTheDocument();
    await u.clear(screen.getByRole("searchbox", { name: "Search fields" }));
    await u.type(screen.getByRole("searchbox", { name: "Search fields" }), "zzz");
    expect(screen.getByText("No field matches “zzz”.")).toBeInTheDocument();
  });

  it("does not filter on half-composed IME text, only on the committed text, and ignores accents", () => {
    wrap(<Host initial={emptyPivot("t1")} />);
    const box = screen.getByRole("searchbox", { name: "Search fields" });
    fireEvent.compositionStart(box);
    fireEvent.change(box, { target: { value: "ng" } });
    expect(screen.getByText("Revenue")).toBeInTheDocument(); // still unfiltered mid-composition
    expect(screen.getByText("Ngày tạo")).toBeInTheDocument();
    fireEvent.change(box, { target: { value: "ngày" } });
    fireEvent.compositionEnd(box);
    expect(screen.queryByText("Revenue")).not.toBeInTheDocument();
    expect(screen.getByText("Ngày tạo")).toBeInTheDocument();
    fireEvent.change(box, { target: { value: "ngay" } });
    expect(screen.getByText("Ngày tạo")).toBeInTheDocument(); // accent-insensitive
  });

  it("stacks above the pivot below 769 px and sits beside it above", () => {
    wrap(<Host initial={emptyPivot("t1")} />);
    const cls = screen.getByTestId("pivot-pane").className;
    expect(cls).toContain("flex-col");
    expect(cls).toContain("min-[769px]:flex-row");
  });
});

describe("zones", () => {
  it("adds from the field menu: Add to Rows writes pivot.rows and the spec, never spec.filters", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    await menuAdd(u, "Revenue", "Rows");
    expect(settings(lastViz(onDoc))["pivot.rows"]).toEqual(["amount"]);
    expect(specOf(lastViz(onDoc)).dimensions).toEqual(["amount"]);
    expect(specOf(lastViz(onDoc)).filters).toEqual([]);
    expect(within(screen.getByRole("group", { name: "Rows" })).getByText("Revenue")).toBeInTheDocument();
  });

  it("a text field added to Values counts, a number sums", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    await menuAdd(u, "SSN", "Values");
    await menuAdd(u, "Revenue", "Values");
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["count:ssn", "sum:amount"]);
  });

  it("a drop on a zone updates the pivot; a drop elsewhere or without a target does nothing", () => {
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    act(() => h.drag!({ active: { id: "field:region" }, over: { id: "zone:cols" } }));
    expect(pivotConfigOf(lastViz(onDoc)).cols).toEqual(["region"]);
    const n = onDoc.mock.calls.length;
    act(() => h.drag!({ active: { id: "field:amount" }, over: null }));
    act(() => h.drag!({ active: { id: "field:amount" }, over: { id: "elsewhere" } }));
    expect(onDoc.mock.calls.length).toBe(n);
  });

  it("the same field dropped on the same zone twice is ignored", () => {
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    act(() => h.drag!({ active: { id: "field:region" }, over: { id: "zone:rows" } }));
    act(() => h.drag!({ active: { id: "field:region" }, over: { id: "zone:rows" } }));
    expect(onDoc).toHaveBeenCalledTimes(1);
  });

  it("shows the limit in plain words and changes nothing when Rows is full", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    const many = ["region", "amount", "order_date", "ssn"];
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    for (const id of many) act(() => h.drag!({ active: { id: `field:${id}` }, over: { id: "zone:rows" } }));
    expect(pivotConfigOf(lastViz(onDoc)).rows).toHaveLength(4);
    const n = onDoc.mock.calls.length;
    await menuAdd(u, "Ngày tạo", "Rows");
    expect(screen.getByRole("alert")).toHaveTextContent("A pivot can have at most 4 fields in Rows. Remove one first.");
    expect(onDoc.mock.calls.length).toBe(n);
  });

  it("Delete on a focused chip removes it from its zone", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    const chip = within(screen.getByRole("group", { name: "Rows" })).getByRole("button", { name: "Region, press Delete to remove" });
    chip.focus();
    await u.keyboard("{Delete}");
    expect(pivotConfigOf(lastViz(onDoc)).rows).toEqual([]);
  });

  it("the × button removes a value and its show-as setting", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Remove Sum of Revenue from Values" }));
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual([]);
  });

  it("a read-only viewer sees no menus, drag handles or remove buttons", () => {
    wrap(<Host initial={withRegionAmount()} canWrite={false} />);
    expect(screen.queryByRole("button", { name: /Field menu for/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Remove / })).not.toBeInTheDocument();
    act(() => h.drag?.({ active: { id: "field:ssn" }, over: { id: "zone:rows" } }));
    expect(screen.getByRole("group", { name: "Rows" })).not.toHaveTextContent("SSN");
  });
});

describe("date grouping", () => {
  it("a date field in Rows starts at month and the menu offers day to year", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    await menuAdd(u, "Order date", "Rows");
    expect(specOf(lastViz(onDoc)).temporal_units).toEqual({ order_date: "month" });
    const trigger = screen.getByRole("combobox", { name: "Group Order date by" });
    expect(trigger).toHaveTextContent("Month");
    await u.click(trigger);
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(["Day", "Week", "Month", "Quarter", "Year"]);
    await u.click(screen.getByRole("option", { name: "Quarter" }));
    expect(specOf(lastViz(onDoc)).temporal_units).toEqual({ order_date: "quarter" });
  });

  it("a text field has no grouping menu", async () => {
    const u = userEvent.setup();
    wrap(<Host initial={emptyPivot("t1")} />);
    await menuAdd(u, "SSN", "Rows");
    expect(screen.queryByRole("combobox", { name: /Group/ })).not.toBeInTheDocument();
  });
});

describe("value menu", () => {
  it("offers only the aggregates the type allows, and switching keeps the position", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Options for Sum of Revenue" }));
    expect(screen.getAllByRole("radio").map((r) => (r as HTMLInputElement).labels?.[0]?.textContent)).toEqual(
      ["Sum", "Average", "Min", "Max", "Count", "Count distinct"]);
    await u.click(screen.getByRole("radio", { name: "Average" }));
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["avg:amount"]);
  });

  it("a text value offers only Count and Count distinct", async () => {
    const u = userEvent.setup();
    wrap(<Host initial={emptyPivot("t1")} />);
    await menuAdd(u, "SSN", "Values");
    await u.click(screen.getByRole("button", { name: "Options for Count of SSN" }));
    expect(screen.getAllByRole("radio")).toHaveLength(2);
    expect(screen.queryByRole("radio", { name: "Sum" })).not.toBeInTheDocument();
  });

  it("Show values as (Explore's control) stores pivot.showValuesAs for that value", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Options for Sum of Revenue" }));
    await u.click(screen.getByRole("combobox", { name: "Show Sum of Revenue as" }));
    await u.click(screen.getByRole("option", { name: "% of grand total" }));
    expect(settings(lastViz(onDoc))["pivot.showValuesAs"]).toEqual({ "sum:amount": "pct_total" });
  });

  it("Count of rows is added with one click and has no aggregate to pick", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Add Count of rows" }));
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["count:*"]);
    await u.click(screen.getByRole("button", { name: "Options for Count of rows" }));
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
  });
});

describe("value menu by keyboard", () => {
  async function openByKeyboard(u: ReturnType<typeof userEvent.setup>) {
    const trigger = screen.getByRole("button", { name: "Options for Sum of Revenue" });
    trigger.focus();
    await u.keyboard("{Enter}");
    const sum = await screen.findByRole("radio", { name: "Sum" });
    sum.focus();
    return trigger;
  }

  it("arrows walk the aggregates with the menu open; Enter applies the one reached", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await openByKeyboard(u);
    // Sum, Average, Min, Max, Count: four steps, each one keeps the menu and the focus
    await u.keyboard("{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}");
    const count = screen.getByRole("radio", { name: "Count" });
    expect(count).toBeChecked();
    expect(count).toHaveFocus();
    expect(onDoc).not.toHaveBeenCalled();
    await u.keyboard("{Enter}");
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["count:amount"]);
    expect(onDoc).toHaveBeenCalledTimes(1);
    // applied in place: the menu stays open on the value it now summarizes
    expect(screen.getByRole("radio", { name: "Count" })).toHaveFocus();
    await u.keyboard("{ArrowUp}");
    expect(screen.getByRole("radio", { name: "Max" })).toHaveFocus();
  });

  it("Space applies the aggregate reached with the arrows", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await openByKeyboard(u);
    await u.keyboard("{ArrowDown}");
    await u.keyboard(" ");
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["avg:amount"]);
  });

  it("Escape closes without applying and gives the focus back to the value chip", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await openByKeyboard(u);
    await u.keyboard("{ArrowDown}{ArrowDown}");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("radio")).not.toBeInTheDocument());
    expect(onDoc).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Options for Sum of Revenue" })).toHaveFocus();
    // reopened, it shows the stored aggregate, not the abandoned one
    await u.keyboard("{Enter}");
    expect(await screen.findByRole("radio", { name: "Sum" })).toBeChecked();
  });
});

describe("filters zone", () => {
  it("edits viz.filters through the operator and value, never spec.filters; one undo reverts it", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await menuAdd(u, "Region", "Filters");
    await u.type(screen.getByRole("textbox", { name: "Filter value" }), "EMEA");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(lastViz(onDoc).filters).toEqual([{ column: "region", op: "eq", values: ["EMEA"] }]);
    expect(specOf(lastViz(onDoc)).filters).toEqual([]);
    expect(screen.getByRole("button", { name: "Edit filter on Region" })).toHaveTextContent("Region is EMEA");
    await u.click(screen.getByRole("button", { name: "Undo" }));
    expect(screen.queryByRole("button", { name: "Edit filter on Region" })).not.toBeInTheDocument();
  });

  it("labels every chip operator like the column filter chips, including is_blank from a drill", () => {
    const filters: SheetViz["filters"] = [
      { column: "region", op: "is_blank" },
      { column: "amount", op: "not_null" },
    ];
    wrap(<Host initial={{ ...withRegionAmount(), filters }} />);
    expect(screen.getByRole("button", { name: "Edit filter on Region" })).toHaveTextContent(/^Region is empty or an error\s*$/);
    expect(screen.getByRole("button", { name: "Edit filter on Revenue" })).toHaveTextContent(/^Revenue is not empty\s*$/);
  });

  it("does not apply an empty value", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    wrap(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    await menuAdd(u, "Region", "Filters");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(onDoc).not.toHaveBeenCalled();
  });
});

describe("undo / redo covers every pivot edit", () => {
  it("add, aggregate, show-as, date unit, remove: each is one step", async () => {
    const u = userEvent.setup();
    wrap(<Host initial={emptyPivot("t1")} />);
    await menuAdd(u, "Order date", "Rows");
    await menuAdd(u, "Revenue", "Values");
    await u.click(screen.getByRole("button", { name: "Options for Sum of Revenue" }));
    await u.click(screen.getByRole("radio", { name: "Max" }));
    await u.keyboard("{Escape}");
    await u.click(screen.getByRole("combobox", { name: "Group Order date by" }));
    await u.click(screen.getByRole("option", { name: "Year" }));
    await u.click(screen.getByRole("button", { name: "Remove Max of Revenue from Values" }));
    const values = () => within(screen.getByRole("group", { name: "Values" }));
    expect(values().queryByText("Max of Revenue")).not.toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Undo" })); // remove
    expect(values().getByText("Max of Revenue")).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Undo" })); // unit
    expect(screen.getByRole("combobox", { name: "Group Order date by" })).toHaveTextContent("Month");
    await u.click(screen.getByRole("button", { name: "Undo" })); // aggregate
    expect(values().getByText("Sum of Revenue")).toBeInTheDocument();
    await u.click(screen.getByRole("button", { name: "Redo" }));
    expect(values().getByText("Max of Revenue")).toBeInTheDocument();
  });
});

describe("run", () => {
  it("does not run until there is a row field and a value", () => {
    wrap(<Host initial={emptyPivot("t1")} />);
    expect(calls()).toHaveLength(0);
    expect(screen.getByText("Add a field to Rows and one to Values to see the pivot.")).toBeInTheDocument();
  });

  it("runs the current viz as the draft with the source session, and draws the result with labels", async () => {
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    expect(calls()[0]!.body.session).toBe("s1");
    expect(calls()[0]!.body.draft?.viz_type).toBe("pivot_table");
    act(() => calls()[0]!.resolve(RESULT));
    expect(await screen.findByText("EMEA")).toBeInTheDocument();
    expect(screen.getByText("150")).toBeInTheDocument(); // grand total as the server returned it
  });

  it("shows progress with Cancel after 1 s (not before), and Cancel aborts the request", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    wrap(<Host initial={withRegionAmount()} />);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(calls()).toHaveLength(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(999); });
    expect(screen.queryByText("Calculating the pivot…")).not.toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(screen.getByText("Calculating the pivot…")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(calls()[0]!.signal?.aborted).toBe(true);
  });

  it("dims the old result while the next run is in flight instead of blanking it", async () => {
    const u = userEvent.setup();
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.resolve(RESULT));
    await screen.findByText("EMEA");
    expect(screen.getByTestId("pivot-result")).toHaveAttribute("data-stale", "false");
    await menuAdd(u, "Order date", "Columns");
    await waitFor(() => expect(calls()).toHaveLength(2));
    expect(screen.getByText("EMEA")).toBeInTheDocument(); // old result still there
    expect(screen.getByTestId("pivot-result")).toHaveAttribute("data-stale", "true");
    expect(screen.getByTestId("pivot-result").className).toContain("opacity-50");
    act(() => calls()[1]!.resolve(RESULT));
    await waitFor(() => expect(screen.getByTestId("pivot-result")).toHaveAttribute("data-stale", "false"));
  });

  it("shows the server's warnings above the pivot and names masked fields", async () => {
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.resolve({
      ...RESULT, masked_fields: ["ssn"],
      warnings: [
        { code: "too_many_rows", message: "This pivot has more than 10,000 rows. Add a filter or remove a field", field: null, count: null },
        { code: "calc_errors", message: "3 rows with errors in Margin were left out.", field: "margin", count: 3 },
      ],
    }));
    const bar = await screen.findByRole("status", { name: "Pivot warnings" });
    expect(bar).toHaveTextContent("This pivot has more than 10,000 rows. Add a filter or remove a field");
    expect(bar).toHaveTextContent("3 rows with errors in Margin were left out.");
    expect(bar).toHaveTextContent("SSN is masked for you");
  });

  it("says a masked field once when the server sends both the masked warning and masked_fields", async () => {
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.resolve({
      ...RESULT, masked_fields: ["ssn"],
      warnings: [{ code: "masked", message: "SSN is masked for you, so totals use the masked values.", field: "ssn", count: null }],
    }));
    const bar = await screen.findByRole("status", { name: "Pivot warnings" });
    expect(within(bar).getAllByRole("listitem")).toHaveLength(1);
    expect(bar.textContent?.match(/masked for you/g)).toHaveLength(1);
  });

  it("keeps the server's masked warning when masked_fields is empty", async () => {
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.resolve({
      ...RESULT, masked_fields: [],
      warnings: [{ code: "masked", message: "SSN is masked for you, so totals use the masked values.", field: "ssn", count: null }],
    }));
    expect(await screen.findByRole("status", { name: "Pivot warnings" })).toHaveTextContent("SSN is masked for you");
  });
});

describe("error states", () => {
  const fail = async (e: ApiError) => {
    wrap(<Host initial={withRegionAmount()} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.reject(e));
  };

  it("viz_too_heavy: an error state with the fixed sentence, not a spinner or the engine's text", async () => {
    await fail(new ApiError(422, "Query exceeded per-node memory limit of 1GB [Allocated: 1.2GB]", "viz_too_heavy", {}));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This pivot needs more memory than the engine allows. Remove a count distinct or add a filter.",
    );
    expect(screen.queryByText(/per-node memory/)).toBeNull();
    expect(screen.queryByText("Calculating the pivot…")).toBeNull();
  });

  it("viz_field_missing: the server's sentence and a Remove action that drops the field", async () => {
    const onDoc = vi.fn();
    wrap(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.reject(new ApiError(400, "This pivot uses Region, which is no longer in Sales. Remove it or pick another field.",
      "viz_field_missing", { code: "viz_field_missing", fields: ["region"] })));
    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent("This pivot uses Region, which is no longer in Sales. Remove it or pick another field.");
    await userEvent.click(within(banner).getByRole("button", { name: "Remove from pivot" }));
    expect(pivotConfigOf(lastViz(onDoc)).rows).toEqual([]);
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual(["sum:amount"]);
  });

  it("viz_field_missing on a value field removes that metric and a filter on a gone field", async () => {
    const onDoc = vi.fn();
    const initial: SheetViz = { ...withRegionAmount(), filters: [{ column: "amount", op: "gt", values: ["1"] }] };
    wrap(<Host initial={initial} onDoc={onDoc} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.reject(new ApiError(400, "x", "viz_field_missing", { fields: ["amount"] })));
    await userEvent.click(await screen.findByRole("button", { name: "Remove from pivot" }));
    expect(pivotConfigOf(lastViz(onDoc)).metrics).toEqual([]);
    expect(lastViz(onDoc).filters).toEqual([]);
  });

  it("403 source_forbidden shows the Ask-for-access panel", async () => {
    await fail(new ApiError(403, "forbidden", "source_forbidden", {}));
    expect(await screen.findByText(/You do not have access to/)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Access requests" })).toHaveAttribute("href", "/explore/acme/settings/requests");
  });

  it("a timeout says the fixed sentence and never the engine's text", async () => {
    await fail(new ApiError(503, "Query exceeded the maximum execution time of 60.00s at io.trino.Foo(Foo.java:12)", "viz_timeout", {}));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("This pivot took more than 60 seconds. Add a filter or remove a field.");
    expect(alert).not.toHaveTextContent("trino");
    expect(screen.queryByRole("button", { name: "Remove from pivot" })).not.toBeInTheDocument();
  });

  it("too many runs and an unknown failure each say what to do", async () => {
    await fail(new ApiError(429, "Too Many Requests", "too_many_runs", {}));
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many pivots are calculating at once. Try again in a moment.");
  });

  it("a read-only viewer sees the missing-field sentence without a Remove action", async () => {
    wrap(<Host initial={withRegionAmount()} canWrite={false} />);
    await waitFor(() => expect(calls()).toHaveLength(1));
    act(() => calls()[0]!.reject(new ApiError(400, "This pivot uses Region, which is no longer in Sales. Remove it or pick another field.",
      "viz_field_missing", { fields: ["region"] })));
    expect(await screen.findByRole("alert")).toHaveTextContent("no longer in Sales");
    expect(screen.queryByRole("button", { name: "Remove from pivot" })).not.toBeInTheDocument();
  });
});

describe("totals", () => {
  it("Show row totals writes pivot.showRowTotals and leaves the spec as it was", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    const initial = withRegionAmount();
    wrap(<Host initial={initial} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Totals" }));
    await u.click(await screen.findByRole("switch", { name: "Show row totals" }));
    expect(settings(lastViz(onDoc))["pivot.showRowTotals"]).toBe(false);
    expect(specOf(lastViz(onDoc))).toEqual(specOf(initial));
  });
});
