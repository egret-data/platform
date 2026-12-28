import { expect, test, type Locator, type Page } from "@playwright/test";
import { withRules } from "../../src/components/sheets/format/__tests__/fakeRules";
import { COLUMNS, FakeSheetsServer, IMPORT_PREVIEW, WB_URL, WORKBOOK, WS, type Reply } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject } from "../../src/api/generated/model";
import { SOURCE, clickCell, mock, openWorkbook } from "./sheetsG3Mock";

/**
 * Plan G7b F3 and F4: alternating colours from the menu to the pixels, and what an Excel file keeps and loses, over a mock API.
 * Opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G7B_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const TABLE = { type: "table", id: "o1", name: "Orders", anchor: { r: 12, c: 1 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const text = (r: number, c: number, f: string) => ({ r, c, i: f, v: { t: "s", v: f }, f, s: 0 });
const CELLS = [["Item", "Amount"], ["Desk", "150"], ["Chair", "20"], ["Lamp", "300"], ["Shelf", "75"]].flatMap((row, r) => row.map((v, c) => text(r, c, v)));

/** The colour near a cell's left edge, clear of its text, as painted. */
async function sheetCell(page: Page, r: number, c = 0) {
  const b = (await page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!;
  const png = await page.screenshot({ clip: { x: b.x + 46 + c * 120 + 3, y: b.y + 24 + r * 21 + 10, width: 1, height: 1 } });
  return page.evaluate(async (data) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
    const ctx = new OffscreenCanvas(1, 1).getContext("2d")!;
    ctx.drawImage(image, 0, 0);
    return `#${[...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3).map((v) => v.toString(16).padStart(2, "0")).join("")}`;
  }, png.toString("base64"));
}
async function start(page: Page, options: Parameters<typeof withRules>[1] = {}, theme: "light" | "dark" = "light", first?: (path: string, method: string) => Reply | null) {
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme });
  await page.setViewportSize({ width: 1440, height: 900 });
  const server = new FakeSheetsServer();
  server.columns = COLUMNS.slice(0, 3);
  server.sheetSnapshot = { cells: CELLS };
  const fake = withRules(server, options);
  await openWorkbook(page, server, [TABLE], first);
  return { server, fake };
}
const dialog = (page: Page) => page.getByRole("dialog", { name: "Alternating colours" });
const item = (page: Page) => page.getByRole("menuitem", { name: "Alternating colours…" });
const openFormat = (page: Page) => page.getByRole("menuitem", { name: "Format", exact: true }).click();
async function axe(page: Page, at: string) {
  await page.addScriptTag({ path: "node_modules/axe-core/axe.min.js" });
  type Axe = { run: (at: string) => Promise<{ violations: { id: string; nodes: { html: string }[] }[] }> };
  return page.evaluate(async (where) => (await (window as unknown as { axe: Axe }).axe.run(where)).violations.map((v) => `${v.id}: ${v.nodes[0]?.html.slice(0, 160)}`), at);
}
/** Once what moves has stopped. */
async function shot(page: Page, at: Locator, name: string) {
  if (!SHOTS) return;
  await page.waitForTimeout(300);
  await at.screenshot({ path: `${SHOTS}/${name}.png` });
}
const inside = async (page: Page, at: Locator) => {
  const b = (await at.boundingBox())!;
  const { width, height } = page.viewportSize()!;
  expect(b.x).toBeGreaterThanOrEqual(0);
  expect(b.y).toBeGreaterThanOrEqual(0);
  expect(b.x + b.width).toBeLessThanOrEqual(width);
  expect(b.y + b.height).toBeLessThanOrEqual(height);
};

