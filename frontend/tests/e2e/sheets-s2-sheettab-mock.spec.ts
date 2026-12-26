import { test, expect, type Page } from "@playwright/test";

/**
 * S2 FE integration: the sheet tab's cell editor keys, Format menu and formula bar, on the e2e harness page
 * (tests/e2e/harness/sheet-tab.html) with `/api` mocked here. The checks read the ops the grid posts.
 * Opt-in: EGRET_E2E_SHEETS_S2_SHEETTAB_MOCK=1 with Vite on EGRET_E2E_BASE_URL; screenshots only when EGRET_E2E_SHOTS is set.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S2_SHEETTAB_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const HARNESS = "/tests/e2e/harness/sheet-tab.html";

const GUTTER = 46;
const HEADER = 24;
const ROW = 21;
const WIDTHS = [140, 120, 120, 120, 120, 120, 120, 120];

type Op = Record<string, unknown> & { op: string };

async function mockApi(page: Page): Promise<{ posted: Op[][] }> {
  const api = { posted: [] as Op[][] };
  let rev = 1;
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    if (req.method() !== "POST" || !new URL(req.url()).pathname.endsWith("/cells")) {
      return route.fulfill({ status: 404, contentType: "application/json", body: "{}" });
    }
    api.posted.push((req.postDataJSON() as { ops: Op[] }).ops);
    rev += 1;
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ rev, version: rev, changed: [], styles: [], inverse: [], rows: 40, cols: 8, reload: false }) });
  });
  return api;
}

async function cellPoint(page: Page, row: number, col: number) {
  const box = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
  const x = GUTTER + WIDTHS.slice(0, col).reduce((a, b) => a + b, 0) + WIDTHS[col]! / 2;
  return { x: box.x + x, y: box.y + HEADER + row * ROW + ROW / 2 };
}

async function clickCell(page: Page, row: number, col: number, modifiers: ("Shift" | "Control")[] = []) {
  const p = await cellPoint(page, row, col);
  for (const key of modifiers) await page.keyboard.down(key);
  await page.mouse.click(p.x, p.y);
  for (const key of modifiers) await page.keyboard.up(key);
}

async function open(page: Page, theme: "light" | "dark" = "light") {
  await page.setViewportSize({ width: 1240, height: 760 });
  await page.goto(`${HARNESS}?theme=${theme}`);
  // A dev server that has just started builds the page's modules on its first load.
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(300);
}

test.describe("sheet tab cell editor, menu bar, toolbar and formula bar (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_S2_SHEETTAB_MOCK=1");

  test("typing straight after selecting a cell, with no delay, keeps every character", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 8, 3);
    await page.keyboard.type("hello world 123");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([{ op: "set", r: 8, c: 3, input: "hello world 123" }]);
  });

  test("on a slow machine the first key right after the click is kept too", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 20 });
    for (const [n, row] of [3, 6, 9].entries()) {
      // The focus is elsewhere before each click, as when the page has just opened.
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await clickCell(page, row, 3);
      await page.keyboard.type("5");
      await page.keyboard.press("Enter");
      await expect.poll(() => api.posted.length, { timeout: 20_000 }).toBe(n + 1);
      expect(api.posted[n]).toEqual([{ op: "set", r: row, c: 3, input: "5" }]);
    }
  });

  test("a click on a distant cell saves the open draft, and what is typed next goes into the clicked cell", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 0, 0);
    await page.keyboard.type("first");
    await clickCell(page, 14, 5);
    await expect(page.locator('[data-name="cell-editor"]')).toHaveCount(0);
    await page.keyboard.type("second");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.flat()).toEqual([
      { op: "set", r: 0, c: 0, input: "first" },
      { op: "set", r: 14, c: 5, input: "second" },
    ]);
  });

  test("a press in the formula bar takes the open draft over: typing goes on there, and it is saved once", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 8, 3);
    await page.keyboard.type("four");
    const bar = page.getByRole("textbox", { name: "Formula bar" });
    await bar.click();
    await expect(page.locator('[data-name="cell-editor"]')).toHaveCount(0);
    await expect(bar).toHaveValue("four");
    await page.keyboard.press("End");
    await page.keyboard.type("X");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.flat()).toEqual([{ op: "set", r: 8, c: 3, input: "fourX" }]);
    // a press on a row number ends a draft too
    await clickCell(page, 2, 1);
    await page.keyboard.type("five");
    const at = await cellPoint(page, 10, 1);
    const grid = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
    await page.mouse.click(grid.x + 20, at.y);
    await expect.poll(() => api.posted.flat().at(-1)).toEqual({ op: "set", r: 2, c: 1, input: "five" });
  });

  test("a formula that waits for a reference takes the clicked cell, and typing goes on in it", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 0, 0);
    await page.keyboard.type("=1+");
    await clickCell(page, 14, 5);
    await page.waitForTimeout(200);
    await page.keyboard.type("*2");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.flat()).toEqual([{ op: "set", r: 0, c: 0, input: "=1+F15*2" }]);
  });

  test("Alt+Enter puts a newline in the cell; Ctrl+Enter fills the whole selection", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 8, 3);
    await page.keyboard.type("line one");
    await page.keyboard.press("Alt+Enter");
    await page.keyboard.type("line two");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([{ op: "set", r: 8, c: 3, input: "line one\nline two" }]);

    await clickCell(page, 12, 1);
    await clickCell(page, 14, 2, ["Shift"]);
    await page.keyboard.type("x");
    await page.keyboard.press("Control+Enter");
    await expect.poll(() => api.posted.length).toBe(2);
    expect(api.posted[1]).toEqual([{ op: "set_all", range: { r0: 12, c0: 1, r1: 14, c1: 2 }, input: "x" }]);
    await expect(page.getByRole("textbox", { name: "Formula", exact: true })).toHaveCount(0);
  });

  test("the formula bar edits the active cell; Format and Clear formats send their ops", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 3, 2);
    await expect(page.locator('[data-name="sheet-cell-address"]')).toHaveValue("C4");
    const bar = page.getByRole("textbox", { name: "Formula bar" });
    await bar.click();
    await page.keyboard.type("=SUM(1,2)");
    await page.keyboard.press("Enter");
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([{ op: "set", r: 3, c: 2, input: "=SUM(1,2)" }]);
    await expect(page.locator('[data-name="sheet-cell-address"]')).toHaveValue("C5"); // Enter moves down, as in the cell

    await clickCell(page, 3, 2);
    await page.getByRole("button", { name: "Bold" }).click();
    await expect.poll(() => api.posted.length).toBe(2);
    expect(api.posted[1]).toEqual([{ op: "format", range: { r0: 3, c0: 2, r1: 3, c1: 2 }, style: { b: true } }]);
    // The Format menu is grouped: Text holds Italic, Fill colour opens a palette.
    await page.getByRole("menuitem", { name: "Format" }).click();
    await page.getByRole("menuitem", { name: "Text", exact: true }).click();
    await page.getByRole("menuitemcheckbox", { name: "Italic" }).click();
    await expect.poll(() => api.posted.length).toBe(3);
    expect(api.posted[2]).toEqual([{ op: "format", range: { r0: 3, c0: 2, r1: 3, c1: 2 }, style: { i: true } }]);
    await page.getByRole("menuitem", { name: "Format" }).click();
    await page.getByRole("menuitem", { name: "Fill colour" }).click();
    await page.getByRole("gridcell", { name: "#ffff00" }).click();
    await expect.poll(() => api.posted.length).toBe(4);
    expect(api.posted[3]).toEqual([{ op: "format", range: { r0: 3, c0: 2, r1: 3, c1: 2 }, style: { fill: "#ffff00" } }]);
    await page.getByRole("menuitem", { name: "Format" }).click();
    await page.getByRole("menuitem", { name: "Clear formatting" }).click();
    await expect.poll(() => api.posted.length).toBe(5);
    expect(api.posted[4]).toEqual([{ op: "clear", range: { r0: 3, c0: 2, r1: 3, c1: 2 }, what: "formats" }]);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/sheet-tab-formula-bar-format.png` });
  });
});
