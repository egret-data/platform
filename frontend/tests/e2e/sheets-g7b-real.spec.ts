import { expect, test, type Page } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { ADMIN, Api, WS, type Json } from "./sheetsS2Real";

/**
 * Conditional formats against a REAL server and Trino (plan G7b F1 and F2). Opt-in: EGRET_E2E_SHEETS_G7B_REAL=1, a server with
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
});
