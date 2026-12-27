import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pass, pick, renderWorkbook, stubLayout, unstubLayout, user, type Control } from "@/routes/explore/__tests__/objectsHarness";
import { menuItem, openColumnsPanel } from "@/routes/explore/__tests__/shellMenu";
import type { SheetObject } from "@/api/generated/model";
import { FakeObjectsServer, SOURCE, migrated, table } from "../../grid/__tests__/fakeObjectsServer";
import { baseDoc } from "../../grid/__tests__/fakeSheetsServer";
import { CHANGED_ELSEWHERE_TEXT, CONNECTION_LOST_TEXT, DOC_TOO_LARGE_TEXT } from "../../grid/sheet/sheetOpsErrors";

/** A sheet that one table fills, on the workbook screen: what it does as an object. That it works as a data tab is SheetView.schema2.test.tsx. */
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
  server = new FakeObjectsServer(migrated(baseDoc()));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

type User = ReturnType<typeof user>;
const now = (id = "t1") => server.objects.find(o => o.id === id) as Extract<SheetObject, { type: "table" }>;
const ready = () => waitFor(() => expect(document.querySelector("canvas[data-testid='data-grid-canvas']")).not.toBeNull());
async function open(control?: Control) {
  renderWorkbook(server, control);
  await ready();
}
async function hide(u: User, column: string) {
  await openColumnsPanel(u);
  const options = await screen.findByRole("button", { name: `Options for ${column}` });
  if (options.getAttribute("aria-expanded") !== "true") await u.click(options);
  await u.click(screen.getByRole("button", { name: "Hide column" }));
}
const notice = () => document.querySelector('[data-name="tab-notice"]');

describe("a sheet that one table fills", () => {
  it("reads its rows by the table's id, never by the sheet's key, and says it is a data tab", async () => {
    await open();
    await waitFor(() => expect(server.windows.length).toBeGreaterThan(0));
    expect(server.openedTabs).toEqual(["t1"]);
    expect(screen.getByRole("tab", { name: "Orders" })).toHaveAccessibleDescription(/data tab/i);
  });

  it("a change is one op on the sheet, not a save of the document; it shows at once and Undo takes it back", async () => {
    const u = user();
    await open();
    let release!: () => void;
    server.delay = (_m, path) => (path.endsWith("/cells") ? new Promise<void>(resolve => { release = resolve; }) : null);
    await hide(u, "status");
    await waitFor(() => expect(server.objectOps).toHaveLength(1));
    expect(screen.getByRole("button", { name: "Show column" })).toBeInTheDocument();
    server.delay = null;
    await act(async () => release());
    expect(server.sheetOps[0]).toMatchObject({ tab: "s1", ifMatch: "3" });
    expect(server.objectOps[0]!.op).toEqual({ op: "object_update", tab: "s1", object: { ...now(), columns: [{ id: "status", hidden: true, width: 140 }] } });
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(server.objectOps).toHaveLength(2));
    await waitFor(() => expect(screen.getByRole("button", { name: "Hide column" })).toBeInTheDocument());
    await pass(2000);
    expect(server.puts).toHaveLength(0);
  });

  it("two changes, the second before the first is answered, both stay", async () => {
    const u = user();
    await open();
    const held: (() => void)[] = [];
    server.delay = (_m, path) => (path.endsWith("/cells") ? new Promise<void>(resolve => held.push(resolve)) : null);
    await hide(u, "status");
    await hide(u, "paid");
    await waitFor(() => expect(held).toHaveLength(1));
    server.delay = null;
    await act(async () => held[0]!());
    await waitFor(() => expect(server.objectOps).toHaveLength(2));
    await waitFor(() => expect(now().columns!.filter(c => c.hidden).map(c => c.id)).toEqual(["status", "paid"]));
  });

  it("while somebody else has the edit control a change is not made, and it is said who", async () => {
    const u = user();
    const control: Control = { who: "free" };
    await open(control);
    await openColumnsPanel(u);
    await u.click(await screen.findByRole("button", { name: "Options for status" }));
    control.who = "lan";
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await waitFor(() => expect(notice()).toHaveTextContent("Lan is editing this workbook."));
    expect(server.objectOps).toHaveLength(0);
  });
});

