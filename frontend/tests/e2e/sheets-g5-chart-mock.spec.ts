import { expect, test, type Page } from "@playwright/test";
import { FakeSheetsServer, WORKBOOK, WS, type Reply } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetObject } from "../../src/api/generated/model";
import { FakeObjectsServer } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { SOURCE, mock, ops } from "./sheetsG3Mock";

/**
 * Charts that float on a sheet (plan G5 T6), over a mock API with the real grid and the real chart renderer.
 * Opt-in: EGRET_E2E_SHEETS_G5_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G5_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
const chart = (id: string, name: string, r: number, c: number, w = 480, h = 300, viz_type = "bar"): SheetObject =>
  ({ type: "chart", id, name, anchor: { r, c }, px: { w, h }, viz: { source: { tab: "o1" }, viz_type, filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region", "pie.metric": "sum:amount", "pie.dimensions": ["region"] } } } }) as never;
const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const ANSWER = { columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }], rows: [["North", 6300], ["South", 5900], ["East", 6100]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-27T00:00:00Z" };
const box = (page: Page, id: string) => page.locator(`[data-object-id="${id}"]`);
const scroller = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();

interface Options { objects: SheetObject[]; frozen?: number; zoom?: number; theme?: "light" | "dark"; run?: (id: string) => Reply }
async function open(page: Page, { objects, frozen = 0, zoom = 100, theme = "light", run = () => ({ status: 200, body: ANSWER }) }: Options) {
  await page.addInitScript(([t, z]) => {
    localStorage.setItem("egret-theme", t as string);
    localStorage.setItem("egret.sheets.zoom", String(z));
  }, [theme, zoom] as const);
  await page.emulateMedia({ colorScheme: theme });
  const server: FakeSheetsServer = new FakeObjectsServer();
  server.sheetSnapshot = { rows: 200, cols: 40, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: { "2": 90 }, row_heights: { "3": 40 }, frozen: { rows: 0, columns: frozen }, truncated: false, merges: [] };
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }] } };
  await mock(page, server, path => {
    const id = /\/tabs\/([^/]+)\/viz\/run$/.exec(path)?.[1];
    return id === undefined ? null : run(id);
  });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  await expect(scroller(page)).toBeVisible({ timeout: 60_000 });
  return server;
}
/** Where the corner of a cell is on screen, from the sizes the sheet draws with. */
async function corner(page: Page, r: number, c: number, zoom: number, frozen: number) {
  return page.evaluate(([row, col, z, fixed]) => {
    const el = document.querySelector<HTMLElement>('[data-name="sheet-tab-grid"] .dvn-scroller')!;
    const at = el.getBoundingClientRect();
    const px = (n: number) => Math.round(n * z!);
    let x = px(46);
    for (let i = 0; i < col!; i++) x += px(i === 2 ? 90 : 120);
    let y = px(24);
    for (let i = 0; i < row!; i++) y += px(i === 3 ? 40 : 21);
    return { x: at.left + x - (col! < fixed! ? 0 : el.scrollLeft), y: at.top + y - el.scrollTop };
  }, [r, c, zoom, frozen] as const);
}

