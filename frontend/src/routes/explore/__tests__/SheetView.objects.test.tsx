import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeObjectsServer, SOURCE, sheetDoc, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { FakeSheetsServer } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { CHANGED_ELSEWHERE_TEXT, CONNECTION_LOST_TEXT, INSERT_SQL_FORBIDDEN_TEXT } from "@/components/sheets/grid/sheet/sheetOpsErrors";
import { menuItem } from "./shellMenu";
import { LOCKED, pass, pick, renderWorkbook, type Control, stubLayout, unstubLayout, user } from "./objectsHarness";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

const reason = 'That would overlap the table "Orders" (B3:D9). Move the table or pick another place.';
type User = ReturnType<typeof user>;
const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`);
const dialogNow = () => screen.queryByRole("dialog", { name: "Insert a connected table" });

async function ready() {
  await waitFor(() => expect(document.querySelector("canvas[data-testid='data-grid-canvas']")).not.toBeNull());
}
async function openInsert(u: User) {
  await ready();
  await menuItem(u, "Insert", "Connected table…");
  return screen.findByRole("dialog", { name: "Insert a connected table" });
}
async function fillIn(u: User, dialog: HTMLElement) {
  await pick(u, "Database", "Warehouse");
  await u.type(within(dialog).getByRole("textbox", { name: "Catalog" }), "iceberg");
  await u.type(within(dialog).getByRole("textbox", { name: "Schema" }), "sales");
  await u.type(within(dialog).getByRole("textbox", { name: "Table" }), "orders");
}
/** The form as the person left it. */
const form = (dialog: HTMLElement) => ({
  database: within(dialog).getByRole("combobox", { name: "Database" }).textContent,
  fields: within(dialog).getAllByRole<HTMLInputElement>("textbox").map(i => i.value),
});
const insertButton = (dialog: HTMLElement) => within(dialog).getByRole("button", { name: "Insert" });
const jump = async (u: User, to: string) => {
  const name = screen.getByRole("textbox", { name: "Name box" });
  await u.clear(name);
  await u.type(name, `${to}{Enter}`);
};

describe("Insert > Connected table", () => {
  it("puts one table at the active cell, waits for the answer, then goes into its first data cell; one undo takes it out", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    let release!: () => void;
    renderWorkbook(server);
    await ready();
    await jump(u, "C5");
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    server.delay = (_m, path) => (path.endsWith("/cells") ? new Promise<void>(resolve => { release = resolve; }) : null);
    await u.click(insertButton(dialog));
    await waitFor(() => expect(server.objectOps).toHaveLength(1));
    // The server has not answered: the dialog is there, off, and Escape does not close it.
    await u.keyboard("{Escape}");
    expect(dialogNow()).not.toBeNull();
    expect(within(dialog).getByRole("button", { name: "Inserting…" })).toBeDisabled();
    server.delay = null;
    await act(async () => release());
    await waitFor(() => expect(dialogNow()).toBeNull());
    expect(server.objectOps[0]!.op).toEqual({
      op: "object_insert",
      tab: "s1",
      object: { type: "table", id: "o1", name: "orders", anchor: { r: 4, c: 2 }, size: { rows: 15, cols: 1 }, fill_sheet: false, source: SOURCE },
      auto_cols: true,
    });
    await waitFor(() => expect(box()).toContainElement(document.activeElement as HTMLElement));
    await waitFor(() => expect(document.activeElement?.tagName).toBe("CANVAS"));
    // The first data cell is the selected one.
    await waitFor(() => expect(box()!.querySelector('[role="gridcell"][aria-selected="true"]')).toHaveAttribute("aria-colindex", "1"));
    expect(server.puts).toHaveLength(0);

    fireEvent.keyDown(document.activeElement!, { key: "z", ctrlKey: true });
    await waitFor(() => expect(server.objectOps).toHaveLength(2));
    expect(server.objectOps[1]!.op).toEqual({ op: "object_delete", tab: "s1", id: "o1" });
    await waitFor(() => expect(box()).toBeNull());
    await pass(2000);
    expect(server.puts).toHaveLength(0);
  });

  it("two quick clicks on Insert send one op", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    renderWorkbook(server);
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    const form = insertButton(dialog).closest("form")!;
    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });
    await waitFor(() => expect(dialogNow()).toBeNull());
    await pass(1000);
    expect(server.objectOps).toHaveLength(1);
  });

  it("without a selected cell it goes in at A1; a name that a tab has gets a number", async () => {
    const u = user();
    const server = new FakeObjectsServer({ ...sheetDoc(), tabs: [{ key: "s1", name: "orders", kind: "sheet" }] });
    renderWorkbook(server);
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    expect(within(dialog).getByRole("textbox", { name: "Table name" })).toHaveValue("orders (2)");
    await u.click(insertButton(dialog));
    await waitFor(() => expect(server.objects).toHaveLength(1));
    expect(server.objects[0]).toMatchObject({ name: "orders (2)", anchor: { r: 0, c: 0 } });
  });

  it("on a merged area it goes in at its top-left cell", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    server.sheetSnapshot = { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [{ r0: 2, c0: 1, r1: 3, c1: 3 }] };
    renderWorkbook(server);
    await ready();
    await jump(u, "D4");
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    await u.click(insertButton(dialog));
    await waitFor(() => expect(server.objects).toHaveLength(1));
    expect(server.objects[0]!.anchor).toEqual({ r: 2, c: 1 });
  });

  it.each([
    ["another table is in the way", () => ({ status: 409, body: { error: reason, code: "object_overlap", details: { index: 0, object: "o1", reason } } }), reason],
    ["the source may not be read", () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } }), "You do not have access to iceberg.sales.orders."],
    ["the server fails", () => ({ status: 500, body: { error: "boom" } }), "Something went wrong on the server."],
  ])("refused because %s: said in the dialog, the form stays as it was, nothing is stored, and Insert works after", async (_why, refusal, text) => {
    const u = user();
    const server = new FakeObjectsServer();
    server.onOps = call => (call === 1 ? refusal() : null);
    renderWorkbook(server);
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    const name = within(dialog).getByRole("textbox", { name: "Table name" });
    await u.clear(name);
    await u.type(name, "My orders");
    const before = form(dialog);
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(text);
    expect(form(dialog)).toEqual(before);
    expect(server.objects).toEqual([]);
    // Nothing is left behind for the sheet to say or to send again.
    expect(document.querySelector('[data-name="sheet-ops-banner"]')).toBeNull();
    expect(Object.values({ ...sessionStorage }).join()).not.toContain("object_insert");
    await u.click(insertButton(dialog));
    await waitFor(() => expect(dialogNow()).toBeNull());
    expect(server.objects).toMatchObject([{ name: "My orders" }]);
  });

  it("SQL without the right to run queries: says which permission", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    server.onOps = () => ({ status: 403, body: { error: "forbidden", code: "forbidden" } });
    renderWorkbook(server);
    const dialog = await openInsert(u);
    await u.click(within(dialog).getByRole("tab", { name: "SQL" }));
    await pick(u, "Database", "Warehouse");
    await u.type(within(dialog).getByRole("textbox", { name: "SQL" }), "select 1");
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(INSERT_SQL_FORBIDDEN_TEXT);
    expect(within(dialog).getByRole("textbox", { name: "SQL" })).toHaveValue("select 1");
  });

  it("the answer is lost: said, and Insert again is the same write, so there is one table", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    renderWorkbook(server, { who: "free" });
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    server.loseNextAnswer = true;
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(CONNECTION_LOST_TEXT);
    expect(server.objects).toHaveLength(1);
    await u.click(insertButton(dialog));
    await waitFor(() => expect(dialogNow()).toBeNull());
    expect(server.objectOps[1]).toEqual(server.objectOps[0]);
    expect(server.objectOps[0]!.write).not.toBeNull();
    expect(server.objects).toHaveLength(1);
    await waitFor(() => expect(box()).not.toBeNull());
  });

  it.each(["before the click", "while the op was on its way"])("somebody else took the edit control %s: said in the dialog, the form stays, nothing is stored or kept", async when => {
    const u = user();
    const server = new FakeObjectsServer();
    const control: Control = { who: "free" };
    renderWorkbook(server, control);
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    const before = form(dialog);
    if (when === "before the click") control.who = "lan";
    else server.onOps = () => ({ status: 409, body: { error: "raw", code: "edit_lost", details: { state: LOCKED } } });
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Lan is editing this workbook.");
    expect(form(dialog)).toEqual(before);
    expect(server.objects).toEqual([]);
    expect(server.objectOps).toHaveLength(when === "before the click" ? 0 : 1);
    expect(screen.queryByRole("region", { name: "Unsaved changes" })).toBeNull();
    expect(Object.values({ ...sessionStorage }).join()).not.toContain("object_insert");
  });

  it("the workbook was changed elsewhere: it is read again, the form stays, and the next Insert goes in", async () => {
    const u = user();
    const server = new FakeObjectsServer();
    renderWorkbook(server);
    const dialog = await openInsert(u);
    await fillIn(u, dialog);
    server.rev += 4;
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ id: "o1", anchor: { r: 40, c: 0 } })]) };
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(CHANGED_ELSEWHERE_TEXT);
    await pass(500);
    await u.click(insertButton(dialog));
    await waitFor(() => expect(dialogNow()).toBeNull());
    // Made on the document read again: the other person's table is there and its id is not used twice.
    expect(server.objects.map(o => o.id)).toEqual(["o1", "o2"]);
  });
});

describe("what the menu offers", () => {
  it("a workbook of schema 1 keeps Data table…, which adds a data tab with a save", async () => {
    const u = user();
    const server = new FakeSheetsServer();
    renderWorkbook(server);
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "Insert", "Data table…");
    const dialog = await screen.findByRole("dialog", { name: "New data tab" });
    await fillIn(u, dialog);
    await u.click(within(dialog).getByRole("button", { name: "Add tab" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    await pass(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.doc.tabs!.at(-1)).toMatchObject({ kind: "data", name: "orders (2)", source: SOURCE });
    expect(server.sheetOps).toHaveLength(0);
  });

  it("on a filled sheet the table goes on a new sheet, and the menu says why; giving up leaves no empty sheet", async () => {
    const u = user();
    const server = new FakeObjectsServer(sheetDoc([table({ fill_sheet: true })]));
    renderWorkbook(server);
    await screen.findByRole("tab", { name: "Plan" });
    await u.click(screen.getByRole("menuitem", { name: "Insert" }));
    expect(await screen.findByRole("menuitem", { name: "Connected table on a new sheet…" })).toHaveAccessibleDescription("“Orders” fills this sheet");
    await u.click(screen.getByRole("menuitem", { name: "Connected table on a new sheet…" }));
    const dialog = await screen.findByRole("dialog", { name: "Insert a connected table" });
    expect(dialog).toHaveTextContent("“Orders” fills this sheet, so the table goes on a new sheet.");
    await fillIn(u, dialog);
    server.onOps = call => (call === 1 ? { status: 409, body: { error: reason, code: "object_overlap", details: { index: 0, object: null, reason } } } : null);
    await u.click(insertButton(dialog));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(reason);
    expect(server.workbook.doc.tabs).toHaveLength(2);
    await u.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await pass(1600);
    await waitFor(() => expect(server.workbook.doc.tabs).toHaveLength(1));
    expect(screen.getByRole("tab", { name: "Plan" })).toHaveAttribute("aria-selected", "true");
  });

  it("on a filled sheet, a second try after a refusal uses the sheet the first one added", async () => {
    const u = user();
    const server = new FakeObjectsServer(sheetDoc([table({ fill_sheet: true })]));
    server.onOps = call => (call === 1 ? { status: 500, body: { error: "boom" } } : null);
    renderWorkbook(server);
    await screen.findByRole("tab", { name: "Plan" });
    await menuItem(u, "Insert", "Connected table on a new sheet…");
    const dialog = await screen.findByRole("dialog", { name: "Insert a connected table" });
    await fillIn(u, dialog);
    await u.click(insertButton(dialog));
    await within(dialog).findByRole("alert");
    await u.click(insertButton(dialog));
    await waitFor(() => expect(dialogNow()).toBeNull());
    expect(server.workbook.doc.tabs).toHaveLength(2);
    expect(server.workbook.doc.tabs![1]!.objects).toMatchObject([{ name: "orders (2)", anchor: { r: 0, c: 0 } }]);
  });
});
