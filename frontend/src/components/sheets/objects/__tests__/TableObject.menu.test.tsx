import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pass, renderWorkbook, stubLayout, unstubLayout, user, type Control } from "@/routes/explore/__tests__/objectsHarness";
import type { SheetObject } from "@/api/generated/model";
import { FakeObjectsServer, sheetDoc, table } from "../../grid/__tests__/fakeObjectsServer";

/** The header menus and the filter chips of the tables on a sheet, on the workbook screen. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeObjectsServer;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new FakeObjectsServer(sheetDoc([table({ size: { rows: 4, cols: 5 } }), table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 }, size: { rows: 4, cols: 5 } })]));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`)!;
const canvas = (id = "o1") => box(id).querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']")!;
const now = (id = "o1") => server.objects.find(o => o.id === id) as Extract<SheetObject, { type: "table" }>;
const opens = (id: string) => server.openedTabs.filter(t => t === id).length;
/** The first cell a table shows, as its grid tells screen readers. */
const first = (id = "o1") => box(id).querySelector('[role="gridcell"][aria-colindex="1"]')?.textContent;

async function open(control?: Control) {
  renderWorkbook(server, control);
  await waitFor(() => expect(canvas("o1")).not.toBeNull());
  await waitFor(() => expect(canvas("o2")).not.toBeNull());
  await pass(100);
}
/** Goes into the table and opens the menu of the column its selection is in, `right` columns from the first. */
async function openMenu(id = "o1", right = 0) {
  fireEvent.pointerDown(box(id).querySelector("[data-name='table-object']")!);
  act(() => canvas(id).focus());
  await pass(50);
  for (let i = 0; i < right; i++) fireEvent.keyDown(canvas(id), { key: "ArrowRight", keyCode: 39 });
  await pass(50);
  fireEvent.keyDown(canvas(id), { key: "F10", shiftKey: true });
  return screen.findByRole("menu");
}

describe("the menu of a table's column", () => {
  it("opens from the selected cell with the keyboard; a sort picked with arrows is one op, the table opens anew at its first row, and the focus is back in it", async () => {
    const u = user();
    await open();
    expect(await openMenu()).toHaveAccessibleName("Column order_id");
    await u.keyboard("{ArrowDown}{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Sort Z → A" })).toHaveFocus();
    const before = now();
    await u.keyboard("{Enter}");
    await waitFor(() => expect(server.objectOps).toHaveLength(1));
    expect(server.objectOps[0]!.op).toEqual({ op: "object_update", tab: "s1", object: { ...before, sort: [{ column: "order_id", dir: "desc" }] } });
    await waitFor(() => expect(opens("o1")).toBe(2));
    // Rows run backwards now: 999 is the first.
    await waitFor(() => expect(first()).toBe("9991"));
    expect(canvas()).toContainElement(document.activeElement as HTMLElement);
    // From the cell inside the canvas that screen readers follow, the key works too.
    fireEvent.keyDown(document.activeElement!, { key: "ContextMenu" });
    expect(await screen.findByRole("menu")).toHaveAccessibleName("Column order_id");
    // The menu had the focus, and the table is still what is selected.
    await u.keyboard("{Escape}");
    await pass(100);
    expect(box().querySelector('[role="gridcell"][aria-selected="true"]')).not.toBeNull();
    expect(server.puts).toHaveLength(0);
  });

  it("sorting one table does not disturb the other: nothing of it is changed, opened or read again", async () => {
    const u = user();
    await open();
    const other = now("o2");
    const reads = () => server.requests.filter(r => r.path.includes("/tabs/o2/")).length;
    const asked = reads();
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Sort Z → A" }));
    await waitFor(() => expect(first()).toBe("9991"));
    expect(now("o2")).toBe(other);
    expect(reads()).toBe(asked);
    expect(first("o2")).toMatch(/^1234/);
  });

  it("rename and format do not open the table again", async () => {
    const u = user();
    await open();
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Rename…" }));
    await u.type(await screen.findByRole("textbox", { name: "Column name" }), "Order no.{Enter}");
    await waitFor(() => expect(now().columns).toMatchObject([{ id: "order_id", label: "Order no." }]));
    await pass(300);
    expect(await openMenu()).toHaveAccessibleName("Column Order no.");
    await u.click(screen.getByRole("menuitem", { name: "Freeze up to this column" }));
    await waitFor(() => expect(now().frozen).toEqual({ columns: 1 }));
    await pass(300);
    expect(opens("o1")).toBe(1);
  });

  it("two actions, the second before the first is answered, build on each other", async () => {
    const u = user();
    await open();
    const held: (() => void)[] = [];
    server.delay = (_m, path) => (path.endsWith("/cells") ? new Promise<void>(resolve => held.push(resolve)) : null);
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Sort Z → A" }));
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Freeze up to this column" }));
    await waitFor(() => expect(held).toHaveLength(1));
    server.delay = null;
    await act(async () => held[0]!());
    await waitFor(() => expect(server.objectOps).toHaveLength(2));
    await waitFor(() => expect(now()).toMatchObject({ sort: [{ column: "order_id", dir: "desc" }], frozen: { columns: 1 } }));
  });

  it("a menu opened right after a sort stays open: the focus the first one gives back does not close it", async () => {
    await open();
    await openMenu();
    // A busy page hears the next press before its own timers: nothing passes between the pick and the second menu.
    fireEvent.click(screen.getByRole("menuitem", { name: "Sort Z → A" }));
    fireEvent.keyDown(canvas(), { key: "F10", shiftKey: true });
    expect(await screen.findByRole("menu")).toHaveAccessibleName("Column order_id");
    await waitFor(() => expect(first()).toBe("9991"));
    await pass(500);
    expect(screen.getByRole("menu")).toContainElement(document.activeElement as HTMLElement);
  });

  it("a sort the source cannot do is taken back and explained in the menu, for this column of this table only", async () => {
    const u = user();
    server.onOpen = () => (now().sort?.[0]?.column === "order_id" ? { status: 400, body: { error: "cannot order", code: "invalid_input", details: { field: "sort[0].column" } } } : null);
    await open();
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Sort A → Z" }));
    const menu = await screen.findByRole("menu");
    expect(await within(menu).findByRole("alert")).toHaveTextContent("“order_id” can't be sorted: its type has no order. The sort was undone.");
    await waitFor(() => expect(now().sort).toEqual([]));
    for (const name of ["Sort A → Z", "Sort Z → A"]) expect(within(menu).getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    await u.keyboard("{Escape}");
    await pass(500);
    expect(server.objectOps).toHaveLength(2);
    await openMenu("o2");
    expect(screen.getByRole("menuitem", { name: "Sort A → Z" })).not.toHaveAttribute("aria-disabled");
  });

  it.each([["another column", 1], ["the same column", 0]])("a sort refused while a filter for %s is being typed leaves the dialog and its text", async (_what, right) => {
    const u = user();
    const held: (() => void)[] = [];
    server.onOpen = () => (now().sort?.[0]?.column === "order_id" ? { status: 400, body: { error: "cannot order", code: "invalid_input", details: { field: "sort[0].column" } } } : null);
    await open();
    server.delay = (_m, path) => (path.endsWith("/tabs/o1/open") ? new Promise<void>(resolve => held.push(resolve)) : null);
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Sort A → Z" }));
    await waitFor(() => expect(held).toHaveLength(1));
    await openMenu("o1", right);
    await u.click(screen.getByRole("menuitem", { name: "Filter…" }));
    const field = await screen.findByRole("textbox", { name: "Filter value" });
    await u.type(field, "99");
    server.delay = null;
    await act(async () => held[0]!());
    await waitFor(() => expect(now().sort).toEqual([]));
    await pass(300);
    expect(field).toBeInTheDocument();
    expect(field).toHaveValue("99");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await screen.findByText(/can't be sorted/)).toBeInTheDocument();
  });

  it("somebody else has the edit control: nothing is changed, and it is said who", async () => {
    const u = user();
    const control: Control = { who: "free" };
    await open(control);
    await openMenu();
    control.who = "lan";
    await u.click(screen.getByRole("menuitem", { name: "Sort A → Z" }));
    expect(await screen.findByText("Lan is editing this workbook.", { selector: '[data-name="tab-notice"]' })).toBeInTheDocument();
    expect(server.objectOps).toHaveLength(0);
    expect(opens("o1")).toBe(1);
  });

  it("a reader has no menu", async () => {
    h.perms = new Set(["sheet:read"]);
    await open();
    fireEvent.pointerDown(box().querySelector("[data-name='table-object']")!);
    act(() => canvas().focus());
    fireEvent.keyDown(canvas(), { key: "F10", shiftKey: true });
    await pass(200);
    expect(screen.queryByRole("menu")).toBeNull();
  });
});

