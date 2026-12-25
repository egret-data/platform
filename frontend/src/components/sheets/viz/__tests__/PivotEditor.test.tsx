import { useState } from "react";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetColumnMeta, SheetTab, SheetViz, VizWarning } from "@/api/generated/model";
import { PivotEditor, type PivotEditorStatus } from "../PivotEditor";
import { addToZone, emptyPivot, pivotConfigOf, type PivotField } from "../pivotOps";
import { READ_ONLY_WHY } from "../../shell/menuModel";

/**
 * The pivot editor alone (G4 T8): field list, the four zones, totals, problems and warnings, with no
 * result and no query. G4 T9 draws it in the side panel beside pivot cells in the grid.
 */
const h = vi.hoisted(() => ({
  run: vi.fn(),
  drag: null as null | ((e: { active: { id: string }; over: { id: string } | null }) => void),
}));
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsRunViz: (...a: unknown[]) => h.run(...a) }));
// The real DndContext needs layout; the test drives its drop handler directly, as PivotPane's test does.
vi.mock("@dnd-kit/core", async (orig) => {
  const real = await orig<typeof import("@dnd-kit/core")>();
  return { ...real, DndContext: ({ children, onDragEnd }: { children: React.ReactNode; onDragEnd: typeof h.drag }) => { h.drag = onDragEnd; return <>{children}</>; } };
});

const col = (id: string, title: string, type: SheetColumnMeta["type"], masked = false): SheetColumnMeta =>
  ({ id, title, type, key: false, masked, calc: false, formula: null, error: null });
const META: SheetColumnMeta[] = [
  col("region", "Region", "s"), col("amount", "Amount", "n"), col("order_date", "Order date", "d"),
  col("ssn", "SSN", "s", true), col("city", "City", "s"),
];
const SOURCE: SheetTab = { key: "t1", name: "Sales", kind: "data", columns: [{ id: "amount", label: "Revenue", width: 100 }] };
const FIELD = (id: string, type: PivotField["type"]): PivotField => ({ id, label: id, type, hidden: false, masked: false });
const must = (r: ReturnType<typeof addToZone>): SheetViz => { if ("problem" in r) throw new Error(r.problem); return r.viz; };
const withRegionAmount = () => must(addToZone(must(addToZone(emptyPivot("t1"), FIELD("region", "s"), "rows")), FIELD("amount", "n"), "values"));
const settings = (v: SheetViz) => (v.params as { settings: Record<string, unknown> }).settings;

function Host({ initial, canWrite = true, columns = META, status, onDoc }: {
  initial: SheetViz; canWrite?: boolean; columns?: readonly SheetColumnMeta[]; status?: PivotEditorStatus; onDoc?: (v: SheetViz) => void;
}) {
  const [viz, setViz] = useState(initial);
  return (
    <div style={{ width: 320 }}>
      <PivotEditor viz={viz} sourceTab={SOURCE} columns={columns} canWrite={canWrite} status={status}
        onChange={(v) => { onDoc?.(v); setViz(v); }} />
    </div>
  );
}
const lastViz = (spy: ReturnType<typeof vi.fn>) => spy.mock.calls.at(-1)![0] as SheetViz;
async function menuAdd(u: ReturnType<typeof userEvent.setup>, field: string, zone: string) {
  await u.click(screen.getByRole("button", { name: `Field menu for ${field}` }));
  await u.click(await screen.findByRole("menuitem", { name: `Add to ${zone}` }));
}

const fetchSpy = vi.fn();
beforeEach(() => { h.run.mockReset(); h.drag = null; fetchSpy.mockReset(); vi.stubGlobal("fetch", fetchSpy); });
afterEach(() => {
  expect(h.run).not.toHaveBeenCalled();
  expect(fetchSpy).not.toHaveBeenCalled();
  vi.unstubAllGlobals();
});

