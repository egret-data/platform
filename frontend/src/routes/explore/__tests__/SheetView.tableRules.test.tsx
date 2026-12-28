import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CondRule } from "@/api/generated/model";
import { withRules, type FakeRules } from "@/components/sheets/format/__tests__/fakeRules";
import { FakeObjectsServer, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** A table's column filter dialog and table-menu download alongside the rules panel and a rule colouring its rows. */
const h = vi.hoisted(() => ({ perms: new Set<string>(), grids: new Map<string, Record<string, unknown>>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("@glide-grid", async load => {
  const real = await load<typeof import("@glide-grid")>();
  const { createElement, forwardRef } = await import("react");
  return {
    ...real,
    DataEditor: forwardRef((props: Record<string, unknown>, ref) => {
      h.grids.set(props.rowMarkers === "none" ? "table" : "sheet", props);
      return createElement(real.DataEditor as never, { ...props, ref } as never);
    }),
  };
});

const RED = "#ff0000";
const AMOUNT: CondRule = { id: "cf_t", target: { kind: "columns", columns: ["order_id"] }, when: { kind: "number", op: "gt", a: "1" }, style: { fill: RED } };
const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`)!;
const canvas = (id = "o1") => box(id).querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']")!;
const tableCell = (row: number, col: number) => (h.grids.get("table")!.getCellContent as (at: [number, number]) => { themeOverride?: Record<string, string> })([col, row]);
const tableFill = (row: number, col: number) => tableCell(row, col).themeOverride?.bgCell;
const exports = () => server.requests.filter(r => r.method === "POST" && r.path.endsWith("/export"));

let server: FakeObjectsServer;
let fake: FakeRules;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  localStorage.clear();
  h.grids.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:export", "sheet:manage"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

function setup(rules: Partial<FakeRules> = {}) {
  server = new FakeObjectsServer(sheetDoc([ORDERS]));
  fake = withRules(server, {
    tables: new Map([["o1", [AMOUNT]]]),
    tableColour: (_id, r, c) => (c === 0 && r === 1 ? { fill: RED } : undefined),
    ...rules,
  });
}

async function loadedTable() {
  await waitFor(() => expect(box("o1").querySelector("canvas")).not.toBeNull());
  await waitFor(() => expect((h.grids.get("table")?.columns as { title: string }[] | undefined)?.some(c => c.title === "order_id")).toBe(true));
  await pass(200);
}

async function openRules(u: ReturnType<typeof user>) {
  await u.click(screen.getByRole("menuitem", { name: "Format" }));
  await u.click(await screen.findByRole("menuitemcheckbox", { name: "Conditional formatting" }).catch(() => screen.getByRole("menuitem", { name: "Conditional formatting" })));
  await waitFor(() => expect(document.querySelector("[data-name='cond-host'] [data-name='cond-panel']")).not.toBeNull());
}

describe("a filter dialog over a table that rules colour", () => {
  it("stays open with its text while the rule's colours arrive, and its filter is applied", async () => {
    const u = user();
    const held: (() => void)[] = [];
    setup();
    // Hold the table's first rows so the rule's colours land after the dialog is open.
    server.delay = (_m, path) => (path.endsWith("/tabs/o1/window") ? new Promise<void>(resolve => held.push(resolve)) : null);
    renderWorkbook(server, { who: "free" });
    await loadedTable();
    expect(tableFill(1, 0)).toBeUndefined();

    fireEvent.pointerDown(box().querySelector("[data-name='table-object']")!);
    act(() => canvas().focus());
    await pass(50);
    fireEvent.keyDown(canvas(), { key: "F10", shiftKey: true });
    const menu = await screen.findByRole("menu");
    await u.click(within(menu).getByRole("menuitem", { name: "Filter…" }));
    const field = await screen.findByRole("textbox", { name: "Filter value" });
    await u.type(field, "99");
    expect(field).toHaveValue("99");

    // The rows now arrive with the rule's colour; the dialog and what was typed stay.
    server.delay = null;
    await act(async () => held.splice(0).forEach(resolve => resolve()));
    await waitFor(() => expect(tableFill(1, 0)).toBe(RED));
    expect(field).toBeInTheDocument();
    expect(field).toHaveValue("99");

    await u.type(field, "{Enter}");
    const savedFilters = () => (server.workbook.doc.tabs![0]!.objects![0] as { filters?: unknown }).filters;
    await waitFor(() => expect(savedFilters()).toEqual([{ column: "order_id", op: "eq", values: ["99"] }]));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await u.click(within(box()).getByRole("button", { name: "1 filter" }));
    expect(await within(await screen.findByRole("dialog")).findByText("order_id is 99")).toBeInTheDocument();
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    // The table is read again for the filter, and its rule still colours the rows.
    await waitFor(() => expect(tableFill(1, 0)).toBe(RED));
  });
});

describe("a table's menu while the rules panel is open", () => {
  it.each([
    ["an editor", ["sheet:read", "sheet:write", "sheet:export"]],
    ["a reader", ["sheet:read", "sheet:export"]],
  ])("%s starts a download from the table's own menu and the panel stays", async (_who, perms) => {
    const u = user();
    h.perms = new Set(perms);
    setup();
    renderWorkbook(server, { who: "free" });
    await loadedTable();
    await openRules(u);

    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Download as CSV" }));
    await waitFor(() => expect(exports()).toHaveLength(1));
    expect(exports()[0]!.path).toBe(`${WB_URL}/tabs/o1/export`);
    const sent = exports()[0]!.body as { format: string; scope: string; session: string | null };
    expect(sent).toMatchObject({ format: "csv", scope: "tab" });
    expect(server.sessionTabs.get(sent.session ?? "")).toBe("o1");
    expect(document.querySelector("[data-name='cond-host'] [data-name='cond-panel']")).not.toBeNull();
    const downloads = await screen.findByRole("region", { name: "Downloads" });
    expect(within(downloads).getByRole("status")).toBeVisible();
    expect(fake.views).toEqual([]);
  });
});