describe("the filters of a table", () => {
  const FILTERS = [
    { column: "day", op: "gt" as const, values: ["2026-01-01"] },
    { column: "paid", op: "eq" as const, values: ["true"] },
    { column: "status", op: "contains" as const, values: ["a"] },
  ];

  it("a filter from the menu is a chip in the caption, and its table opens anew; taking the chip off is one op", async () => {
    const u = user();
    await open();
    await openMenu();
    await u.click(screen.getByRole("menuitem", { name: "Filter…" }));
    await u.type(await screen.findByRole("textbox", { name: "Filter value" }), "5{Enter}");
    await waitFor(() => expect(now().filters).toEqual([{ column: "order_id", op: "eq", values: ["5"] }]));
    expect(await within(box()).findByText("order_id is 5")).toBeInTheDocument();
    await waitFor(() => expect(opens("o1")).toBe(2));
    expect(within(box("o2")).queryByRole("list", { name: "Filters" })).toBeNull();
    await u.click(within(box()).getByRole("button", { name: "Remove filter on order_id" }));
    await waitFor(() => expect(now().filters).toEqual([]));
    await waitFor(() => expect(within(box()).queryByText("order_id is 5")).toBeNull());
    expect(server.objectOps).toHaveLength(2);
  });

  it("what does not fit is behind +1, which lists them all, one on a hidden column too, and takes one off", async () => {
    const u = user();
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ size: { rows: 4, cols: 5 }, filters: FILTERS, columns: [{ id: "day", width: 90, label: "Day", hidden: true }] }), table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 } })]) };
    await open();
    expect(within(box()).getAllByRole("listitem").map(i => i.textContent)).toEqual(["Day is greater than 2026-01-01", "paid is true"]);
    await u.click(within(box()).getByRole("button", { name: "All 3 filters" }));
    const list = await screen.findByRole("dialog");
    expect(within(list).getAllByRole("listitem").map(i => i.textContent)).toEqual(["Day is greater than 2026-01-01", "paid is true", "status contains a"]);
    await u.click(within(list).getByRole("button", { name: "Remove filter on paid" }));
    await waitFor(() => expect(now().filters!.map(f => f.column)).toEqual(["day", "status"]));
  });

  it("a reader sees the filters and cannot take one off", async () => {
    h.perms = new Set(["sheet:read"]);
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ size: { rows: 4, cols: 5 }, filters: [FILTERS[1]!] }), table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 } })]) };
    await open();
    expect(within(box()).getByText("paid is true")).toBeInTheDocument();
    expect(within(box()).queryByRole("button", { name: /Remove filter/ })).toBeNull();
  });
});
