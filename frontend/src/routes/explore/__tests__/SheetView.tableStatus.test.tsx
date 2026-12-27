import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import { FakeObjectsServer, migrated, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { baseDoc } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** The status bar, the name box and Go to row while a table on a sheet is selected. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

const ORDERS = table({ size: { rows: 4, cols: 5 } });
const ITEMS = table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 }, size: { rows: 4, cols: 5 } });
let server: FakeObjectsServer;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new FakeObjectsServer(sheetDoc([ORDERS, ITEMS]));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

const canvas = (id: string) => document.querySelector<HTMLElement>(`[data-object-id="${id}"] canvas[data-testid='data-grid-canvas']`);
const inTable = () => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null;
const bar = () => within(document.querySelector<HTMLElement>("[data-name='sheet-status-bar']")!);
const nameBox = () => screen.getByRole("textbox", { name: "Name box" });
const asked = (id: string) => server.requests.filter(r => r.path.endsWith(`/tabs/${id}/summary`)).map(r => (r.body as { column: string; rows: unknown }));

async function open(id = "o1") {
  renderWorkbook(server);
  await waitFor(() => expect(canvas(id)).not.toBeNull());
  await pass(100);
}
async function goInto(id: string) {
  fireEvent.pointerDown(canvas(id)!.closest("[data-name='table-object']")!);
  act(() => canvas(id)!.focus());
  await pass(50);
}
/** Stretches the selection of the table down by `rows`. */
async function stretch(id: string, rows: number) {
  for (let i = 0; i < rows; i++) fireEvent.keyDown(canvas(id)!, { key: "ArrowDown", keyCode: 40, shiftKey: true });
  await pass(300);
}
const type = async (text: string) => {
  const u = user();
  await u.click(nameBox());
  await u.keyboard("{Control>}a{/Control}");
  await u.keyboard(text);
};

describe("the status bar in a table", () => {
  it("has the table's rows, its time and the engine's figures of the selected rows; back in the cells it is about the cells", async () => {
    await open();
    expect(bar().queryByRole("button", { name: "Go to row" })).not.toBeInTheDocument();
    await goInto("o1");
    await waitFor(() => expect(bar().getByText("1,000 rows")).toBeInTheDocument());
    expect(bar().getByText(/^Data as of /)).toBeInTheDocument();
    await stretch("o1", 2);
    await waitFor(() => expect(bar().getByText("98765432109876543210.55")).toBeInTheDocument());
    expect(bar().getByText("3")).toBeInTheDocument();
    // Asked of the engine, not added up from the rows on screen.
    expect(asked("o1")).toEqual([expect.objectContaining({ column: "order_id", rows: { from: 0, to: 3 } })]);
    expect(asked("o2")).toEqual([]);
    await type("A1{Enter}");
    await waitFor(() => expect(bar().queryByRole("button", { name: "Go to row" })).not.toBeInTheDocument());
    expect(bar().queryByText(/^Data as of /)).not.toBeInTheDocument();
  });

  it("asks about the column that is seen there, when others are hidden or moved", async () => {
    server.workbook = { ...server.workbook, doc: sheetDoc([{ ...ORDERS, order: ["created", "status", "order_id"], columns: [{ id: "created", width: 90, hidden: true }] }]) };
    await open();
    await goInto("o1");
    await stretch("o1", 1);
    await waitFor(() => expect(asked("o1")).toEqual([expect.objectContaining({ column: "status", rows: { from: 0, to: 2 } })]));
  });

  it("an engine without summaries says so", async () => {
    server.onSummary = () => ({ status: 400, body: { error: "no", code: "unsupported_engine" } });
    await open();
    await goInto("o1");
    await stretch("o1", 1);
    await waitFor(() => expect(bar().getByText("Summaries are available for Trino sources only.")).toBeInTheDocument());
  });

  it("an answer for the table before is dropped", async () => {
    let late = () => {};
    server.delay = (method, path) => (method === "POST" && path.endsWith("/tabs/o1/summary") ? new Promise<void>(resolve => { late = resolve; }) : null);
    server.onSummary = call => ({ status: 200, body: { count: 2, sum: `${call}00.5`, avg: null, min: null, max: null } });
    await open();
    await goInto("o1");
    await stretch("o1", 1);
    expect(asked("o1")).toHaveLength(1);
    await goInto("o2");
    await stretch("o2", 1);
    const shown = () => bar().getByRole("group", { name: "Selection summary" }).textContent;
    await waitFor(() => expect(shown()).toMatch(/Sum\d00\.5/));
    const now = shown();
    late();
    await pass(300);
    expect(shown()).toBe(now);
  });
});