describe("what a filled sheet does otherwise than a data tab of schema 1", () => {
  it.each([
    ["the workbook changed elsewhere", () => ({ status: 409, body: { error: "changed", code: "version_conflict", details: { current_version: 3 } } }), CHANGED_ELSEWHERE_TEXT],
    ["the workbook is too large", () => ({ status: 413, body: { error: "too big", code: "payload_too_large" } }), DOC_TOO_LARGE_TEXT],
    ["the server refuses a formula", () => ({ status: 400, body: { error: "The formula calls a function that does not exist.", code: "invalid_input", details: { field: "tabs[0].objects[0].calculated[0].formula" } } }), "The formula calls a function that does not exist."],
  ])("%s: the change is not kept as unsaved, it is taken back and said", async (_why, refusal, text) => {
    const u = user();
    await open();
    server.onOps = call => (call === 1 ? refusal() : null);
    await hide(u, "status");
    await waitFor(() => expect(notice()).toHaveTextContent(text));
    await waitFor(() => expect(screen.getByRole("button", { name: "Hide column" })).toBeInTheDocument());
    // It can be made again.
    await pass(500);
    await u.click(screen.getByRole("button", { name: "Hide column" }));
    await waitFor(() => expect(now().columns?.[0]).toMatchObject({ id: "status", hidden: true }));
    expect(notice()).toBeNull();
  });

  it("the connection is lost: said, not retried on its own", async () => {
    const u = user();
    await open();
    server.loseNextAnswer = true;
    await hide(u, "status");
    await waitFor(() => expect(notice()).toHaveTextContent(CONNECTION_LOST_TEXT));
    await pass(20_000);
    expect(server.objectOps).toHaveLength(1);
  });

  it("a pivot of it goes on a new sheet, as it has no cell to select; a chart cannot be made yet, and the menu says so", async () => {
    const u = user();
    await open();
    await u.click(screen.getByRole("menuitem", { name: "Insert" }));
    expect(await screen.findByRole("menuitem", { name: "Chart" })).toHaveAccessibleDescription("Charts cannot be added to this workbook yet.");
    await u.click(screen.getByRole("menuitem", { name: "Pivot table" }));
    const box = within(await screen.findByRole("dialog", { name: "Insert a pivot table" }));
    expect(box.getByRole("radio", { name: "New sheet" })).toBeChecked();
    expect(box.getByRole("radio", { name: /^Selected cell/ })).toBeDisabled();
    expect(box.getByRole("radio", { name: /^Selected cell/ })).toHaveAccessibleDescription("“Orders” fills this sheet.");
  });
});

