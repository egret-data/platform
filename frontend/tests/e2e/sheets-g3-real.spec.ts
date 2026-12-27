import { expect, test, type Page } from "@playwright/test";
import { ADMIN, Api, WS, loginAs, type Json } from "./sheetsS2Real";

/**
 * Tables on a sheet against a REAL server and engine (G3 F7, F6, F9, F11, F12). Opt-in: EGRET_E2E_SHEETS_G3_REAL=1 with Vite proxying to a
 * server run with `EGRET_SHEETS__DOC_SCHEMA=2` whose database is migrated and has an admin, and a Trino with the `tpch` catalog it
 * can reach without a password (`http-server.process-forwarded=true` in its config) at EGRET_E2E_TRINO_PORT on 127.0.0.1 (`docker run trinodb/trino` has it as it is). The numbers are
 * those of `tpch.tiny.orders`: 15,000 rows, order keys 1 to 60000. The connection and the workbooks are made here and removed.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_REAL === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const box = (page: Page, id = "o1") => page.locator(`[data-object-id="${id}"]`);
const firstColumn = (page: Page, id = "o1") => box(page, id).locator('canvas [role="gridcell"][aria-colindex="1"]').allTextContents();
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g3-real-${name}.png` });
};

test.describe.configure({ mode: "default" });
test.describe("Sheets G3: a connected table on a sheet (real server, schema 2)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_REAL=1");
  test.setTimeout(60_000);

  let api: Api;
  let db: string;
  /** Of this worker: others make and remove theirs meanwhile. */
  const connection = `g3-tpch-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  const made: string[] = [];
  test.beforeAll(async () => {
    api = await Api.login("admin", ADMIN);
    const created = await api.call("POST", `/api/ws/${WS}/databases`, { name: connection, engine: "trino", host: "127.0.0.1", port: Number(process.env.EGRET_E2E_TRINO_PORT ?? 8080), options: { user: "egret" } });
    expect(created.status, JSON.stringify(created.body)).toBe(200);
    db = created.body.id;
  });
  test.afterAll(async () => {
    for (const id of made) await api.trash(id).catch(() => {});
    if (db !== undefined) await api.call("DELETE", `/api/ws/${WS}/databases/${db}`).catch(() => {});
    await api?.dispose();
  });
  const source = (table = "orders") => ({ type: "table", database_id: db, catalog: "tpch", schema: "tiny", table });
  const objects = async (id: string): Promise<Json[]> => (await api.workbook(id)).doc.tabs.flatMap((t: Json) => t.objects ?? []);
  async function open(page: Page, tabs: Json[]): Promise<string> {
    const id = await api.createWorkbook("g3", { schema: 1, active_tab: tabs[0].key, tabs });
    made.push(id);
    await loginAs(page, ADMIN);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator("canvas[data-testid='data-grid-canvas']").first()).toBeVisible({ timeout: 30_000 });
    return id;
  }
  async function insert(page: Page, at: string, table = "orders", schema = "tiny") {
    const name = page.getByRole("textbox", { name: "Name box" });
    await name.fill(at);
    await name.press("Enter");
    await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
    await page.getByRole("menuitem", { name: "Connected table…" }).click();
    const dialog = page.getByRole("dialog", { name: "Insert a connected table" });
    await dialog.getByRole("combobox", { name: "Database" }).click();
    await page.getByRole("option", { name: connection, exact: true }).click();
    await dialog.getByRole("textbox", { name: "Catalog" }).fill("tpch");
    await dialog.getByRole("textbox", { name: "Schema" }).fill(schema);
    await dialog.getByRole("textbox", { name: "Table", exact: true }).fill(table);
    await dialog.getByRole("button", { name: "Insert", exact: true }).click();
    return dialog;
  }
  async function columnMenu(page: Page, id = "o1") {
    // A jump may be bringing the table back: its place is measured once it is seen.
    await expect(box(page, id).locator('[data-name="table-caption"] > span').first()).toBeInViewport({ ratio: 1 });
    const b = (await box(page, id).boundingBox())!;
    await page.mouse.click(b.x + 40, b.y + 31, { button: "right" });
    return page.getByRole("menu", { name: /^Column / });
  }

  test("insert, sort, filter, undo each, on one sheet with a second table left alone", async ({ page }) => {
    const id = await open(page, [{ key: "s1", name: "Plan", kind: "sheet" }]);
    expect((await api.workbook(id)).doc.schema).toBe(2);

    await expect(await insert(page, "B3")).toBeHidden({ timeout: 30_000 });
    await expect(box(page)).toContainText("15,000 rows", { timeout: 30_000 });
    // Without a sort the engine gives the rows in an order of its own.
    await expect.poll(async () => (await firstColumn(page)).some((t) => /^\d+$/.test(t))).toBe(true);
    // Nine columns: the server measured the source; the client sent one.
    expect((await objects(id))[0]).toMatchObject({ name: "orders", anchor: { r: 2, c: 1 }, size: { rows: 15, cols: 9 } });
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null)).toBe("o1");
    await shot(page, "inserted");

    // In the way of the first: refused in the server's words, the form stays.
    const refused = await insert(page, "B10", "nation");
    await expect(refused.getByRole("alert")).toContainText('That would overlap the table "orders"');
    await expect(refused.getByRole("textbox", { name: "Table", exact: true })).toHaveValue("nation");
    await shot(page, "refused");
    await refused.getByRole("button", { name: "Cancel" }).click();
    await expect(await insert(page, "B25", "nation")).toBeHidden({ timeout: 30_000 });
    await expect(box(page, "o2")).toContainText("25 rows", { timeout: 30_000 });

    const name = page.getByRole("textbox", { name: "Name box" });
    await name.fill("A1");
    await name.press("Enter");
    await (await columnMenu(page)).getByRole("menuitem", { name: "Sort Z → A" }).click();
    await expect.poll(() => firstColumn(page), { timeout: 30_000 }).toContain("60000");
    await (await columnMenu(page)).getByRole("menuitem", { name: "Filter…" }).click();
    await page.getByRole("combobox", { name: "Filter operator" }).click();
    await page.getByRole("option", { name: "is less than" }).click();
    await page.getByRole("textbox", { name: "Filter value" }).fill("8");
    await page.keyboard.press("Enter");
    await expect(box(page)).toContainText("7 rows", { timeout: 30_000 });
    await expect.poll(() => firstColumn(page)).toContain("7");
    await expect(box(page)).toContainText("orderkey is less than 8");
    // Seen without scrolling, on a table wider than the screen.
    await expect(box(page).getByText("orderkey is less than 8")).toBeInViewport({ ratio: 1 });
    await shot(page, "sorted-filtered");
    const [orders, nation] = await objects(id);
    expect(orders).toMatchObject({ sort: [{ column: "orderkey", dir: "desc" }], filters: [{ column: "orderkey", op: "lt", values: ["8"] }], size: { cols: 9 } });
    expect(nation).not.toHaveProperty("sort.0");

    await page.getByRole("button", { name: "Undo", exact: true }).click();
    await expect(box(page)).toContainText("15,000 rows", { timeout: 30_000 });
    await page.getByRole("button", { name: "Undo", exact: true }).click();
    await expect.poll(async () => (await objects(id))[0].sort ?? []).toEqual([]);
    await expect.poll(async () => (await firstColumn(page)).includes("60000"), { timeout: 30_000 }).toBe(false);
    for (const left of [1, 0]) {
      await page.getByRole("button", { name: "Undo", exact: true }).click();
      await expect.poll(async () => (await objects(id)).length).toBe(left);
    }
    await expect(page.locator("[data-object-id]")).toHaveCount(0);
  });

  test("a source that is not there: said in the dialog, nothing stored", async ({ page }) => {
    const id = await open(page, [{ key: "s1", name: "Plan", kind: "sheet" }]);
    const dialog = await insert(page, "A1", "no_such_table");
    await expect(dialog.getByRole("alert")).toBeVisible({ timeout: 30_000 });
    await shot(page, "no-source");
    expect(await objects(id)).toEqual([]);
    await expect(dialog.getByRole("textbox", { name: "Table", exact: true })).toHaveValue("no_such_table");
  });

  test("a data tab of schema 1 comes back as a filled sheet: sorted, shown as a table, filled again, renamed, and a new data tab beside it", async ({ page }) => {
    const id = await open(page, [{ key: "t1", name: "Orders", kind: "data", source: source() }]);
    expect((await objects(id))[0]).toMatchObject({ id: "t1", fill_sheet: true });
    await expect(page.getByText("15,000 rows").first()).toBeVisible({ timeout: 30_000 });
    const grid = page.locator("canvas[data-testid='data-grid-canvas']").first();
    const at = (await grid.boundingBox())!;
    await page.mouse.click(at.x + 90, at.y + 60);
    await page.keyboard.press("Shift+F10");
    await page.getByRole("menuitem", { name: "Sort Z → A" }).click();
    await expect.poll(() => grid.locator('[role="gridcell"][aria-colindex="2"], [role="gridcell"][aria-colindex="1"]').allTextContents(), { timeout: 30_000 }).toContain("60000");
    await shot(page, "filled");

    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await page.getByRole("menuitem", { name: "Show as a table in the sheet" }).click();
    await expect(box(page, "t1")).toContainText("15,000 rows", { timeout: 30_000 });
    expect((await objects(id))[0]).toMatchObject({ fill_sheet: false, size: { rows: 15, cols: 9 }, sort: [{ column: "orderkey", dir: "desc" }] });
    await shot(page, "as-table");
    // Nine columns are wider than the screen, and the menu's button is at their end: a right click on the caption opens it too.
    await box(page, "t1").locator('[data-name="table-caption"]').click({ button: "right", position: { x: 40, y: 10 } });
    await page.getByRole("menuitem", { name: "Fill the sheet" }).click();
    await expect(box(page, "t1")).toHaveCount(0);
    expect((await objects(id))[0].fill_sheet).toBe(true);

    await page.getByRole("tab", { name: "Orders" }).dblclick();
    await page.getByRole("textbox", { name: "Tab name" }).fill("Sales");
    await page.keyboard.press("Enter");
    await expect.poll(async () => { const { doc } = await api.workbook(id); return [doc.tabs[0].name, doc.tabs[0].objects[0].name]; }).toEqual(["Sales", "Sales"]);

    await page.getByRole("button", { name: "Add sheet" }).click();
    await page.getByRole("menuitem", { name: "New data tab…" }).click();
    const dialog = page.getByRole("dialog", { name: "New data tab" });
    await dialog.getByRole("combobox", { name: "Database" }).click();
    await page.getByRole("option", { name: connection, exact: true }).click();
    for (const [field, text] of [["Catalog", "tpch"], ["Schema", "tiny"], ["Table", "region"]] as const) await dialog.getByRole("textbox", { name: field, exact: true }).fill(text);
    await dialog.getByRole("button", { name: "Add tab" }).click();
    await expect(dialog).toBeHidden({ timeout: 30_000 });
    await expect(page.getByText("5 rows").first()).toBeVisible({ timeout: 30_000 });
    expect((await objects(id))[1]).toMatchObject({ name: "region", fill_sheet: true, size: { cols: 3 } });
  });

  test("the side pane: renamed with its formula, the workbook's refresh set and run, a source that loses a column, and the name box", async ({ page }) => {
    const id = await open(page, [{ key: "s1", name: "Plan", kind: "sheet" }]);
    await expect(await insert(page, "B3")).toBeHidden({ timeout: 30_000 });
    await expect(box(page)).toContainText("15,000 rows", { timeout: 30_000 });
    // The new table takes the focus: what is typed before that would go to it.
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null)).toBe("o1");
    const name = page.getByRole("textbox", { name: "Name box" });
    await name.fill("A1");
    await name.press("Enter");
    await page.keyboard.type("=COUNT(orders[orderkey])");
    await page.keyboard.press("Enter");
    const cell = async (r: number, c: number) => (await api.call("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/s1/open`, {})).body.sheet.cells.find((x: Json) => x.r === r && x.c === c);
    await expect.poll(async () => JSON.stringify(await cell(0, 0)), { timeout: 30_000 }).toContain("15000");

    await name.fill("ORDERS");
    await name.press("Enter");
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null)).toBe("o1");
    await expect(name).toHaveValue("orders");
    await page.keyboard.press("Shift+ArrowDown");
    await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText(/Count2Sum\d+/, { timeout: 30_000 });
    await expect(page.locator('[data-name="sheet-status-bar"]')).toContainText("15,000 rows");
    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await page.getByRole("menuitem", { name: /^Table options…/ }).click();
    const pane = page.getByRole("complementary", { name: "Table options" });
    await pane.getByRole("textbox", { name: "Name" }).fill("Sales");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await objects(id))[0].name, { timeout: 30_000 }).toBe("Sales");
    // The formula follows the name, and still counts.
    await expect.poll(async () => JSON.stringify(await cell(0, 0)), { timeout: 30_000 }).toMatch(/Sales\[orderkey\].*15000|15000.*Sales\[orderkey\]/);

    await expect(pane.getByText("Every time a tab opens")).toBeVisible();
    await pane.getByRole("button", { name: "Refresh settings…" }).click();
    const settings = page.getByRole("dialog", { name: "Refresh settings" });
    await settings.getByRole("radio", { name: "Manually" }).click();
    await settings.getByRole("button", { name: "Save" }).click();
    await expect(settings.getByRole("status")).toContainText("Saved.", { timeout: 30_000 });
    await settings.getByRole("button", { name: "Close" }).first().click();
    await expect(pane.getByText("Manually")).toBeVisible();
    const opens = { o1: 0, s1: 0 };
    page.on("request", (r) => {
      const at = /\/tabs\/(o1|s1)\/open$/.exec(new URL(r.url()).pathname);
      if (at !== null) opens[at[1] as "o1" | "s1"] += 1;
    });
    await pane.getByRole("button", { name: "Refresh now" }).click();
    await expect(pane.getByRole("status")).toHaveText("Data refreshed.", { timeout: 30_000 });
    await expect(pane.getByText(/^Succeeded, /)).toBeVisible();
    await expect.poll(() => opens).toEqual({ o1: 1, s1: 1 });
    await expect(box(page)).toContainText("15,000 rows", { timeout: 30_000 });
    await shot(page, "pane");

    await pane.getByRole("button", { name: "Options for totalprice" }).click();
    await pane.getByRole("button", { name: "Sort descending" }).click();
    await expect.poll(async () => (await objects(id))[0].sort, { timeout: 30_000 }).toEqual([{ column: "totalprice", dir: "desc" }]);
    await pane.getByRole("button", { name: "Change source…" }).click();
    const dialog = page.getByRole("dialog", { name: "Change the table's source" });
    await dialog.getByRole("textbox", { name: "Table", exact: true }).fill("customer");
    await dialog.getByRole("button", { name: "Change source" }).click();
    await expect(dialog.getByRole("alert")).toContainText("The new source has no totalprice.", { timeout: 30_000 });
    expect((await objects(id))[0].source.table).toBe("orders");
    await shot(page, "source-loss");
    await dialog.getByRole("button", { name: "Change anyway" }).click();
    await expect(dialog).toBeHidden({ timeout: 30_000 });
    await expect(box(page)).toContainText("1,500 rows", { timeout: 30_000 });
    await expect(pane.getByRole("button", { name: "Options for custkey" })).toBeVisible();
    expect((await objects(id))[0]).toMatchObject({ name: "Sales", source: { table: "customer" }, anchor: { r: 2, c: 1 } });
  });

  test("a data tab that a pivot and a chart on it read is deleted with both, and one Undo brings all three back", async ({ page }) => {
    const viz = (from: object, type: string) => ({ source: from, viz_type: type, params: { version: 2, spec: { metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: 10_000, rollup_groups: [] }, settings: {} }, filters: [] });
    const id = await open(page, [
      { key: "t1", name: "Orders", kind: "data", source: source() },
      { key: "p1", name: "By status", kind: "pivot", viz: viz({ tab: "t1" }, "pivot_table") },
      { key: "c1", name: "Status chart", kind: "chart", viz: viz({ pivot: "p1" }, "bar") },
    ]);
    const all = async () => (await objects(id)).map((o) => o.id).sort();
    expect(await all()).toEqual(["c1", "p1", "t1"]);
    const tab = page.getByRole("tab", { name: "Orders" });
    await tab.click({ button: "right" });
    await page.getByRole("menuitem", { name: /^Delete/ }).click();
    const ask = page.getByRole("alertdialog");
    await expect(ask).toContainText("Also delete By status and Status chart?");
    await ask.getByRole("button", { name: /^Delete/ }).click();
    await expect.poll(all, { timeout: 15_000 }).toEqual([]);
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Undo" }).click();
    await expect.poll(all, { timeout: 15_000 }).toEqual(["c1", "p1", "t1"]);
    await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  });

  test("a pivot: inserted, given fields in the panel, a part made bold, its rows opened, and deleted with its table", async ({ page }) => {
    const id = await open(page, [{ key: "s1", name: "Plan", kind: "sheet" }]);
    await expect(await insert(page, "B3")).toBeHidden({ timeout: 30_000 });
    await expect(box(page)).toContainText("15,000 rows", { timeout: 30_000 });
    // The new table takes the focus: what is typed before that would go to it.
    await expect.poll(() => page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null)).toBe("o1");
    const cell = async (r: number, c: number) => (await page.locator(`[data-name="sheet-tab-grid"] > div canvas [role="row"][aria-rowindex="${r + 2}"] [role="gridcell"][aria-colindex="${c + 1}"]`).first().textContent()) ?? "";
    const go = async (at: string) => {
      const name = page.getByRole("textbox", { name: "Name box" });
      await name.fill(at);
      await name.press("Enter");
    };
    const ask = async () => {
      await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
      await page.getByRole("menuitem", { name: "Pivot table" }).click();
      return page.getByRole("dialog", { name: "Insert a pivot table" });
    };
    await go("C5");
    let form = await ask();
    await form.getByRole("radio", { name: "Selected cell (C5)" }).click();
    await form.getByRole("button", { name: "Insert" }).click();
    await expect(form.getByRole("alert")).toContainText("overlap");
    await form.getByRole("button", { name: "Cancel" }).click();
    await go("A1");
    form = await ask();
    await form.getByRole("button", { name: "Insert" }).click();
    await expect(page.getByRole("tab", { name: /Pivot 1/ })).toHaveAttribute("aria-selected", "true");
    const editor = page.getByRole("complementary", { name: "Pivot table" });
    await editor.getByRole("button", { name: "Field menu for orderstatus" }).click({ timeout: 30_000 });
    await page.getByRole("menuitem", { name: "Add to Rows" }).click();
    await editor.getByRole("button", { name: "Add Count of rows" }).click();
    // tpch.tiny: 7,304 orders are F, 7,333 O and 363 P.
    await expect.poll(() => cell(1, 1), { timeout: 30_000 }).toMatch(/^7,?304$/);
    expect(await cell(0, 1)).toBe("Count of rows");
    await go("B2");
    await expect(page.getByRole("button", { name: "Bold" })).toHaveAttribute("title", /Applies to all Count of rows values in this pivot/);
    await page.getByRole("button", { name: "Bold" }).click();
    const pivotNow = async () => (await objects(id)).find((o) => o.type === "pivot");
    await expect.poll(async () => (await pivotNow())?.styles).toMatchObject([{ part: "values", metric: "count:*", style: { b: true } }]);
    await expect.poll(() => cell(1, 1), { timeout: 30_000 }).toMatch(/^7,?304$/);
    await shot(page, "pivot");
    await page.keyboard.press("Enter");
    await expect(page.getByText("7,304 rows")).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText(/orderstatus is F/)).toBeVisible();
    await shot(page, "pivot-rows");
    await page.getByRole("tab", { name: "Plan" }).click();
    // The menu's button is at the far end of nine columns: a right click anywhere on the caption opens it too.
    await box(page).locator('[data-name="table-caption"]').click({ button: "right", position: { x: 20, y: 8 } });
    await page.getByRole("menuitem", { name: "Delete table…" }).click();
    await expect(page.getByRole("alertdialog")).toContainText("Also delete Pivot 1?");
    await page.getByRole("button", { name: "Delete table and pivot" }).click();
    await expect.poll(async () => (await objects(id)).map((o) => o.type)).toEqual(["table"]);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect.poll(async () => (await objects(id)).map((o) => o.type).sort()).toEqual(["pivot", "table", "table"]);
  });
});