describe("PivotEditor alone", () => {
  it("draws the field list and the four zones, one column wide, and runs nothing", () => {
    render(<Host initial={withRegionAmount()} />);
    expect(screen.getByRole("searchbox", { name: "Search fields" })).toBeInTheDocument();
    for (const zone of ["Rows", "Columns", "Values", "Filters"]) expect(screen.getByRole("group", { name: zone })).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Rows" })).getByText("Region")).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Rows" }).parentElement).not.toHaveClass("sm:grid-cols-2");
    expect(screen.queryByTestId("pivot-result")).not.toBeInTheDocument();
  });

  it("adds a field with its Add button", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    render(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await menuAdd(u, "City", "Columns");
    expect(pivotConfigOf(lastViz(onDoc)).cols).toEqual(["city"]);
  });

  it("adds a field by drag", () => {
    const onDoc = vi.fn();
    render(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    act(() => h.drag!({ active: { id: "field:region" }, over: { id: "zone:rows" } }));
    expect(pivotConfigOf(lastViz(onDoc)).rows).toEqual(["region"]);
  });

  it("removes a field with its × button", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    render(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Remove Region from Rows" }));
    expect(pivotConfigOf(lastViz(onDoc)).rows).toEqual([]);
  });

  it("filters through the operator and a typed value", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    render(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await menuAdd(u, "City", "Filters");
    await u.type(screen.getByRole("textbox", { name: "Filter value" }), "Huế");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(lastViz(onDoc).filters).toEqual([{ column: "city", op: "eq", values: ["Huế"] }]);
  });

  it("turns row totals off from the Totals popover", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    render(<Host initial={withRegionAmount()} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Totals" }));
    await u.click(await screen.findByRole("switch", { name: "Show row totals" }));
    expect(settings(lastViz(onDoc))["pivot.showRowTotals"]).toBe(false);
  });

  it("names a masked field and lists the run's warnings", () => {
    const warnings: VizWarning[] = [
      { code: "too_many_rows", message: "This pivot has more than 10,000 rows. Add a filter or remove a field", field: null, count: null },
      { code: "masked", message: "SSN is masked for you, so totals use the masked values.", field: "ssn", count: null },
    ];
    render(<Host initial={withRegionAmount()} status={{ warnings, maskedFields: ["ssn"] }} />);
    const bar = screen.getByRole("status", { name: "Pivot warnings" });
    expect(bar).toHaveTextContent("This pivot has more than 10,000 rows.");
    expect(bar.textContent?.match(/SSN is masked for you, so totals use the masked values\./g)).toHaveLength(1);
  });

  it("shows no warning list without a status", () => {
    render(<Host initial={withRegionAmount()} />);
    expect(screen.queryByRole("status", { name: "Pivot warnings" })).not.toBeInTheDocument();
  });

  it("a reader changes nothing: no Add or remove buttons, a drop and a filter edit send no change", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    const viz = { ...withRegionAmount(), filters: [{ column: "city", op: "eq" as const, values: ["Hà Nội"] }] };
    render(<Host initial={viz} canWrite={false} onDoc={onDoc} />);
    expect(screen.queryByRole("button", { name: /Field menu for/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Remove / })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Totals" })).not.toBeInTheDocument();
    act(() => h.drag?.({ active: { id: "field:city" }, over: { id: "zone:rows" } }));
    await u.click(screen.getByRole("button", { name: "Edit filter on City" }));
    const value = screen.queryByRole("textbox", { name: "Filter value" });
    if (value) {
      await u.type(value, "x");
      await u.click(screen.getByRole("button", { name: "Apply filter" }));
    }
    expect(onDoc).not.toHaveBeenCalled();
  });
});

describe("PivotEditor, a reader's filter", () => {
  it("shows the filter but Apply is disabled with the read-only reason, and pressing it or Enter sends nothing", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    const viz = { ...withRegionAmount(), filters: [{ column: "city", op: "eq" as const, values: ["Hà Nội"] }] };
    render(<Host initial={viz} canWrite={false} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Edit filter on City" }));
    const value = screen.getByRole("textbox", { name: "Filter value" });
    expect(value).toHaveValue("Hà Nội");
    expect(value).toHaveAttribute("readonly");
    const apply = screen.getByRole("button", { name: "Apply filter" });
    expect(apply).toHaveAttribute("aria-disabled", "true");
    expect(apply).toHaveAttribute("title", READ_ONLY_WHY);
    expect(apply).toHaveAccessibleDescription(READ_ONLY_WHY);
    expect(screen.getByText(READ_ONLY_WHY)).toBeVisible();
    await u.click(apply);
    await u.type(value, "{Enter}");
    expect(onDoc).not.toHaveBeenCalled();
    // Cancel still closes it.
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("button", { name: "Apply filter" })).not.toBeInTheDocument();
  });

  it("a writer's Apply carries no read-only reason", async () => {
    const u = userEvent.setup();
    const viz = { ...withRegionAmount(), filters: [{ column: "city", op: "eq" as const, values: ["Hà Nội"] }] };
    render(<Host initial={viz} />);
    await u.click(screen.getByRole("button", { name: "Edit filter on City" }));
    expect(screen.getByRole("button", { name: "Apply filter" })).not.toHaveAttribute("aria-disabled");
    expect(screen.getByRole("textbox", { name: "Filter value" })).not.toHaveAttribute("readonly");
    expect(screen.queryByText(READ_ONLY_WHY)).not.toBeInTheDocument();
  });
});

describe("PivotEditor edge cases", () => {
  it("draws while the source columns are still loading", () => {
    render(<Host initial={withRegionAmount()} columns={[]} />);
    expect(screen.getByRole("group", { name: "Rows" })).toHaveTextContent("region");
  });

  it("names a field that no longer exists by its id and still removes it", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    const viz = must(addToZone(withRegionAmount(), FIELD("gone", "s"), "cols"));
    render(<Host initial={viz} onDoc={onDoc} />);
    await u.click(screen.getByRole("button", { name: "Remove gone from Columns" }));
    expect(pivotConfigOf(lastViz(onDoc)).cols).toEqual([]);
  });

  it("refuses a fifth row field in plain words", async () => {
    const u = userEvent.setup();
    const onDoc = vi.fn();
    render(<Host initial={emptyPivot("t1")} onDoc={onDoc} />);
    for (const id of ["region", "amount", "order_date", "ssn"]) act(() => h.drag!({ active: { id: `field:${id}` }, over: { id: "zone:rows" } }));
    const n = onDoc.mock.calls.length;
    await menuAdd(u, "City", "Rows");
    expect(screen.getByRole("alert")).toHaveTextContent("A pivot can have at most 4 fields in Rows. Remove one first.");
    expect(onDoc.mock.calls.length).toBe(n);
  });
});
