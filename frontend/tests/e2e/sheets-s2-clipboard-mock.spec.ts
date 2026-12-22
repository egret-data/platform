import { test, expect, type Page } from "@playwright/test";

/**
 * S2 F5: copy/paste, cut/move, the fill handle and Ctrl+D in a sheet tab, on the e2e harness page
 * (tests/e2e/harness/sheet-tab.html) with `/api` mocked here. The checks read the ops the grid posts.
 * Opt-in: EGRET_E2E_SHEETS_S2_CLIPBOARD_MOCK=1 with Vite on EGRET_E2E_BASE_URL; screenshots only when EGRET_E2E_SHOTS is set.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S2_CLIPBOARD_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const HARNESS = "/tests/e2e/harness/sheet-tab.html";

const GUTTER = 46;
const HEADER = 24;
const ROW = 21;
const WIDTHS = [140, 100, 100, 100, 100, 100, 100, 100];

type Op = Record<string, unknown> & { op: string };

interface Api {
  posted: Op[][];
  /** The next POST answers this instead of 200. */
  refuse: { status: number; code: string; error: string } | null;
}

async function mockApi(page: Page): Promise<Api> {
  const api: Api = { posted: [], refuse: null };
  let rev = 1;
  await page.route(u => u.pathname.startsWith("/api/"), async route => {
    const req = route.request();
    if (req.method() !== "POST" || !new URL(req.url()).pathname.endsWith("/cells")) {
      return route.fulfill({ status: 404, contentType: "application/json", body: "{}" });
    }
    const body = req.postDataJSON() as { ops: Op[] };
    api.posted.push(body.ops);
    if (api.refuse !== null) {
      const { status, ...rest } = api.refuse;
      api.refuse = null;
      return route.fulfill({ status, contentType: "application/json", body: JSON.stringify(rest) });
    }
    rev += 1;
    const reply = { rev, version: rev, changed: [], styles: [], inverse: [], rows: 40, cols: 8, reload: false };
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(reply) });
  });
  return api;
}

/** The centre of a cell, in page coordinates. */
async function cellPoint(page: Page, row: number, col: number) {
  const box = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
  const x = GUTTER + WIDTHS.slice(0, col).reduce((a, b) => a + b, 0) + WIDTHS[col]! / 2;
  return { x: box.x + x, y: box.y + HEADER + row * ROW + ROW / 2 };
}

/** The fill handle of a cell: its bottom-right corner. */
async function handlePoint(page: Page, row: number, col: number) {
  const p = await cellPoint(page, row, col);
  return { x: p.x + WIDTHS[col]! / 2 - 1, y: p.y + ROW / 2 - 1 };
}

async function clickCell(page: Page, row: number, col: number, modifiers: ("Shift" | "Control")[] = []) {
  const p = await cellPoint(page, row, col);
  for (const key of modifiers) await page.keyboard.down(key);
  await page.mouse.click(p.x, p.y);
  for (const key of modifiers) await page.keyboard.up(key);
}

/** A clipboard event on the focused element, as the browser sends for Ctrl+C/X/V; returns what a copy wrote. */
async function clipboardEvent(page: Page, type: "copy" | "cut" | "paste", data: Record<string, string> = {}) {
  return page.evaluate(
    ([kind, items]) => {
      const dt = new DataTransfer();
      for (const [k, v] of Object.entries(items)) dt.setData(k, v);
      const target = document.activeElement ?? document.body;
      target.dispatchEvent(new ClipboardEvent(kind, { clipboardData: dt, bubbles: true, cancelable: true }));
      return { text: dt.getData("text/plain"), html: dt.getData("text/html") };
    },
    [type, data] as const,
  );
}

