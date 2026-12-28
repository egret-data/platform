import { expect, test, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { loginLocalAdmin } from "./helpers";
import { ADMIN, Api, WS, type Json } from "./sheetsS2Real";

/**
 * Conditional formats, alternating colours, Excel files and an outdated drill against a REAL server and Trino (plan G7b F1 to F4). Opt-in: EGRET_E2E_SHEETS_G7B_REAL=1, a server with
 * EGRET_SHEETS__DOC_SCHEMA=2, and EGRET_E2E_TRINO_PORT: a Trino on 127.0.0.1 without a password that has `memory.default.fe2_orders`
 * (see sheets-objects-real.spec.ts). The connection and the workbooks are made here and removed.
 */
test.describe("Sheets G7b rules (real server)", () => {
  test.skip(process.env.EGRET_E2E_SHEETS_G7B_REAL !== "1", "opt-in: EGRET_E2E_SHEETS_G7B_REAL=1");
  test.setTimeout(120_000);
  let admin: Api;
  let db: string;
  const made: string[] = [];
  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
    const r = await admin.call("POST", `/api/ws/${WS}/databases`, { name: `g7b-${Date.now().toString(36)}`, engine: "trino", host: "127.0.0.1", port: Number(process.env.EGRET_E2E_TRINO_PORT), options: { user: "egret" } });
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    db = r.body.id;
  });
  test.afterAll(async () => {
    for (const id of made) await admin.trash(id).catch(() => {});
    await admin.call("DELETE", `/api/ws/${WS}/databases/${db}`).catch(() => {});
    await admin.dispose();
  });

  const panel = (page: Page) => page.getByRole("complementary", { name: "Conditional formatting" });
  async function open(page: Page, objects: Json[] = []) {
    const id = await admin.createWorkbook("rules", { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] });
    made.push(id);
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    return id;
  }
  const scroller = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();
  const cell = async (page: Page, r: number, c: number) => {
    const b = (await scroller(page).boundingBox())!;
    return { x: b.x + 46 + c * 120, y: b.y + 24 + r * 21 };
  };
  async function colour(page: Page, r: number, c: number) {
    const at = await cell(page, r, c);
    const png = await page.screenshot({ clip: { x: at.x + 5, y: at.y + 10, width: 1, height: 1 } });
    return page.evaluate(async data => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const ctx = new OffscreenCanvas(1, 1).getContext("2d")!;
      ctx.drawImage(image, 0, 0);
      return `#${[...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3).map(v => v.toString(16).padStart(2, "0")).join("")}`;
    }, png.toString("base64"));
  }
  const openPanel = async (page: Page) => {
    await page.getByRole("menuitem", { name: "Format", exact: true }).click();
    await page.getByRole("menuitemcheckbox", { name: "Conditional formatting" }).or(page.getByRole("menuitem", { name: "Conditional formatting" })).click();
    await expect(panel(page)).toBeVisible();
  };

  test("cells: a rule is added, colours what it matches, follows an edit, and undo takes it away", async ({ page }) => {
    const id = await open(page);
    const at = await cell(page, 0, 0);
    await page.mouse.click(at.x + 60, at.y + 10);
    for (const v of ["150", "20", "300"]) {
      await page.keyboard.type(v);
      await page.keyboard.press("Enter");
    }
    await openPanel(page);
    await panel(page).getByRole("button", { name: "Add rule" }).click();
    await panel(page).getByRole("textbox", { name: "Cells" }).fill("A1:A3");
    await panel(page).getByRole("textbox", { name: "Value" }).fill("100");
    await panel(page).getByRole("button", { name: "Save rule" }).click();
    await expect(panel(page).getByText("A1:A3 is greater than 100")).toBeVisible();
    await expect.poll(() => colour(page, 0, 0), { timeout: 15_000 }).toBe("#fde2e1");
    await expect.poll(() => colour(page, 2, 0)).toBe("#fde2e1");
    expect(await colour(page, 1, 0)).toBe("#ffffff");
    const second = await cell(page, 1, 0);
    await page.mouse.click(second.x + 60, second.y + 10);
    await page.keyboard.type("500");
    await page.keyboard.press("Enter");
    await expect.poll(() => colour(page, 1, 0), { timeout: 15_000 }).toBe("#fde2e1");
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(() => colour(page, 1, 0), { timeout: 15_000 }).toBe("#ffffff");
    await page.keyboard.press("ControlOrMeta+z");
    await expect(panel(page).getByText("The cells of this sheet have no rules.")).toBeVisible();
    // Not the selected cell, which has a tint of its own.
    await expect.poll(() => colour(page, 0, 0)).toBe("#ffffff");
    const opened = await admin.open(id, "s1");
    expect(opened.body.sheet.cond_formats ?? []).toEqual([]);
  });

  test("a formula: one the server refuses is said beside it and stays; one over a whole column colours its cells", async ({ page }) => {
    await open(page);
    const at = await cell(page, 0, 0);
    await page.mouse.click(at.x + 60, at.y + 10);
    for (const v of ["1", "2", "30"]) {
      await page.keyboard.type(v);
      await page.keyboard.press("Enter");
    }
    await openPanel(page);
    await panel(page).getByRole("button", { name: "Add rule" }).click();
    await panel(page).getByRole("textbox", { name: "Cells" }).fill("A1:A20");
    await panel(page).getByRole("combobox", { name: "Condition" }).click();
    await page.getByRole("option", { name: "Custom formula" }).click();
    await panel(page).getByRole("textbox", { name: "Formula" }).fill("=NOSUCH(A1)");
    await panel(page).getByRole("button", { name: "Save rule" }).click();
    await expect(panel(page).getByRole("alert")).toContainText("Egret does not support");
    await expect(panel(page).getByRole("textbox", { name: "Formula" })).toHaveValue("=NOSUCH(A1)");
    await panel(page).getByRole("textbox", { name: "Formula" }).fill("=A1>AVERAGE(A:A)");
    await panel(page).getByRole("button", { name: "Save rule" }).click();
    await expect(panel(page).getByText("A1:A20 where =A1>AVERAGE(A:A) is true")).toBeVisible();
    await expect.poll(() => colour(page, 2, 0), { timeout: 20_000 }).toBe("#fde2e1");
    expect(await colour(page, 0, 0)).toBe("#ffffff");
    await expect(panel(page).getByText(/^Not shown/)).toHaveCount(0);
  });

  test("a table: a rule on a column colours its rows and is there after a reload", async ({ page }) => {
    const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 8, cols: 4 }, source: { type: "table", database_id: db, catalog: "memory", schema: "default", table: "fe2_orders" } };
    await open(page, [table]);
    await expect(page.locator('[data-object-id="o1"] [data-name="table-row-count"]')).toHaveText("60 rows", { timeout: 60_000 });
    await openPanel(page);
    await panel(page).getByRole("combobox", { name: "Rules for" }).click();
    await page.getByRole("option", { name: "Orders" }).click();
    await panel(page).getByRole("button", { name: "Add rule" }).click();
    await panel(page).getByRole("checkbox", { name: "amount" }).click();
    await panel(page).getByRole("textbox", { name: "Value" }).fill("45");
    await panel(page).getByRole("button", { name: "Save rule" }).click();
    await expect(panel(page).getByText("amount is greater than 45")).toBeVisible();
    await expect.poll(() => colour(page, 7, 3), { timeout: 20_000 }).toBe("#fde2e1");
    expect(await colour(page, 6, 3)).toBe("#ffffff");
    await page.reload();
    await expect.poll(() => colour(page, 7, 3), { timeout: 60_000 }).toBe("#fde2e1");
    if (process.env.EGRET_E2E_SHOTS) await page.screenshot({ path: `${process.env.EGRET_E2E_SHOTS}/g7b-real-table.png` });
  });

  const cells = (rows: string[][]): Json[] => rows.flatMap((row, r) => row.map((input, c) => ({ op: "set", r, c, input })));
  const RED = { fill: "#fde2e1" };
  const band = { id: "band_1", range: { r0: 0, c0: 0, r1: 4, c1: 1 }, header: "#63d297", first: "#ffffff", second: "#e7f9ef" };
  const AMOUNTS = [["Item", "Amount"], ["Desk", "150"], ["Chair", "20"], ["Lamp", "300"], ["Shelf", "75"]];
  /** A workbook made and filled through the API before the page sees it. */
  async function filled(page: Page, ops: Json[], objects: Json[] = []) {
    const id = await admin.createWorkbook("rules", { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] });
    made.push(id);
    const opened = await admin.open(id, "s1");
    const done = await admin.ops(id, "s1", opened.body.session, ops);
    expect(done.status, JSON.stringify(done.body)).toBe(200);
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    return id;
  }
  const click = async (page: Page, r: number, c: number) => {
    const at = await cell(page, r, c);
    await page.mouse.click(at.x + 60, at.y + 10);
  };
  const bands = async (id: string) => (await admin.open(id, "s1")).body.sheet.banding ?? [];
  const shot = async (page: Page, name: string) => {
    if (process.env.EGRET_E2E_SHOTS) await page.screenshot({ path: `${process.env.EGRET_E2E_SHOTS}/g7b-real-${name}.png` });
  };

  test("alternating colours: added, there after a reload, refused over others, removed and undone", async ({ page }) => {
    const id = await filled(page, cells(AMOUNTS));
    const item = page.getByRole("menuitem", { name: "Alternating colours…" });
    const dialog = page.getByRole("dialog", { name: "Alternating colours" });
    const range = dialog.getByRole("textbox", { name: "Cells" });
    const openDialog = async () => {
      await page.getByRole("menuitem", { name: "Format", exact: true }).click();
      await item.click();
    };
    await click(page, 0, 0);
    for (const key of ["ArrowRight", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown"]) await page.keyboard.press(`Shift+${key}`);
    await openDialog();
    await expect(range).toHaveValue("A1:B5");
    await dialog.getByRole("button", { name: "Green" }).click();
    await dialog.getByRole("button", { name: "Apply" }).click();
    await expect(dialog).toHaveCount(0);
    await click(page, 8, 5);
    await expect.poll(() => colour(page, 0, 0), { timeout: 15_000 }).toBe("#63d297");
    await page.reload();
    await expect.poll(() => colour(page, 0, 0), { timeout: 60_000 }).toBe("#63d297");
    expect([await colour(page, 1, 0), await colour(page, 2, 0), await colour(page, 5, 0)]).toEqual(["#ffffff", "#e7f9ef", "#ffffff"]);
    await shot(page, "bands");

    await click(page, 7, 0);
    await openDialog();
    await range.press("ControlOrMeta+a");
    await range.pressSequentially("A5:B8");
    await dialog.getByRole("button", { name: "Apply" }).click();
    await expect(range).toHaveAccessibleDescription(/A1:B5 already have alternating colours/);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    expect(await bands(id)).toHaveLength(1);

    await click(page, 1, 1);
    await openDialog();
    await dialog.getByRole("button", { name: "Remove" }).click();
    await expect.poll(() => colour(page, 0, 0), { timeout: 15_000 }).toBe("#ffffff");
    await expect.poll(() => bands(id)).toEqual([]);
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(() => colour(page, 0, 0), { timeout: 15_000 }).toBe("#63d297");
  });

  test("an Excel file: rules and colours come back, and what only the final answer says stays on screen", async ({ page }) => {
    const value = { id: "cf_value", target: { kind: "cells", ranges: [{ r0: 1, c0: 1, r1: 4, c1: 1 }] }, when: { kind: "number", op: "gt", a: "100" }, style: RED };
    const byItem = { id: "cf_item", target: { kind: "cells", ranges: [{ r0: 1, c0: 1, r1: 4, c1: 1 }] }, when: { kind: "formula", formula: '=$A2="Chair"' }, style: { fill: "#d9ead3" } };
    await filled(page, [...cells(AMOUNTS), { op: "band_set", band }, { op: "cond_insert", at: 0, rule: value }, { op: "cond_insert", at: 1, rule: byItem }]);
    await page.getByRole("menuitem", { name: "File" }).click();
    const download = page.waitForEvent("download", { timeout: 60_000 });
    await page.getByRole("menuitem", { name: "Export tab as Excel (.xlsx)" }).click();
    const path = await (await download).path();
    const downloads = page.getByRole("region", { name: "Downloads" });
    await expect(downloads.getByRole("status")).toHaveText(/^Downloaded .*\.xlsx$/, { timeout: 30_000 });
    // Rules are in the file and the colours are fills: nothing was left out.
    await expect(downloads.getByText(/left out/)).toHaveCount(0);
    await downloads.getByRole("button", { name: /^Dismiss/ }).click();

    const file = { name: "plan.xlsx", mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", buffer: readFileSync(path) };
    const box = page.getByRole("dialog", { name: "Import plan.xlsx" });
    const upload = async () => {
      await page.getByRole("menuitem", { name: "File" }).click();
      const chooser = page.waitForEvent("filechooser");
      await page.getByRole("menuitem", { name: "Import file…" }).click();
      await (await chooser).setFiles(file);
      await expect(box.getByText(/2 conditional formatting rules\.$/)).toBeVisible({ timeout: 30_000 });
      await expect(box.getByRole("list", { name: "What the import changes" })).toHaveCount(0);
    };
    await upload();
    await shot(page, "import");
    await box.getByRole("button", { name: "Import", exact: true }).click();
    await expect(box).toHaveCount(0, { timeout: 30_000 });
    await click(page, 8, 5);
    await expect.poll(() => colour(page, 1, 1), { timeout: 30_000 }).toBe("#fde2e1");
    expect([await colour(page, 0, 0), await colour(page, 2, 1), await colour(page, 2, 0), await colour(page, 4, 1)]).toEqual(["#63d297", "#d9ead3", "#e7f9ef", "#e7f9ef"]);
    await expect(page.getByRole("region", { name: "Imports" })).toHaveCount(0);

    // The dialog sends every column. Without the first one, which a rule reads, only the server's last answer counts that rule.
    await page.route("**/imports/*/commit", route => {
      const body = route.request().postDataJSON() as { columns: unknown[] };
      return route.continue({ postData: JSON.stringify({ ...body, columns: body.columns.slice(1) }) });
    });
    await upload();
    await box.getByRole("button", { name: "Import", exact: true }).click();
    const said = page.getByRole("region", { name: "Imports" });
    await expect(said.getByText("1 conditional formatting rule was left out: custom formulas.")).toBeVisible({ timeout: 30_000 });
    await expect(page.getByRole("tab")).toHaveCount(3);
    await shot(page, "late-notice");
    await said.getByRole("button", { name: "Dismiss plan.xlsx" }).click();
    await expect(said).toHaveCount(0);
  });

  test("a value of a pivot whose sheet changed behind the screen opens nothing and says so; then the same key opens its rows", async ({ page }) => {
    const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 8, cols: 4 }, source: { type: "table", database_id: db, catalog: "memory", schema: "default", table: "fe2_orders" } };
    const pivot = { type: "pivot", id: "p1", name: "Pivot 1", anchor: { r: 1, c: 5 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table", filters: [], params: { version: 2, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] }, spec: { metrics: ["sum:amount"], dimensions: ["region"], columns: [], orderby: [], rollup_groups: [["region"], []], temporal_units: {}, filters: [], row_limit: 10000 } } } };
    // This screen hears of no change by itself.
    await page.route(/\/stream(\?|$)/, route => route.abort());
    await page.route(/\/edit(\?|$)/, route => (route.request().method() === "GET" ? route.abort() : route.continue()));
    const id = await open(page, [table, pivot]);
    const says = (text: RegExp) => expect(page.locator('[data-name="active-cell-live"]')).toContainText(text, { timeout: 30_000 });
    await expect(async () => {
      await click(page, 2, 6);
      await expect(page.locator('[data-name="active-cell-live"]')).toContainText(/\d{4}/, { timeout: 2_000 });
    }).toPass({ timeout: 60_000 });
    const other = await admin.open(id, "s1");
    const moved = await admin.ops(id, "s1", other.body.session, [{ op: "set", r: 20, c: 8, input: "someone else" }]);
    expect(moved.status, JSON.stringify(moved.body)).toBe(200);
    const drill = page.waitForResponse(r => r.url().includes("/viz/drill"));
    await page.keyboard.press("Enter");
    expect((await drill).status()).toBe(409);
    await expect(page.getByText(/^This sheet changed after this pivot was drawn, so the rows were not opened/)).toBeVisible();
    await shot(page, "drill-409");
    await expect(page.getByRole("tab")).toHaveCount(1);
    await expect(async () => {
      // The pivot's side panel may cover the value by now.
      await click(page, 2, 5);
      await page.keyboard.press("ArrowRight");
      await says(/\d{4}/);
      await page.keyboard.press("Enter");
      await expect(page.getByRole("tab")).toHaveCount(2, { timeout: 5_000 });
    }).toPass({ timeout: 60_000 });
    await expect(page.getByText("20 rows", { exact: true })).toBeVisible({ timeout: 60_000 });
  });
});