describe("New data tab, Duplicate and Rename on a workbook of schema 2", () => {
  async function newTab(u: User) {
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New data tab…" }));
    const dialog = await screen.findByRole("dialog", { name: "New data tab" });
    await pick(u, "Database", "Warehouse");
    for (const [field, text] of [["Catalog", "iceberg"], ["Schema", "sales"], ["Table", "items"]] as const) await u.type(within(dialog).getByRole("textbox", { name: field }), text);
    return dialog;
  }

  it("a new data tab is a sheet with a table that fills it, as wide as its source, under one name", async () => {
    const u = user();
    await open();
    const dialog = await newTab(u);
    await u.click(within(dialog).getByRole("button", { name: "Add tab" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(server.objectOps[0]!.op).toMatchObject({ op: "object_insert", auto_cols: true, object: { name: "items", fill_sheet: true, anchor: { r: 0, c: 0 }, source: { ...SOURCE, table: "items" } } });
    expect(server.workbook.doc.tabs!.map(t => t.name)).toEqual(["Orders", "items"]);
    expect(await screen.findByRole("tab", { name: "items" })).toHaveAttribute("aria-selected", "true");
    await waitFor(() => expect(server.openedTabs.at(-1)).toBe("o1"));
  });

  it("refused: said in the dialog, tried again on the same sheet, and Cancel leaves none", async () => {
    const u = user();
    await open();
    server.onOps = () => ({ status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.items" } });
    const dialog = await newTab(u);
    const add = within(dialog).getByRole("button", { name: "Add tab" });
    await u.click(add);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("You do not have access to iceberg.sales.items");
    await u.click(add);
    await waitFor(() => expect(server.objectOps).toHaveLength(2));
    await within(dialog).findByRole("alert");
    expect(server.workbook.doc.tabs).toHaveLength(2);
    await u.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await pass(1600);
    await waitFor(() => expect(server.workbook.doc.tabs).toHaveLength(1));
  });

  it("a duplicate reads by an id of its own, once it is saved", async () => {
    const u = user();
    await open();
    fireEvent.contextMenu(screen.getByRole("tab", { name: "Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    await pass(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(now("o1")).toMatchObject({ name: "Orders (2)", fill_sheet: true });
    await waitFor(() => expect(server.openedTabs.at(-1)).toBe("o1"));
    // Not asked for before the server had it.
    expect(server.requests.findIndex(r => r.path.includes("/tabs/o1/open"))).toBeGreaterThan(server.requests.findIndex(r => r.method === "PUT"));
  });

  it("renaming the tab renames its table too, so Orders[Amount] follows as it did", async () => {
    const u = user();
    await open();
    await u.dblClick(screen.getByRole("tab", { name: "Orders" }));
    const box = await screen.findByRole("textbox", { name: "Tab name" });
    await u.clear(box);
    await u.type(box, "Sales{Enter}");
    await pass(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(now().name).toBe("Sales");
    expect(server.workbook.doc.tabs![0]!.name).toBe("Sales");
  });
});

describe("Show as a table in the sheet, and Fill the sheet", () => {
  const box = () => document.querySelector<HTMLElement>('[data-object-id="t1"]');
  const asTable = async (u: User) => {
    await menuItem(u, "Data", "Show as a table in the sheet");
    await waitFor(() => expect(box()).not.toBeNull());
  };

  it("to a table: one op that keeps the 15 rows and shows every column; one undo fills the sheet again", async () => {
    const u = user();
    await open();
    await asTable(u);
    expect(server.objectOps).toHaveLength(1);
    expect(server.objectOps[0]!.op).toEqual({ op: "object_update", tab: "s1", object: { ...now(), fill_sheet: false, size: { rows: 15, cols: 5 } } });
    await waitFor(() => expect(box()).toContainElement(document.activeElement as HTMLElement));
    await u.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(box()).toBeNull());
    expect(now().fill_sheet).toBe(true);
    await ready();
    expect(server.puts).toHaveLength(0);
  });

  it("back to the whole sheet from the table's own menu; refused while something else is on the sheet, in the server's words", async () => {
    const u = user();
    await open();
    await asTable(u);
    const reason = "The sheet has other cells or objects, so the table cannot fill it.";
    server.onOps = call => (call === 2 ? { status: 409, body: { error: reason, code: "object_overlap", details: { index: 0, object: null, reason } } } : null);
    const fill = async () => {
      await u.click(within(box()!).getByRole("button", { name: "Actions for Orders" }));
      await u.click(await screen.findByRole("menuitem", { name: "Fill the sheet" }));
    };
    await fill();
    await waitFor(() => expect(notice()).toHaveTextContent(reason));
    expect(box()).not.toBeNull();
    await fill();
    await waitFor(() => expect(box()).toBeNull());
    expect(now()).toMatchObject({ fill_sheet: true, size: { rows: 15, cols: 5 } });
    expect(notice()).toBeNull();
  });

  it("a reader sees neither", async () => {
    const u = user();
    h.perms = new Set(["sheet:read"]);
    server = new FakeObjectsServer({ schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [table()] }] });
    await open();
    await waitFor(() => expect(document.querySelector('[data-object-id="o1"]')).not.toBeNull());
    expect(screen.queryByRole("button", { name: /Actions for/ })).toBeNull();
    await u.click(screen.getByRole("menuitem", { name: "Data" }));
    expect(await screen.findByRole("menuitem", { name: "Refresh" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Show as a table in the sheet" })).toBeNull();
  });
});
