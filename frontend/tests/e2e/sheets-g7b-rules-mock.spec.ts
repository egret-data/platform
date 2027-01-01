import { expect, test, type Locator, type Page } from "@playwright/test";
import { settled } from "./settled";
import { withRules } from "../../src/components/sheets/format/__tests__/fakeRules";
import { COLUMNS, FakeSheetsServer, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { CondRule, SheetObject } from "../../src/api/generated/model";
import { SOURCE, clickCell, mock, openWorkbook } from "./sheetsG3Mock";

/**
 * Plan G7b F2 and the wired F1: the rules panel over a sheet and a table, and the colours as pixels, over a mock API.
 * Opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7B_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const TABLE = { type: "table", id: "o1", name: "Orders", anchor: { r: 8, c: 1 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const rule = (id: string, a: string, fill: string, more: Partial<CondRule> = {}): CondRule => ({ id, target: { kind: "cells", ranges: [{ r0: 0, c0: 0, r1: 4, c1: 0 }] }, when: { kind: "number", op: "gt", a }, style: { fill }, ...more });
const num = (r: number, v: string) => ({ r, c: 0, i: v, v: { t: "n", v }, f: v, s: 0 });
const panel = (page: Page) => page.getByRole("complementary", { name: "Conditional formatting" });
const sentences = (page: Page) => panel(page).getByRole("listitem").locator("p:first-of-type").first();

/** The colour near a cell's left edge, clear of its text, as painted. */
async function pixel(page: Page, canvas: Locator, x: number, y: number) {
  const b = (await canvas.boundingBox())!;
  const png = await page.screenshot({ clip: { x: b.x + x, y: b.y + y, width: 1, height: 1 } });
  return page.evaluate(async (data) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
    const ctx = new OffscreenCanvas(1, 1).getContext("2d")!;
    ctx.drawImage(image, 0, 0);
    return `#${[...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3).map((v) => v.toString(16).padStart(2, "0")).join("")}`;
  }, png.toString("base64"));
}
const sheetCell = (page: Page, r: number, c = 0) => pixel(page, page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first(), 46 + c * 120 + 4, 24 + r * 21 + 10);
const tableCell = (page: Page, r: number) => pixel(page, page.locator('[data-object-id="o1"]'), 4, 42 + r * 21 + 10);

async function start(page: Page, options: Parameters<typeof withRules>[1] = {}, theme: "light" | "dark" = "light") {
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme });
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = new FakeSheetsServer();
  server.columns = COLUMNS.slice(0, 3);
  server.sheetSnapshot = { cells: [num(0, "150"), num(1, "20"), num(2, "300")] };
  const fake = withRules(server, options);
  await openWorkbook(page, server, [TABLE]);
  return { server, fake };
}
const openPanel = async (page: Page) => {
  await clickCell(page, 0, 0);
  await page.getByRole("menuitem", { name: "Format", exact: true }).click();
  await page.getByRole("menuitemcheckbox", { name: "Conditional formatting" }).or(page.getByRole("menuitem", { name: "Conditional formatting" })).click();
  await expect(panel(page)).toBeVisible();
};