describe("the name box and tables", () => {
  it("typing a table's name goes into it, whatever the case; the box then shows the table, and Escape in the box goes back into it", async () => {
    await open();
    await type("items{Enter}");
    await waitFor(() => expect(inTable()).toBe("o2"));
    expect(nameBox()).toHaveValue("Items");
    await user().click(nameBox());
    expect(nameBox()).toHaveValue("Items");
    await user().keyboard("{Escape}");
    await pass(50);
    expect(inTable()).toBe("o2");
    await type("B2{Enter}");
    await waitFor(() => expect(nameBox()).toHaveValue("B2"));
    expect(inTable()).toBeNull();
  });

  it("the formula bar is not about the cell selected before while the box names a table", async () => {
    const bar = () => document.querySelector<HTMLElement>("[data-name='sheet-formula-bar']")!;
    await open();
    expect(within(bar()).getAllByRole("textbox")).toHaveLength(2);
    await type("orders{Enter}");
    await waitFor(() => expect(within(bar()).getByText("Table cells are read-only.")).toBeInTheDocument());
    expect(within(bar()).getAllByRole("textbox")).toEqual([nameBox()]);
    await type("B1{Enter}");
    await waitFor(() => expect(within(bar()).getAllByRole("textbox")).toHaveLength(2));
  });

  it("a table that is still being read holds the keys, and its grid has them as soon as it is there", async () => {
    let ready = () => {};
    server.delay = (method, path) => (method === "POST" && path.endsWith("/tabs/o2/open") ? new Promise<void>(resolve => { ready = resolve; }) : null);
    await open();
    expect(canvas("o2")).toBeNull();
    await type("items{Enter}");
    await waitFor(() => expect(inTable()).toBe("o2"));
    expect(document.activeElement?.closest("canvas")).toBeNull();
    ready();
    await waitFor(() => expect(canvas("o2")).not.toBeNull());
    await waitFor(() => expect(document.activeElement?.closest("canvas")).toBe(canvas("o2")));
  });

  it("a table on another sheet: that sheet opens first, then the table has the keys", async () => {
    const doc: WorkbookDoc = { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [ORDERS] }, { key: "s2", name: "Stock", kind: "sheet", objects: [ITEMS] }] };
    server.workbook = { ...server.workbook, doc };
    await open();
    await type("Items{Enter}");
    await waitFor(() => expect(canvas("o2")).not.toBeNull());
    await waitFor(() => expect(inTable()).toBe("o2"));
    expect(screen.getByRole("tab", { name: /Stock/ })).toHaveAttribute("aria-selected", "true");
    expect(nameBox()).toHaveValue("Items");
  });

  it("a sheet and the table that fills it share a name: the sheet opens with its rows, and the keys are in them", async () => {
    const filled = migrated(baseDoc()).tabs![0]!;
    const fill = (filled.objects as SheetObject[]).map(o => ({ ...o, id: "t1" }));
    server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s9", tabs: [{ key: "s9", name: "Plan", kind: "sheet", objects: [ITEMS] }, { ...filled, key: "s1", objects: fill }] } };
    await open("o2");
    await type("orders{Enter}");
    await waitFor(() => expect(screen.getByRole("tab", { name: /Orders/ })).toHaveAttribute("aria-selected", "true"));
    await waitFor(() => expect(bar().getByText("1,000 rows")).toBeInTheDocument());
    await waitFor(() => expect(document.activeElement?.closest("canvas")).not.toBeNull());
  });
});

describe("Go to row in a table", () => {
  it("Ctrl+G asks, and the table shows that row in the column it was in, with the keys", async () => {
    await open();
    await goInto("o1");
    fireEvent.keyDown(canvas("o1")!, { key: "ArrowRight", keyCode: 39 });
    await pass(50);
    fireEvent.keyDown(canvas("o1")!, { key: "g", ctrlKey: true });
    const dialog = within(await screen.findByRole("dialog"));
    const row = dialog.getByRole("textbox", { name: "Row number" });
    await user().type(row, "1001{Enter}");
    expect(dialog.getByRole("alert")).toHaveTextContent("Enter a row number from 1 to 1,000.");
    await user().clear(row);
    await user().type(row, "500{Enter}");
    await pass(300);
    await waitFor(() => expect(document.querySelector("[data-name='table-cell-live']")).toHaveTextContent(/Table Orders, status, row 500/));
    await waitFor(() => expect(inTable()).toBe("o1"));
  });
});