test.describe("Sheets G5: charts on a sheet", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G5_MOCK=1");
  test.use({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  test.setTimeout(120_000);

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: two charts overlap each other and a table; the menu opens; the states read well`, async ({ page }) => {
      await open(page, { objects: [table, chart("c1", "Revenue by region", 3, 1), chart("c2", "Share of revenue with a very long name that does not fit in its bar", 9, 4, 420, 280, "pie"), chart("c3", "No access", 2, 8, 300, 160), chart("c4", "Empty", 11, 8, 300, 160)], theme, run: id => (id === "c3" ? { status: 403, body: { error: "no", code: "source_forbidden", object: "x" } } : { status: 200, body: id === "c4" ? { ...ANSWER, rows: [] } : ANSWER }) });
      await expect(box(page, "c1").locator("canvas, svg").first()).toBeVisible({ timeout: 60_000 });
      await expect(box(page, "c2").locator("canvas, svg").first()).toBeVisible();
      await expect(box(page, "c3")).toContainText("You don't have access to the data behind this chart.");
      await expect(box(page, "c4")).toContainText("No data for this chart.");
      // The last of the list is on top where the two meet.
      const b = (await box(page, "c2").boundingBox())!;
      expect(await page.evaluate(([x, y]) => document.elementFromPoint(x!, y!)?.closest("[data-object-id]")?.getAttribute("data-object-id"), [b.x + 20, b.y + 40])).toBe("c2");
      await page.waitForTimeout(800);
      await box(page, "c1").locator('[data-name="chart-bar"]').click({ position: { x: 60, y: 12 } });
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g5-charts-${theme}.png` });
      await box(page, "c1").getByRole("button", { name: "Actions for Revenue by region" }).click();
      await expect(page.getByRole("menuitem", { name: "Bring to front" })).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g5-chart-menu-${theme}.png` });
    });

  for (const { zoom, frozen } of [{ zoom: 100, frozen: 0 }, { zoom: 75, frozen: 2 }, { zoom: 150, frozen: 2 }])
    test(`the corner stays on its cell while the sheet scrolls: ${zoom} %, ${frozen} frozen columns`, async ({ page }) => {
      await open(page, { objects: [chart("c1", "One", 6, 4), chart("c2", "Fixed", 12, 1, 200, 120)], zoom, frozen });
      const z = zoom / 100;
      await expect(box(page, "c1")).toBeVisible({ timeout: 60_000 });
      for (const [left, top] of [[0, 0], [37, 53], [180, 95], [411, 11]] as const) {
        await scroller(page).evaluate((e, to) => e.scrollTo(to[0]!, to[1]!), [left, top]);
        await page.evaluate(() => new Promise<void>(r => requestAnimationFrame(() => requestAnimationFrame(() => r()))));
        for (const [id, r, c, w, h] of [["c1", 6, 4, 480, 300], ["c2", 12, 1, 200, 120]] as const) {
          const want = await corner(page, r, c, z, frozen);
          const got = await box(page, id).evaluate(e => { const b = e.getBoundingClientRect(); return { x: b.left, y: b.top, w: b.width, h: b.height }; });
          expect(Math.abs(got.x - want.x), `${id} x at ${left},${top}`).toBeLessThanOrEqual(1);
          expect(Math.abs(got.y - want.y), `${id} y at ${left},${top}`).toBeLessThanOrEqual(1);
          expect([got.w, got.h]).toEqual([Math.round(w * z), Math.round(h * z)]);
        }
      }
      // A chart that scrolls goes under the row numbers and the frozen columns.
      if (frozen > 0) {
        const edge = await corner(page, 0, frozen, z, frozen + 1);
        const pane = await box(page, "c1").evaluate(e => e.parentElement!.getBoundingClientRect().left);
        expect(Math.abs(pane - edge.x)).toBeLessThanOrEqual(1);
      }
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g5-align-${zoom}.png` });
    });

  test("the wheel over a chart scrolls the sheet, not the page", async ({ page }) => {
    await open(page, { objects: [chart("c1", "One", 6, 2)] });
    await expect(box(page, "c1").locator("canvas, svg").first()).toBeVisible({ timeout: 60_000 });
    const b = (await box(page, "c1").boundingBox())!;
    await page.mouse.move(b.x + 200, b.y + 150);
    await page.mouse.wheel(0, 120);
    await expect.poll(() => scroller(page).evaluate(e => e.scrollTop)).toBeGreaterThan(40);
    expect(await page.evaluate(() => document.scrollingElement!.scrollTop)).toBe(0);
  });

  test("with the mouse: a click selects, a drag moves by cells, a corner sizes by pixels, and each is one change", async ({ page }) => {
    const server = await open(page, { objects: [chart("c1", "One", 2, 2, 480, 240)] });
    await expect(box(page, "c1").locator("canvas, svg").first()).toBeVisible({ timeout: 60_000 });
    const b = (await box(page, "c1").boundingBox())!;
    const drag = async (x: number, y: number, dx: number, dy: number, shot?: string) => {
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + dx / 2, y + dy / 2, { steps: 5 });
      await page.mouse.move(x + dx, y + dy, { steps: 5 });
      if (SHOTS && shot) await page.screenshot({ path: `${SHOTS}/${shot}.png` });
      await page.mouse.up();
    };
    await page.mouse.click(b.x + 200, b.y + 150);
    await expect(page.getByRole("textbox", { name: "Name box" })).toHaveValue("One");
    await expect(box(page, "c1").locator('[data-name="chart-object"]')).toHaveAttribute("data-selected", "true");
    expect(ops(server)).toEqual([]);
    await drag(b.x + 200, b.y + 150, 125, 45, "g5-drag");
    await expect.poll(() => ops(server)).toEqual([{ op: "object_move", id: "c1", anchor: { r: 4, c: 3 } }]);
    // The bar that says who is editing has come in above the sheet.
    await expect(page.getByText("You are editing")).toBeVisible();
    const now = (await box(page, "c1").boundingBox())!;
    await drag(now.x + now.width - 1, now.y + now.height - 1, 33, 27);
    await expect.poll(() => ops(server).length).toBe(2);
    expect(ops(server)[1]).toEqual({ op: "object_resize", id: "c1", px: { w: 513, h: 267 } });
  });

  for (const theme of ["light", "dark"] as const)
    test(`${theme}: Insert > Chart beside the table it reads, then its editor (T7)`, async ({ page }) => {
      const server = await open(page, { objects: [table], theme });
      const nameBox = page.getByRole("textbox", { name: "Name box" });
      await expect(box(page, "o1").locator("canvas").first()).toBeVisible({ timeout: 60_000 });
      await nameBox.fill("Orders");
      await nameBox.press("Enter");
      await expect(page.locator('[data-object-id="o1"] :focus')).toHaveCount(1);
      await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
      await page.getByRole("menuitem", { name: "Chart", exact: true }).click();
      await expect.poll(() => ops(server).length).toBe(1);
      expect(ops(server)[0]).toMatchObject({ op: "object_insert", object: { type: "chart", name: "Chart 1", anchor: { r: 1, c: 3 }, px: { w: 480, h: 300 }, viz: { source: { tab: "o1" } } } });
      const made = page.locator('[data-object-type="chart"]');
      const pane = page.getByRole("complementary", { name: "Chart" });
      await expect(pane.getByRole("textbox", { name: "Title" })).toHaveValue("Chart 1");
      await expect(pane.getByRole("combobox", { name: "Chart source" })).toHaveText("Orders");
      await expect(made).toBeInViewport({ ratio: 0.9 });
      // It scrolls no further than the chart needs: most of the table it reads stays beside it.
      await expect.poll(() => scroller(page).evaluate(e => e.scrollLeft)).toBeLessThan(120);
      await page.waitForTimeout(600);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g5-insert-${theme}.png` });
      await pane.getByRole("textbox", { name: "Title" }).fill("Revenue by region");
      await expect.poll(() => ops(server).filter(o => o.op === "object_update").length).toBe(1);
      await expect(made).toContainText("Revenue by region");
      await pane.getByRole("button", { name: "Chart type: Bar" }).click();
      await page.getByRole("option", { name: /^Line/ }).click();
      await expect(pane.getByRole("button", { name: "Chart type: Line" })).toBeVisible();
      await expect.poll(() => ops(server).filter(o => o.op === "object_update").length).toBe(2);
      await page.waitForTimeout(600);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/g5-editor-${theme}.png` });
      // A cell closes it; the chart is then only selected with a click, and a double click opens it again.
      await nameBox.fill("A20");
      await nameBox.press("Enter");
      await expect(pane).toHaveCount(0);
      await made.locator('[data-name="chart-bar"]').click({ position: { x: 60, y: 12 } });
      await expect(pane).toHaveCount(0);
      await made.locator('[data-name="chart-bar"]').dblclick({ position: { x: 60, y: 12 } });
      await expect(pane).toBeVisible();
      expect(await page.evaluate(() => getSelection()?.toString() ?? "")).toBe("");
    });
});