const STYLED = {
  ...IMPORT_PREVIEW,
  format: "xlsx",
  encoding: null,
  delimiter: null,
  sheets: [{ name: "Q4", rows: 3, cols: 2, hidden: false }],
  sheet: "Q4",
  formats: { styled_cells: 1234, merges: 2, rules: 1 },
  warnings: [
    { code: "formats_changed", message: "The formats of 12 cells were changed to the closest Egret format.", column: null, count: 12 },
    { code: "rules_dropped", message: "3 conditional formatting rules were left out: data bars, icon sets.", column: null, count: 3 },
  ],
};
const DONE = {
  id: "j1", state: "done", format: "xlsx", rows_written: 5, truncated: false, file_name: "Plan.xlsx", bytes: 900, error: null, created_at: "2026-12-24T00:00:00Z", expires_at: "2026-12-24T01:00:00Z",
  warnings: [{ code: "rules_not_exported", message: "2 conditional formatting rules and ranges of alternating colours were left out of the file; its colours are not exported.", count: 2 }],
};
const files = (path: string, method: string): Reply | null => {
  if (method === "POST" && path === `${WB_URL}/imports`) return { status: 201, body: STYLED };
  if (method === "POST" && path.endsWith("/export")) return { status: 202, body: DONE };
  return path.endsWith("/file") ? { status: 200, body: {} } : null;
};