test.describe("Sheets G7b rules panel", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1");
  // The first page of a dev server that has just started takes longer than a check waits.
  test.beforeAll(async ({ browser }) => {
    test.setTimeout(180_000);
    const page = await browser.newPage();
    const server = new FakeSheetsServer();
    server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [TABLE] }] } };
    await mock(page, server);
    await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
    await page.locator('[data-object-id="o1"]').waitFor({ timeout: 150_000 });
    await page.close();
  });

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: the colours of a sheet and a table are painted, and the panel passes axe`, async ({ page }) => {
      const table = rule("cf_t", "50000", "#1d4ed8", { target: { kind: "columns", columns: ["order_id"] } });
      await start(page, { rules: [rule("cf_1", "100", "#fde2e1"), rule("cf_2", "9", "#fff3bf", { stop: true })], tables: new Map([["o1", [table]]]), colour: (r, c) => (c === 0 && (r === 0 || r === 2) ? { fill: "#fde2e1", b: true } : undefined), tableColour: (_id, r, c) => (r === 1 && c === 0 ? { fill: "#1d4ed8" } : undefined), skipped: [{ rule: "cf_2", reason: "masked" }] }, theme);
      await openPanel(page);
      await expect.poll(() => sheetCell(page, 0)).toBe("#fde2e1");
      expect(await sheetCell(page, 1)).not.toBe("#fde2e1");
      await expect.poll(() => tableCell(page, 1)).toBe("#1d4ed8");
      await expect(panel(page).getByText("Not shown: it reads a column that is masked for you.")).toBeVisible();
      await expect(panel(page).getByText(/visible to everyone who can open this workbook/)).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g7b-f2-list-${theme}.png` });
      await page.addScriptTag({ path: "node_modules/axe-core/axe.min.js" });
      type Axe = { run: (at: string) => Promise<{ violations: { id: string; nodes: { html: string }[] }[] }> };
      const scan = () => page.evaluate(async () => (await (window as unknown as { axe: Axe }).axe.run('[data-name="side-panel"]')).violations.map((v) => `${v.id}: ${v.nodes[0]?.html.slice(0, 160)}`));
      expect(await scan()).toEqual([]);
      await panel(page).getByRole("button", { name: "Add rule" }).click();
      expect(await scan()).toEqual([]);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g7b-f2-form-${theme}.png` });
    });

  test("with the keyboard: add a rule, see its colour, move it, undo from the sheet", async ({ page }) => {
    const { fake } = await start(page, { rules: [rule("cf_1", "100", "#fff3bf")] });
    await openPanel(page);
    await panel(page).getByRole("button", { name: "Add rule" }).focus();
    await page.keyboard.press("Enter");
    await expect(panel(page).getByRole("textbox", { name: "Cells" })).toBeFocused();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("A2");
    await panel(page).getByRole("textbox", { name: "Value" }).focus();
    await page.keyboard.type("1.5");
    await page.keyboard.press("Enter");
    const added = panel(page).getByRole("listitem").filter({ hasText: "A2 is greater than 1.5" });
    await expect(added).toBeVisible();
    await expect(added.getByRole("button", { name: /^Edit rule/ })).toBeFocused();
    await added.getByRole("button", { name: /^Move up/ }).focus();
    await page.keyboard.press("Enter");
    await expect(panel(page).getByRole("listitem").first()).toContainText("A2 is greater than 1.5");
    await expect.poll(() => sheetCell(page, 1)).toBe("#fde2e1");
    await clickCell(page, 5, 5);
    await page.keyboard.press("ControlOrMeta+z");
    await expect(panel(page).getByRole("listitem").first()).toContainText("A1:A5 is greater than 100");
    await page.keyboard.press("ControlOrMeta+z");
    await expect(panel(page).getByRole("listitem")).toHaveCount(1);
    await expect.poll(() => sheetCell(page, 1)).toBe("#fff3bf");
    expect(fake.ops.map((o) => o.op)).toEqual(["cond_insert", "cond_move", "cond_move", "cond_delete"]);
  });

  test("a rule is dragged to its place, and a drop on itself sends nothing", async ({ page }) => {
    const { fake } = await start(page, { rules: [rule("cf_1", "1", "#fff3bf"), rule("cf_2", "2", "#fde2e1"), rule("cf_3", "3", "#d3f9d8")] });
    await openPanel(page);
    const grip = (id: string) => panel(page).locator(`[data-rule="${id}"] [data-name="rule-grip"]`);
    const drag = async (from: string, to: string) => {
      const [a, b] = [(await grip(from).boundingBox())!, (await grip(to).boundingBox())!];
      await page.mouse.move(a.x + 8, a.y + 8);
      await page.mouse.down();
      await page.mouse.move(a.x + 8, a.y + 20, { steps: 3 });
      await page.mouse.move(b.x + 8, b.y + 8, { steps: 8 });
      await page.mouse.up();
    };
    await drag("cf_3", "cf_1");
    await expect.poll(() => fake.ops).toEqual([{ op: "cond_move", id: "cf_3", to: 0 }]);
    await expect(sentences(page)).toHaveText("A1:A5 is greater than 3");
    await drag("cf_1", "cf_1");
    // A real move after it: rule ops leave in order, so a send for the drop on itself would stand between the two.
    await drag("cf_1", "cf_2");
    await expect.poll(() => fake.ops.length).toBeGreaterThan(1);
    await settled(page);
    expect(fake.ops.map((o) => [o.op, "id" in o ? o.id : null])).toEqual([["cond_move", "cf_3"], ["cond_move", "cf_1"]]);
  });

  test("=A1>AVERAGE(A:A) refused: the server's sentence beside the formula, which stays; the sheet is not stopped", async ({ page }) => {
    const says = "This formula reads too many cells for the cells of the rule";
    const { fake, server } = await start(page);
    fake.refuse = (op) => (op.op === "cond_insert" ? { field: "when.formula", reason: says } : null);
    await openPanel(page);
    await panel(page).getByRole("button", { name: "Add rule" }).click();
    await panel(page).getByRole("textbox", { name: "Cells" }).fill("A1:A20");
    await panel(page).getByRole("combobox", { name: "Condition" }).click();
    await page.getByRole("option", { name: "Custom formula" }).click();
    await panel(page).getByRole("textbox", { name: "Formula" }).fill("=A1>AVERAGE(A:A)");
    await panel(page).getByRole("button", { name: "Save rule" }).click();
    await expect(panel(page).getByRole("alert")).toHaveText(`${says}.`);
    await expect(panel(page).getByRole("textbox", { name: "Formula" })).toHaveValue("=A1>AVERAGE(A:A)");
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/g7b-f2-refused.png` });
    // No banner over the sheet, and typing goes on.
    await expect(page.locator('[data-name="sheet-ops-banner"]')).toHaveCount(0);
    const before = server.sheetOps.length;
    await clickCell(page, 3, 5);
    await page.keyboard.type("7");
    await page.keyboard.press("Enter");
    await expect.poll(() => server.sheetOps.length).toBeGreaterThan(before);
  });

  test("phone: the rules can be read, and it says why they cannot be changed", async ({ page }) => {
    await start(page, { rules: [rule("cf_1", "100", "#fde2e1")] });
    await openPanel(page);
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(panel(page).getByText("A1:A5 is greater than 100")).toBeVisible();
    await expect(panel(page).getByRole("button", { name: "Add rule" })).toHaveCount(0);
    await expect(panel(page).getByText("Open this workbook on a wider screen to do this")).toBeVisible();
    expect(await panel(page).evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true);
  });
});
