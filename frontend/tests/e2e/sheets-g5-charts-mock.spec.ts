import { createRequire } from "node:module";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { SheetObject, SheetTab } from "../../src/api/generated/model";
import { FakeObjectsServer } from "../../src/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";
import { SOURCE, mock, ops } from "./sheetsG3Mock";

/**
 * Everything a person does to a chart, with the mouse and again with the keyboard alone; what a screen reader finds; and a phone (plan
 * G5 T9), over a mock API with the real grid and chart renderer. Opt-in: EGRET_E2E_SHEETS_G5_MOCK=1 with Vite on EGRET_E2E_BASE_URL;
 * EGRET_E2E_FIREFOX=1 for the second browser.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G5_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const AXE = createRequire(import.meta.url).resolve("axe-core/axe.min.js");
const spec = { metrics: ["sum:amount"], dimensions: ["region"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} };
const viz = { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec, settings: { "cartesian.yMetrics": ["sum:amount"], "cartesian.xAxis": "region" } } };
type Chart = Extract<SheetObject, { type: "chart" }>;
const chart = (id: string, name: string, r: number, c: number, w = 360, h = 210): Chart => ({ type: "chart", id, name, anchor: { r, c }, px: { w, h }, viz }) as unknown as Chart;
const table = { type: "table", id: "o1", name: "Orders", anchor: { r: 1, c: 0 }, size: { rows: 6, cols: 3 }, source: SOURCE } as SheetObject;
const sheet = (key: string, name: string, objects: SheetObject[] = []): SheetTab => ({ key, name, kind: "sheet", objects });
/** The table the charts read, on a sheet of its own. */
const DATA = sheet("t", "Data", [{ ...table, fill_sheet: true, anchor: { r: 0, c: 0 } } as SheetObject]);
const ANSWER = { columns: [{ name: "region", type: "varchar" }, { name: "sum:amount", type: "double" }], rows: [["North", 6300], ["South", 5900], ["East", 6100]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-28T00:00:00Z" };

async function open(page: Page, tabs: SheetTab[], { theme = "light", boards = [] as object[], late = 0 } = {}) {
  await page.addInitScript(t => localStorage.setItem("egret-theme", t), theme);
  await page.emulateMedia({ colorScheme: theme as "light" | "dark", reducedMotion: "reduce" });
  const server = new FakeObjectsServer({ schema: 2, active_tab: tabs[0]!.key, tabs });
  await mock(page, server, path => (path === `${WB_URL}/dashboards` ? { status: 200, body: { items: boards } } : path.endsWith("/viz/run") ? { status: 200, body: ANSWER } : null));
  if (late > 0) await page.route(u => u.pathname.endsWith("/viz/run"), async route => {
    await new Promise(r => setTimeout(r, late));
    await route.fallback();
  });
  await page.goto(`/explore/${WS}/sheets/${WORKBOOK}`);
  return server;
}
const box = (page: Page, id: string) => page.locator(`[data-object-id="${id}"]`);
const frame = (page: Page, id: string) => box(page, id).locator('[data-name="chart-object"]');
const drawn = (page: Page, id: string) => expect(box(page, id).getByRole("img", { name: /chart of/i }).first()).toBeVisible({ timeout: 60_000 });
const nameBox = (page: Page) => page.getByRole("textbox", { name: "Name box" });
const said = (page: Page) => page.locator('[data-name="chart-live"]');
const goTo = async (page: Page, name: string) => {
  await nameBox(page).fill(name);
  await nameBox(page).press("Enter");
};
const placeOf = (server: FakeObjectsServer, id: string) => {
  const o = server.objects.find(x => x.id === id) as Chart | undefined;
  return o === undefined ? null : [o.anchor.r, o.anchor.c, o.px.w, o.px.h];
};
const charts = (server: FakeObjectsServer) => server.objects.filter(o => o.type === "chart").map(o => o.id);
const undo = (page: Page) => page.getByRole("button", { name: "Undo", exact: true }).click();
/** Undoes until nothing is left to undo; each step waits for its answer. */
async function undoAll(page: Page, server: FakeObjectsServer): Promise<number> {
  const button = page.getByRole("button", { name: "Undo", exact: true });
  for (let n = 0; ; n++) {
    await page.waitForTimeout(400);
    if ((await button.getAttribute("aria-disabled")) === "true" || (await button.isDisabled())) return n;
    const before = server.rev;
    await undo(page);
    await expect.poll(() => server.rev, { message: `undo ${n + 1} is saved` }).toBeGreaterThan(before);
  }
}
/** A menu moves the focus in a timer after an arrow key, and a busy page runs it late: each key waits for the move before the next. */
async function arrowTo(page: Page, item: Locator) {
  await expect(page.locator('[role="menu"]:focus, [role="menu"] :focus')).toHaveCount(1);
  for (let i = 0; i < 14 && !(await item.evaluate(e => e === document.activeElement)); i++) {
    const was = await page.evaluateHandle(() => document.activeElement);
    await page.keyboard.press("ArrowDown");
    await page.waitForFunction(e => document.activeElement !== e, was);
  }
  await expect(item).toBeFocused();
}
async function serious(page: Page, of: string) {
  await page.addScriptTag({ path: AXE });
  return page.evaluate(async where => {
    const axe = (window as unknown as { axe: { run: (c: unknown, o: object) => Promise<{ violations: { id: string; impact: string; nodes: { html: string }[] }[] }> } }).axe;
    const { violations } = await axe.run(where, { resultTypes: ["violations"] });
    return violations.filter(v => v.impact === "serious" || v.impact === "critical").map(v => `${v.id}: ${v.nodes.map(n => n.html.slice(0, 160)).join(" | ")}`);
  }, of);
}

test.describe("Sheets G5: the whole way of a chart", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G5_MOCK=1");
  test.use({ viewport: { width: 1440, height: 900 } });
  test.setTimeout(150_000);
  const start = () => [sheet("s1", "Plan", [table, chart("c1", "Returns", 12, 0)])];

  test("with the mouse: insert, drag, resize, stack, edit, own sheet, back, and undo everything", async ({ page }) => {
    const server = await open(page, start());
    await drawn(page, "c1");
    const first = JSON.stringify(server.workbook.doc.tabs);
    await goTo(page, "Orders");
    await page.getByRole("menuitem", { name: "Insert", exact: true }).click();
    await page.getByRole("menuitem", { name: "Chart", exact: true }).click();
    await expect.poll(() => charts(server).length).toBe(2);
    const id = charts(server).find(c => c !== "c1")!;
    await expect(page.getByText("You are editing")).toBeVisible();
    await page.getByRole("complementary", { name: "Chart" }).getByRole("button", { name: /^Close/ }).click();
    await page.waitForTimeout(500);
    const drag = async (from: { x: number; y: number }, dx: number, dy: number) => {
      await page.mouse.move(from.x, from.y);
      await page.mouse.down();
      await page.mouse.move(from.x + dx / 2, from.y + dy / 2, { steps: 5 });
      await page.mouse.move(from.x + dx, from.y + dy, { steps: 5 });
      await page.mouse.up();
    };
    const was = placeOf(server, id)!;
    let b = (await box(page, id).boundingBox())!;
    await drag({ x: b.x + 90, y: b.y + 12 }, 0, 63);
    await expect.poll(() => placeOf(server, id)).toEqual([was[0]! + 3, was[1], was[2], was[3]]);
    b = (await box(page, id).boundingBox())!;
    await drag({ x: b.x + b.width - 1, y: b.y + b.height - 1 }, -40, -30);
    await expect.poll(() => placeOf(server, id)).toEqual([was[0]! + 3, was[1], was[2]! - 40, was[3]! - 30]);
    const item = async (name: string) => {
      await box(page, id).getByRole("button", { name: /^Actions for/ }).click();
      await page.getByRole("menuitem", { name, exact: true }).click();
    };
    await item("Send to back");
    await expect.poll(() => charts(server)).toEqual([id, "c1"]);
    const pane = page.getByRole("complementary", { name: "Chart" });
    await item("Edit chart");
    await pane.getByRole("textbox", { name: "Title" }).fill("Revenue by region");
    await expect.poll(() => (server.objects.find(o => o.id === id) as Chart).name).toBe("Revenue by region");
    await pane.getByRole("button", { name: "Close panel" }).click();
    await item("Move to own sheet");
    await expect(page.locator('[data-name="chart-sheet"]')).toBeVisible();
    await item("Move back to Plan");
    await expect(page.locator('[data-name="sheet-tab-grid"]')).toBeVisible();
    await expect(frame(page, id)).toBeFocused();
    expect(await undoAll(page, server)).toBeGreaterThanOrEqual(7);
    expect(JSON.stringify(server.workbook.doc.tabs)).toBe(first);
  });

  test("by keyboard only: insert, move, resize, stack, edit, copy, own sheet, back, delete, and undo everything", async ({ page }) => {
    const server = await open(page, start());
    await drawn(page, "c1");
    const first = JSON.stringify(server.workbook.doc.tabs);
    const press = async (...keys: string[]) => {
      for (const k of keys) await page.keyboard.press(k);
    };
    // The mouse is not used from here on.
    await nameBox(page).focus();
    await page.keyboard.type("Orders");
    await press("Enter");
    await expect(page.locator('[data-object-id="o1"] :focus')).toHaveCount(1);
    await press("Alt+Shift+I");
    await arrowTo(page, page.getByRole("menuitem", { name: "Chart", exact: true }));
    await press("Enter");
    await expect.poll(() => charts(server).length).toBe(2);
    const id = charts(server).find(c => c !== "c1")!;
    await nameBox(page).focus();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Chart 1");
    await press("Enter");
    await expect(frame(page, id)).toBeFocused();
    await page.waitForTimeout(600);
    const was = placeOf(server, id)!;
    const sent = ops(server).length;
    // Held: many presses, one save.
    await page.keyboard.down("ArrowDown");
    await page.waitForTimeout(30);
    for (let i = 0; i < 4; i++) await page.keyboard.down("ArrowDown");
    await page.keyboard.up("ArrowDown");
    await press("ArrowRight");
    await expect.poll(() => placeOf(server, id)).toEqual([was[0]! + 5, was[1]! + 1, was[2], was[3]]);
    expect(ops(server).length).toBe(sent + 1);
    await expect(said(page)).toHaveText(/^Moved to [A-Z]+\d+$/);
    await press("Shift+ArrowLeft", "Shift+ArrowUp");
    await expect.poll(() => placeOf(server, id)![2]).toBeLessThan(was[2]!);
    await expect(said(page)).toHaveText(/^Resized to \d+ × \d+$/);
    await expect(frame(page, id)).toBeFocused();
    const item = async (name: string) => {
      await press("Shift+F10");
      await arrowTo(page, page.getByRole("menuitem", { name, exact: true }));
      await press("Enter");
    };
    await item("Send to back");
    await expect.poll(() => charts(server)).toEqual([id, "c1"]);
    await expect(frame(page, id)).toBeFocused();
    await press("ControlOrMeta+d");
    await expect.poll(() => charts(server).length).toBe(3);
    await item("Bring to front");
    await expect.poll(() => charts(server).at(-1)).toBe(id);
    await expect(frame(page, id)).toBeFocused();
    await press("Enter");
    const pane = page.getByRole("complementary", { name: "Chart" });
    await expect(pane).toBeVisible();
    await pane.getByRole("textbox", { name: "Title" }).focus();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Revenue by region");
    await expect.poll(() => (server.objects.find(o => o.id === id) as Chart).name).toBe("Revenue by region");
    await nameBox(page).focus();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Revenue by region");
    await press("Enter");
    await expect(frame(page, id)).toBeFocused();
    await item("Move to own sheet");
    await expect(page.locator('[data-name="chart-sheet"]')).toBeVisible();
    await expect(frame(page, id)).toBeFocused();
    await item("Move back to Plan");
    await expect(page.locator('[data-name="sheet-tab-grid"]')).toBeVisible();
    await expect(frame(page, id)).toBeFocused();
    await press("Delete");
    await expect(box(page, id)).toHaveCount(0);
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas:focus')).toHaveCount(1);
    expect(await undoAll(page, server)).toBeGreaterThanOrEqual(10);
    expect(JSON.stringify(server.workbook.doc.tabs)).toBe(first);
  });

  test("Tab goes through the charts, also to one far away, and back to the cells", async ({ page }) => {
    await open(page, [sheet("s1", "Plan", [chart("c1", "One", 2, 1), chart("far", "Far", 80, 14), chart("c2", "Two", 2, 6)]), DATA]);
    await drawn(page, "c1");
    await goTo(page, "One");
    await expect(frame(page, "c1")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(frame(page, "c2")).toBeFocused();
    await expect(frame(page, "c2")).toHaveAttribute("data-selected", "true");
    await page.keyboard.press("Tab");
    await expect(frame(page, "far")).toBeFocused();
    await expect(frame(page, "far")).toBeInViewport({ ratio: 0.9 });
    // It stays in view as the keys move it away.
    for (let i = 0; i < 6; i++) await page.keyboard.press("ArrowDown");
    await expect(page.getByText("You are editing")).toBeVisible();
    await expect(frame(page, "far")).toBeInViewport({ ratio: 0.9 });
    await page.keyboard.press("Tab");
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas:focus')).toHaveCount(1);
    await expect(nameBox(page)).toHaveValue("O87");
    await goTo(page, "One");
    await expect(frame(page, "c1")).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(nameBox(page)).toHaveValue("B3");
  });

  for (const theme of ["light", "dark"])
    test(`${theme}: no serious axe finding on the sheet, in the menu, the data and the shortcuts; each frame says what it is`, async ({ page }) => {
      const server = await open(page, [sheet("s1", "Plan", [table, chart("c1", "Revenue by region", 2, 4), chart("c2", "Returns", 16, 4)])], { theme });
      await drawn(page, "c1");
      await expect(page.getByRole("group", { name: "Revenue by region, bar chart, at E3, 1 of 2" })).toBeVisible();
      await expect(page.getByRole("group", { name: "Returns, bar chart, at E17, 2 of 2" })).toBeVisible();
      await goTo(page, "Revenue by region");
      await expect(frame(page, "c1")).toBeFocused();
      await page.waitForTimeout(600);
      expect(await serious(page, '[data-name="object-layer"]')).toEqual([]);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-selected-${theme}.png` });
      await page.keyboard.press("Shift+F10");
      await expect(page.getByRole("menu")).toBeVisible();
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-menu-${theme}.png` });
      expect(await serious(page, '[role="menu"]')).toEqual([]);
      await page.getByRole("menuitem", { name: "Show data" }).click();
      const data = page.getByRole("dialog", { name: "Data of Revenue by region" });
      await expect(data.getByRole("columnheader")).toHaveText(["region", "Sum of amount"]);
      await expect(data.getByRole("row")).toHaveCount(4);
      expect(await serious(page, '[role="dialog"]')).toEqual([]);
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-data-${theme}.png` });
      await page.keyboard.press("Escape");
      await expect(frame(page, "c1")).toBeFocused();
      await page.keyboard.press("ControlOrMeta+/");
      const keys = page.getByRole("dialog", { name: "Keyboard shortcuts" });
      await expect(keys.getByRole("table", { name: "On a selected chart" })).toBeAttached();
      expect(await serious(page, '[role="dialog"]')).toEqual([]);
      if (SHOTS) {
        await keys.getByRole("table", { name: "On a selected chart" }).scrollIntoViewIfNeeded();
        await page.screenshot({ path: `${SHOTS}/t9-keys-${theme}.png` });
      }
      await page.keyboard.press("Escape");
      await expect(frame(page, "c1")).toBeFocused();
      expect(ops(server)).toEqual([]);
    });

  test("a chart that is still loading says so to whoever comes to it, and once when it is there", async ({ page }) => {
    await open(page, [sheet("s1", "Plan", [chart("c1", "Slow", 2, 1)]), DATA], { late: 5000 });
    await expect(box(page, "c1")).toContainText("Calculating…", { timeout: 60_000 });
    await goTo(page, "Slow");
    await expect(frame(page, "c1")).toBeFocused();
    await expect(frame(page, "c1")).toHaveAccessibleDescription(/^Calculating…/);
    await drawn(page, "c1");
    await expect(frame(page, "c1")).toHaveAccessibleDescription("");
  });

  test("on half of a screen at 200 %: the keys, the menu and the data fit", async ({ page }) => {
    await page.setViewportSize({ width: 720, height: 450 });
    const server = await open(page, [sheet("s1", "Plan", [chart("c1", "One", 1, 1)]), DATA]);
    await drawn(page, "c1");
    await goTo(page, "One");
    await page.keyboard.press("ArrowDown");
    await expect.poll(() => placeOf(server, "c1")![0]).toBe(2);
    await page.keyboard.press("Shift+F10");
    for (const name of ["Edit chart", "Delete"]) {
      await page.getByRole("menuitem", { name }).scrollIntoViewIfNeeded();
      await expect(page.getByRole("menuitem", { name })).toBeInViewport({ ratio: 1 });
    }
    await page.getByRole("menuitem", { name: "Show data" }).click();
    await expect(page.getByRole("dialog").getByRole("cell").first()).toBeInViewport();
    await expect(page.getByRole("button", { name: "Close" })).toBeInViewport({ ratio: 1 });
  });

  test.describe("390 px", () => {
    test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });
    for (const theme of ["light", "dark"])
      test(`${theme}: a writer: no chart wider than the screen, a tap opens one over all of it, and the editor opens from its menu`, async ({ page }) => {
        const server = await open(page, [sheet("s1", "Plan", [chart("c1", "Revenue by region", 2, 0, 900, 300), chart("c2", "Returns", 40, 0)]), DATA], { theme });
        await drawn(page, "c1");
        const b = (await box(page, "c1").boundingBox())!;
        expect(b.x).toBeGreaterThanOrEqual(0);
        expect(b.x + b.width).toBeLessThanOrEqual(390);
        await expect(page.locator("[data-grip]")).toHaveCount(0);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-390-${theme}.png` });
        await page.mouse.move(b.x + 100, b.y + 150);
        await page.mouse.down();
        await page.mouse.move(b.x + 100, b.y + 250, { steps: 4 });
        await page.mouse.up();
        await page.keyboard.press("Escape");
        await box(page, "c1").tap({ position: { x: 150, y: 150 } });
        const full = page.getByRole("dialog", { name: "Revenue by region" });
        await expect(full.getByRole("img", { name: /chart of/i }).first()).toBeVisible();
        const f = (await full.boundingBox())!;
        expect([f.x, f.y, f.width, f.height]).toEqual([0, 0, 390, 844]);
        await page.waitForTimeout(500);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-390-full-${theme}.png` });
        expect(await serious(page, '[role="dialog"]')).toEqual([]);
        await full.getByRole("button", { name: "Close" }).click();
        await expect(full).toHaveCount(0);
        await box(page, "c1").getByRole("button", { name: "Actions for Revenue by region" }).tap();
        await page.getByRole("menuitem", { name: "Edit chart" }).tap();
        const editor = page.getByRole("complementary", { name: "Chart" });
        await expect(editor.getByRole("button", { name: /Chart type/ })).toBeVisible();
        const e = (await editor.boundingBox())!;
        expect([e.x, e.width]).toEqual([0, 390]);
        await page.waitForTimeout(500);
        if (SHOTS) await page.screenshot({ path: `${SHOTS}/t9-390-editor-${theme}.png` });
        expect(await serious(page, 'aside[aria-label="Chart"]')).toEqual([]);
        expect(ops(server)).toEqual([]);
      });

    test("a finger that moves over a chart scrolls the sheet and opens nothing", async ({ page, browserName }) => {
      test.skip(browserName !== "chromium", "real touches are sent through the DevTools protocol");
      await open(page, [sheet("s1", "Plan", [chart("c1", "Revenue by region", 2, 0, 900, 400)]), DATA]);
      await drawn(page, "c1");
      const b = (await box(page, "c1").boundingBox())!;
      const cdp = await page.context().newCDPSession(page);
      const at = (y: number) => [{ x: b.x + 150, y }];
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(b.y + 300) });
      for (let i = 1; i <= 8; i++) await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(b.y + 300 - i * 20) });
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect.poll(() => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().evaluate(e => e.scrollTop)).toBeGreaterThan(80);
      await page.waitForTimeout(300);
      await expect(page.getByRole("dialog")).toHaveCount(0);
      expect(await page.evaluate(() => document.scrollingElement!.scrollTop)).toBe(0);
    });
  });
});