test.describe("Sheets G7b alternating colours and Excel notices", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G7B_MOCK=1");
  test.use({ deviceScaleFactor: 2 });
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
    test(`${theme}: with the keyboard, the selected cells get colours, and one undo takes them away`, async ({ page }) => {
      const { fake } = await start(page, {}, theme);
      const plain = await sheetCell(page, 1);
      await clickCell(page, 0, 0);
      for (const key of ["ArrowRight", "ArrowDown", "ArrowDown", "ArrowDown", "ArrowDown"]) await page.keyboard.press(`Shift+${key}`);
      await openFormat(page);
      await item(page).focus();
      await page.keyboard.press("Enter");
      await expect(dialog(page).getByRole("textbox", { name: "Cells" })).toHaveValue("A1:B5");
      await dialog(page).getByRole("button", { name: "Green" }).focus();
      await page.keyboard.press("Enter");
      expect(await axe(page, '[role="dialog"]')).toEqual([]);
      await shot(page, dialog(page), `g7b-f3-dialog-${theme}`);
      await dialog(page).getByRole("button", { name: "Apply" }).focus();
      await page.keyboard.press("Enter");
      await expect(dialog(page)).toHaveCount(0);
      await clickCell(page, 7, 5);
      await expect.poll(() => sheetCell(page, 0)).toBe("#63d297");
      expect([await sheetCell(page, 1), await sheetCell(page, 2), await sheetCell(page, 3, 1), await sheetCell(page, 5)]).toEqual(["#ffffff", "#e7f9ef", "#ffffff", plain]);
      await shot(page, page.locator('[data-name="sheet-tab-grid"]').first(), `g7b-f3-sheet-${theme}`);
      await page.keyboard.press("ControlOrMeta+z");
      await expect.poll(() => sheetCell(page, 0)).toBe(plain);
      expect(fake.ops.map((o) => o.op)).toEqual(["band_set", "band_delete"]);
    });

  test("the colours under the cursor are changed and refused beside the range, then removed", async ({ page }) => {
    const band = { header: "#5b95f9", first: "#ffffff", second: "#e8f0fe" };
    await start(page, { bands: [{ id: "band_1", range: { r0: 0, c0: 0, r1: 4, c1: 1 }, ...band }, { id: "band_2", range: { r0: 7, c0: 0, r1: 9, c1: 1 }, ...band }] });
    await clickCell(page, 2, 1);
    await openFormat(page);
    await item(page).click();
    const range = dialog(page).getByRole("textbox", { name: "Cells" });
    await expect(range).toHaveValue("A1:B5");
    await range.press("End");
    await range.pressSequentially("0");
    await dialog(page).getByRole("button", { name: "Apply" }).click();
    await expect(range).toHaveAccessibleDescription(/^Cells in A8:B10 already have alternating colours/);
    await expect(range).toBeFocused();
    await shot(page, dialog(page), "g7b-f3-overlap");
    await dialog(page).getByRole("button", { name: "Remove" }).click();
    await expect.poll(() => sheetCell(page, 0)).toBe("#ffffff");
    expect(await sheetCell(page, 7)).toBe("#5b95f9");
  });

  test("with a table selected the menu item is off and says why", async ({ page }) => {
    await start(page);
    await page.locator('[data-object-id="o1"]').click({ position: { x: 60, y: 60 } });
    await openFormat(page);
    await expect(item(page)).toHaveAttribute("aria-disabled", "true");
    await expect(item(page)).toHaveAccessibleDescription(/^"Orders" is a table: alternating colours are for cells/);
  });

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: an Excel file: what is kept and lost, before the import, also on a phone`, async ({ page }) => {
      const { server } = await start(page, {}, theme, files);
      await page.getByRole("menuitem", { name: "File" }).click();
      const chooser = page.waitForEvent("filechooser");
      await page.getByRole("menuitem", { name: "Import file…" }).click();
      await (await chooser).setFiles({ name: "sales.xlsx", mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", buffer: Buffer.from("x") });
      const box = page.getByRole("dialog", { name: "Import sales.xlsx" });
      const lines = box.getByRole("list", { name: "What the import changes" }).getByRole("listitem");
      await expect(lines).toHaveCount(2);
      expect(await axe(page, '[role="dialog"]')).toEqual([]);
      await shot(page, box, `g7b-f4-import-${theme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await inside(page, box);
      await shot(page, box, `g7b-f4-import-390-${theme}`);
      const keep = box.getByRole("switch", { name: "Keep formatting" });
      await keep.focus();
      await page.keyboard.press("Space");
      await expect(lines).toHaveText(["2 merged areas are split; each keeps its value in the top-left cell."]);
      await shot(page, box, `g7b-f4-import-values-390-${theme}`);
      await box.getByRole("button", { name: "Import", exact: true }).click();
      await expect.poll(() => server.importCommits.at(-1)).toMatchObject({ keep_formats: false });
      await expect(page.getByRole("region", { name: "Imports" })).toHaveCount(0);
    });

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: what only the import's final answer says stays on screen until it is dismissed`, async ({ page }) => {
      const { server } = await start(page, {}, theme, files);
      const late = "4 conditional formatting rules were left out: custom formulas, data bars, icon sets.";
      server.importWarnings = [STYLED.warnings[0]!, { code: "rules_dropped", message: late, column: null, count: 4 }];
      await page.getByRole("menuitem", { name: "File" }).click();
      const chooser = page.waitForEvent("filechooser");
      await page.getByRole("menuitem", { name: "Import file…" }).click();
      await (await chooser).setFiles({ name: "sales.xlsx", mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", buffer: Buffer.from("x") });
      await page.getByRole("dialog", { name: "Import sales.xlsx" }).getByRole("button", { name: "Import", exact: true }).click();
      const said = page.getByRole("region", { name: "Imports" });
      await expect(said.getByRole("status").locator("p")).toHaveText(["Imported sales.xlsx. More changed than the preview said:", late]);
      expect(await axe(page, '[aria-label="Imports"]')).toEqual([]);
      await shot(page, said, `g7b-f4-late-${theme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await inside(page, said);
      await shot(page, said, `g7b-f4-late-390-${theme}`);
      await said.getByRole("button", { name: "Dismiss sales.xlsx" }).press("Enter");
      await expect(said).toHaveCount(0);
    });

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: what an Excel file leaves out stays on screen after the download`, async ({ page }) => {
      await start(page, {}, theme, files);
      const permissions = ["sheet:read", "sheet:write", "sheet:export", "workspace:read"];
      await page.route("**/api/me/workspaces", (route) => route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions }]) }));
      await page.reload();
      await page.getByRole("menuitem", { name: "File" }).click();
      await page.getByRole("menuitem", { name: "Export tab as Excel (.xlsx)" }).click({ timeout: 10_000 });
      const toast = page.getByRole("region", { name: "Downloads" });
      await expect(toast.getByRole("status")).toHaveText("Downloaded Plan.xlsx");
      await expect(toast.getByText(DONE.warnings[0]!.message)).toBeVisible();
      await page.waitForTimeout(2_500);
      await expect(toast.getByText(DONE.warnings[0]!.message)).toBeVisible();
      await shot(page, toast, `g7b-f4-export-${theme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await inside(page, toast);
      await shot(page, toast, `g7b-f4-export-390-${theme}`);
      await toast.getByRole("button", { name: "Dismiss Plan.xlsx" }).click();
      await expect(toast).toHaveCount(0);
    });
});