async function open(page: Page, theme: "light" | "dark" = "light") {
  await page.setViewportSize({ width: 1240, height: 760 });
  await page.goto(`${HARNESS}?theme=${theme}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(300);
}

test.describe("sheet tab clipboard and fill handle (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_S2_CLIPBOARD_MOCK=1");

  test("copy writes the Egret origin; paste back sends a copy op", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 1, 1);
    await clickCell(page, 2, 2, ["Shift"]);
    const copied = await clipboardEvent(page, "copy");
    expect(copied.html).toContain('data-egret-ws="acme"');
    expect(copied.html).toContain('data-egret-range="1,1,2,2"');
    expect(copied.text.split(/\r?\n/)[0]).toBe("1250.5\t2501");
    await clickCell(page, 10, 4);
    await clipboardEvent(page, "paste", { "text/plain": copied.text, "text/html": copied.html });
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([
      { op: "copy", src: { tab: "t1", range: { r0: 1, c0: 1, r1: 2, c1: 2 } }, dst: { r0: 10, c0: 4, r1: 11, c1: 5 }, mode: "all" },
    ]);
  });

  test("an Excel paste keeps numbers and Vietnamese text; one value fills a larger selection", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 12, 0);
    const html =
      '<html xmlns:x="urn:schemas-microsoft-com:office:excel"><body><table><tr><td>Thành phố Hồ Chí Minh</td>' +
      '<td x:num="1234.5" style="mso-number-format:\'0\\.00\'">1234.50</td></tr></table></body></html>';
    await clipboardEvent(page, "paste", { "text/plain": "Thành phố Hồ Chí Minh\t1234.50", "text/html": html });
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]![0]).toEqual({ op: "set_range", r: 12, c: 0, inputs: [["Thành phố Hồ Chí Minh", "1234.5"]] });

    await clickCell(page, 14, 1);
    await clickCell(page, 16, 2, ["Shift"]);
    await clipboardEvent(page, "paste", { "text/plain": "7" });
    await expect.poll(() => api.posted.length).toBe(2);
    expect(api.posted[1]![0]).toEqual({ op: "set_range", r: 14, c: 1, inputs: [["7", "7"], ["7", "7"], ["7", "7"]] });
  });

  test("a paste over 100,000 cells says so and sends nothing", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 1, 1);
    const big = Array.from({ length: 10_100 }, () => Array.from({ length: 10 }, () => "1").join("\t")).join("\n");
    await clipboardEvent(page, "paste", { "text/plain": big });
    await expect(page.locator('[data-name="sheet-clipboard-notice"]')).toContainText("100,000");
    await page.waitForTimeout(300);
    expect(api.posted).toHaveLength(0);
  });

  test("cut shows a marquee, the paste sends move and ends it", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 1, 0);
    await clickCell(page, 3, 1, ["Shift"]);
    const cut = await clipboardEvent(page, "cut");
    await clickCell(page, 20, 3);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-cut-marquee-light.png` });
    await clipboardEvent(page, "paste", { "text/plain": cut.text, "text/html": cut.html });
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([{ op: "move", src: { tab: "t1", range: { r0: 1, c0: 0, r1: 3, c1: 1 } }, dst: { r: 20, c: 3 } }]);
    // The marquee ended: a second paste of the same clipboard is a copy, not a move.
    await clickCell(page, 25, 3);
    await clipboardEvent(page, "paste", { "text/plain": cut.text, "text/html": cut.html });
    await expect.poll(() => api.posted.length).toBe(2);
    expect(api.posted[1]![0]!.op).toBe("copy");
  });

  test("dragging the fill handle sends fill; Ctrl+drag sends a series; Ctrl+D fills down", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    await clickCell(page, 1, 1);
    const from = await handlePoint(page, 1, 1);
    const to = await cellPoint(page, 4, 1);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(to.x, to.y, { steps: 8 });
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-fill-drag-light.png` });
    await page.mouse.up();
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]).toEqual([{ op: "fill", src: { r0: 1, c0: 1, r1: 1, c1: 1 }, dst: { r0: 1, c0: 1, r1: 4, c1: 1 }, series: false }]);

    await clickCell(page, 1, 3);
    const from2 = await handlePoint(page, 1, 3);
    const right = await cellPoint(page, 1, 5);
    await page.mouse.move(from2.x, from2.y);
    await page.keyboard.down("Control");
    await page.mouse.down();
    await page.mouse.move(right.x, right.y, { steps: 8 });
    await page.mouse.up();
    await page.keyboard.up("Control");
    await expect.poll(() => api.posted.length).toBe(2);
    expect(api.posted[1]).toEqual([{ op: "fill", src: { r0: 1, c0: 3, r1: 1, c1: 3 }, dst: { r0: 1, c0: 3, r1: 1, c1: 5 }, series: true }]);

    await clickCell(page, 1, 1);
    await clickCell(page, 5, 1, ["Shift"]);
    await page.keyboard.press("Control+d");
    await expect.poll(() => api.posted.length).toBe(3);
    expect(api.posted[2]).toEqual([{ op: "fill", src: { r0: 1, c0: 1, r1: 1, c1: 1 }, dst: { r0: 1, c0: 1, r1: 5, c1: 1 }, series: false }]);
  });

  test("a data-tab paste names the tab, says the notice once, and a blocked paste reads plainly", async ({ page }) => {
    const api = await mockApi(page);
    await open(page);
    const html =
      '<table data-egret-ws="acme" data-egret-workbook="wb1" data-egret-tab="orders" data-egret-kind="data" data-egret-range="0,0,0,1">' +
      "<tr><td>EU</td><td>42</td></tr></table>";
    await clickCell(page, 8, 0);
    await clipboardEvent(page, "paste", { "text/plain": "EU\t42", "text/html": html });
    await expect.poll(() => api.posted.length).toBe(1);
    expect(api.posted[0]![0]).toEqual({ op: "set_range", r: 8, c: 0, inputs: [["EU", "42"]], from_data_tab: "orders" });
    const notice = page.locator('[data-name="sheet-clipboard-notice"]');
    await expect(notice).toBeVisible();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-data-tab-notice-light.png` });
    await notice.getByRole("button", { name: "Dismiss" }).click();

    api.refuse = { status: 403, code: "paste_blocked", error: "paste_blocked" };
    await clickCell(page, 9, 0);
    await clipboardEvent(page, "paste", { "text/plain": "EU\t42", "text/html": html });
    await expect.poll(() => api.posted.length).toBe(2);
    await expect(page.locator('[data-name="sheet-paste-blocked"]')).toContainText("Your admin has turned off pasting values from data tabs");
    await expect(notice).toHaveCount(0);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/f5-paste-blocked-light.png` });
  });

  test("dark theme screenshots", async ({ page }) => {
    test.skip(!SHOTS, "screenshots only");
    const api = await mockApi(page);
    await open(page, "dark");
    await clickCell(page, 1, 0);
    await clickCell(page, 3, 1, ["Shift"]);
    await clipboardEvent(page, "cut");
    await clickCell(page, 20, 3);
    await page.screenshot({ path: `${SHOTS}/f5-cut-marquee-dark.png` });
    await page.keyboard.press("Escape");
    await clickCell(page, 1, 1);
    const from = await handlePoint(page, 1, 1);
    const to = await cellPoint(page, 4, 1);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(to.x, to.y, { steps: 8 });
    await page.screenshot({ path: `${SHOTS}/f5-fill-drag-dark.png` });
    await page.mouse.up();
    const html =
      '<table data-egret-ws="acme" data-egret-workbook="wb1" data-egret-tab="orders" data-egret-kind="data" data-egret-range="0,0,0,0"><tr><td>EU</td></tr></table>';
    await clickCell(page, 8, 0);
    await clipboardEvent(page, "paste", { "text/plain": "EU", "text/html": html });
    await expect(page.locator('[data-name="sheet-clipboard-notice"]')).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/f5-data-tab-notice-dark.png` });
    await page.locator('[data-name="sheet-clipboard-notice"]').getByRole("button", { name: "Dismiss" }).click();
    api.refuse = { status: 403, code: "paste_blocked", error: "paste_blocked" };
    await clickCell(page, 9, 0);
    await clipboardEvent(page, "paste", { "text/plain": "EU", "text/html": html });
    await expect(page.locator('[data-name="sheet-paste-blocked"]')).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/f5-paste-blocked-dark.png` });
  });
});
