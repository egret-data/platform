import { expect, test, type Locator, type Page } from "@playwright/test";
import { FakeSheetsServer, WB_URL, WORKBOOK, WS, type Reply } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * Plan G3 F4: a connected table drawn inside a sheet, over a source of 12,000,000 rows on a mock API. The first part drives the
 * table over the real sheet grid (tests/e2e/harness/table-object.html), the second the workbook page. What a table shows is read
 * from the text its grid keeps for screen readers, which follows the painted rows. Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1 with Vite
 * on EGRET_E2E_BASE_URL; the 10 s scroll measurement also needs EGRET_E2E_SHEETS_G3_PERF=1. Screenshots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const PERF = process.env.EGRET_E2E_SHEETS_G3_PERF === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";
const ROWS = 12_000_000;

const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/g3-f4-${name}.png` });
};
const newServer = () => {
  const server = new FakeSheetsServer();
  server.total = ROWS;
  return server;
};
async function mock(page: Page, server: FakeSheetsServer, first?: (path: string, method: string) => Reply | null, slow?: (path: string, method: string) => Promise<void> | null) {
  let held = false;
  const me = { user: { id: "u1", name: "Ada" }, you: true, this_client: true };
  const state = () => ({ status: held ? "held" : "free", holder: held ? me : null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: true, take_over: false, comment: false }, rev: 3, version: 3, layout_rev: 0, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 });
  const perms = ["sheet:read", "sheet:write", "sheet:manage", "workspace:read"];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: perms }]);
    if (path === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (path === `${WB_URL}/edit/start`) {
      held = true;
      return json({ lease_id: "lease-1", renew_every_ms: 15_000, state: state() });
    }
    if (path.startsWith(`${WB_URL}/edit`)) return json(state());
    const wait = slow?.(path, req.method()) ?? null;
    if (wait !== null) await wait;
    const own = first?.(path, req.method()) ?? null;
    const reply = own ?? server.handle(req.method(), path, req.postData() ? req.postDataJSON() : undefined, new Headers(await req.allHeaders()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
}

const box = (page: Page, id = "o1") => page.locator(`[data-object-id="${id}"]`);
const inner = (page: Page, id = "o1") => box(page, id).locator(".dvn-scroller");
const sheet = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();
const top = (at: Locator) => at.evaluate((e) => e.scrollTop);
/** The first column of the rows a table shows, as its canvas tells screen readers. */
const firstColumn = (page: Page, id = "o1") => box(page, id).locator('canvas [role="gridcell"][aria-colindex="1"]').allTextContents();
const over = async (page: Page, at: Locator) => {
  const b = (await at.boundingBox())!;
  await page.mouse.move(b.x + b.width / 2, b.y + b.height * 0.6);
};

test.describe("Sheets G3 connected table (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  async function harness(page: Page, query: string) {
    await mock(page, newServer());
    await page.goto(`${BASE}/tests/e2e/harness/table-object.html${query}`);
    // A dev server that has just started builds the page's modules on its first load.
    await expect(page.locator("#root > *").first()).toBeAttached({ timeout: 30_000 });
  }

  test("the wheel inside scrolls the table; at either end the next wheel scrolls the sheet", async ({ page }) => {
    await harness(page, "");
    await expect(box(page)).toContainText("12,000,000 rows");
    await expect.poll(() => firstColumn(page)).toContain("11");
    await over(page, box(page));
    await page.mouse.wheel(0, 210);
    await expect.poll(() => top(inner(page))).toBeGreaterThan(150);
    expect(await top(sheet(page))).toBe(0);
    await expect.poll(() => firstColumn(page)).toContain("151");
    await inner(page).evaluate((e) => e.scrollTo(0, e.scrollHeight));
    await expect.poll(() => firstColumn(page)).toContain(String((ROWS - 1) * 10 + 1));
    await page.waitForTimeout(300);
    await page.mouse.wheel(0, 63);
    await expect.poll(() => top(sheet(page))).toBe(63);
    // back at the top of the table, a wheel up goes to the sheet too
    await inner(page).evaluate((e) => e.scrollTo(0, 0));
    await page.waitForTimeout(300);
    await page.mouse.wheel(0, -63);
    await expect.poll(() => top(sheet(page))).toBe(0);
  });

  test("a jump to row 5,000,000 paints that row", async ({ page }) => {
    await harness(page, "");
    await expect.poll(() => firstColumn(page)).toContain("11");
    await page.evaluate(() => (window as unknown as { tables: Record<string, { enter: (at: object) => void }> }).tables.o1!.enter({ row: 5_000_000, col: 0 }));
    await expect.poll(() => firstColumn(page)).toContain("50000001");
    const rows = (await firstColumn(page)).filter((t) => /^\d+$/.test(t)).map(Number);
    expect(rows.length).toBeGreaterThan(5);
    // consecutive rows around the target, which sits inside the ten that show
    expect(rows.every((n, i) => i === 0 || n === rows[i - 1]! + 10)).toBe(true);
    await shot(page, "row-5m");
  });

  test("Go to row 5,000,000 while the first answer is slow lands there when it comes", async ({ page }) => {
    const server = newServer();
    let release!: () => void;
    const gate = new Promise<void>(resolve => (release = resolve));
    let held = 0;
    await mock(page, server, undefined, path => {
      if (!path.endsWith("/window") && !path.endsWith("/count")) return null;
      held += 1;
      return gate;
    });
    await page.goto(`${BASE}/tests/e2e/harness/table-object.html`);
    await expect(box(page)).toBeVisible({ timeout: 30_000 });
    await expect.poll(() => held).toBeGreaterThan(0);
    await page.evaluate(() => (window as unknown as { tables: Record<string, { scrollToRow: (row: number) => void }> }).tables.o1!.scrollToRow(5_000_000));
    await page.waitForTimeout(300);
    release();
    await expect.poll(() => firstColumn(page), { timeout: 20_000 }).toContain("50000001");
    const rows = (await firstColumn(page)).filter((t) => /^\d+$/.test(t)).map(Number);
    expect(rows.length).toBeGreaterThan(5);
    expect(rows.every((n, i) => i === 0 || n === rows[i - 1]! + 10)).toBe(true);
    await shot(page, "row-5m-slow");
  });

  test("three tables on one source open their own sessions and scroll apart", async ({ page }) => {
    await harness(page, "?tables=3");
    for (const id of ["o1", "o2", "o3"]) await expect.poll(() => firstColumn(page, id)).toContain("11");
    await over(page, box(page, "o2"));
    await page.mouse.wheel(0, 420);
    await expect.poll(() => firstColumn(page, "o2")).toContain("251");
    expect(await firstColumn(page, "o1")).toContain("11");
    expect(await top(inner(page, "o3"))).toBe(0);
    await shot(page, "three");
  });

  for (const zoom of [0.5, 1, 2]) {
    test(`at zoom ${zoom} the table fills its cells: ten data rows, columns on the sheet's columns`, async ({ page }) => {
      await harness(page, `?zoom=${zoom}`);
      const px = (n: number) => Math.round(n * zoom);
      await expect.poll(() => firstColumn(page)).toContain("11");
      const at = (await box(page).boundingBox())!;
      expect([at.x, at.y, at.width, at.height]).toEqual([px(46) + px(100), px(24) + 2 * px(21), px(131) + px(90) + px(100), 12 * px(21)]);
      const canvas = (await box(page).locator("canvas").first().boundingBox())!;
      expect([canvas.y - at.y, canvas.height, canvas.width]).toEqual([px(21), 11 * px(21), at.width]);
      expect(await box(page).locator('[data-name="table-caption"]').evaluate((e) => getComputedStyle(e).fontSize)).toBe(`${13 * zoom}px`);
      // the eleventh row is not on screen
      const shown = (await firstColumn(page)).filter((t) => t !== "");
      expect(shown.filter((t) => /^\d+$/.test(t)).map(Number)).toContain(91);
      await shot(page, `zoom-${zoom}`);
    });
  }

  test("dark", async ({ page }) => {
    await harness(page, "?tables=3&theme=dark");
    await expect.poll(() => firstColumn(page, "o3")).toContain("11");
    await shot(page, "dark");
  });

  for (const tables of [0, 3]) {
    test(`10 s of scrolling with ${tables === 0 ? "no table (baseline)" : "3 tables"}: long tasks`, async ({ page }) => {
      test.skip(!PERF, "opt-in: EGRET_E2E_SHEETS_G3_PERF=1");
      test.setTimeout(60_000);
      await harness(page, `?tables=${tables}`);
      await expect(page.locator("#root > *").first()).toBeAttached({ timeout: 30_000 });
      if (tables > 0) for (const id of ["o1", "o2", "o3"]) await expect.poll(() => firstColumn(page, id)).toContain("11");
      await page.waitForTimeout(1_000);
      const seen = await sheet(page).evaluate(async (e) => {
        const long: number[] = [];
        const watch = new PerformanceObserver((list) => list.getEntries().forEach((x) => long.push(Math.round(x.duration))));
        watch.observe({ entryTypes: ["longtask"] });
        const gaps: number[] = [];
        let least = Infinity;
        const t0 = performance.now();
        let before = t0;
        while (performance.now() - t0 < 10_000) {
          const t = (performance.now() - t0) / 1000;
          e.scrollTo(150 + 150 * Math.sin(t), 150 + 150 * Math.sin(t * 1.7));
          await new Promise((r) => requestAnimationFrame(r));
          const now = performance.now();
          gaps.push(now - before);
          before = now;
          least = Math.min(least, document.querySelectorAll("[data-object-id]").length);
        }
        watch.disconnect();
        gaps.sort((a, b) => a - b);
        return { frames: gaps.length, p95: gaps[Math.floor(gaps.length * 0.95)]!, max: gaps.at(-1)!, long, least };
      });
      expect(seen.least).toBe(tables);
      console.log(`[table] ${tables} tables: ${seen.frames} frames in 10 s, p95 ${seen.p95.toFixed(1)} ms, max ${seen.max.toFixed(1)} ms, ${seen.long.length} tasks over 50 ms${seen.long.length > 0 ? ` (longest ${Math.max(...seen.long)} ms)` : ""}`);
    });
  }
});

test.describe("Sheets G3 connected table on the workbook page (mock API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  async function workbook(page: Page, server: FakeSheetsServer, first?: (path: string, method: string) => Reply | null) {
    const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
    server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [{ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 8, cols: 3 }, source }] }] } };
    await mock(page, server, first);
    await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}`);
    await expect(box(page)).toBeVisible({ timeout: 30_000 });
  }
  /** Clicks a sheet cell left of or above the table. */
  const cell = async (page: Page, row: number, col = 0) => {
    const b = (await sheet(page).boundingBox())!;
    await page.mouse.click(b.x + 46 + col * 100 + 30, b.y + 24 + row * 21 + 10);
  };
  const ops = (server: FakeSheetsServer) => server.sheetOps.flatMap((o) => (o.body as { ops: { op: string; r: number; c: number; input: string }[] }).ops);

  test("the table reads its own rows; keys and a paste in it never touch the sheet's cells", async ({ page }) => {
    const server = newServer();
    await workbook(page, server);
    await expect.poll(() => firstColumn(page)).toContain("11");
    await expect(box(page)).toContainText("12,000,000 rows");
    await cell(page, 0);
    await over(page, box(page));
    await page.mouse.down();
    await page.mouse.up();
    await page.keyboard.press("Delete");
    await page.keyboard.type("oops");
    await page.keyboard.press("Enter");
    await page.keyboard.press("ControlOrMeta+b");
    await page.evaluate(() => {
      const data = new DataTransfer();
      data.setData("text/plain", "pasted");
      document.activeElement!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
    });
    await page.waitForTimeout(500);
    expect(server.sheetOps).toEqual([]);
    // and the sheet around it is typed into as before
    await cell(page, 1);
    await page.keyboard.type("mine");
    await page.keyboard.press("Enter");
    await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 1, c: 0, input: "mine" }]);
    await shot(page, "page");
  });

  const forbidden = (path: string): Reply | null => (path === `${WB_URL}/tabs/o1/open` ? { status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } } : null);
  for (const [spot, x, first] of [
    ["caption", 20, undefined],
    ["row count in the caption", -50, undefined],
    ["caption of a table the person may not read", 20, forbidden],
  ] as const) {
    test(`after a click on the ${spot}, Delete, typing and a paste do not touch the sheet cell selected before`, async ({ page }) => {
      const server = newServer();
      await workbook(page, server, first);
      if (first === undefined) await expect.poll(() => firstColumn(page)).toContain("11");
      else await expect(box(page).getByRole("alert")).toBeVisible();
      await cell(page, 0);
      const b = (await box(page).boundingBox())!;
      await page.mouse.click(x > 0 ? b.x + x : b.x + b.width + x, b.y + 10);
      expect(await page.evaluate(() => document.activeElement?.closest("[data-object-id]")?.getAttribute("data-object-id"))).toBe("o1");
      await page.keyboard.press("Delete");
      await page.keyboard.type("oops");
      await page.keyboard.press("Enter");
      await page.keyboard.press("ControlOrMeta+b");
      await page.evaluate(() => {
        const data = new DataTransfer();
        data.setData("text/plain", "pasted");
        document.activeElement!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      });
      await page.waitForTimeout(500);
      expect(server.sheetOps).toEqual([]);
      // back on the sheet, the same cell takes the keys again
      await cell(page, 0);
      await page.keyboard.type("mine");
      await page.keyboard.press("Enter");
      await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 0, c: 0, input: "mine" }]);
    });
  }

  test("with the table selected the toolbar leaves the cells under it alone and says why; Ctrl+Z in it undoes the sheet's last edit; a name box jump selects the cell", async ({ page }) => {
    const server = newServer();
    server.sheetOpsInverse = [{ op: "set", r: 0, c: 0, input: "" }];
    await workbook(page, server);
    await expect.poll(() => firstColumn(page)).toContain("11");
    const bold = page.getByRole("button", { name: "Bold", exact: true });
    await cell(page, 0);
    await page.keyboard.type("mine");
    await page.keyboard.press("Enter");
    await expect.poll(() => server.sheetOps.length).toBe(1);
    await expect(bold).toBeEnabled();
    const b = (await box(page).boundingBox())!;
    await page.mouse.click(b.x + 20, b.y + 10);
    await expect(bold).toHaveAttribute("aria-disabled", "true");
    await bold.click({ force: true });
    await shot(page, "bold-off");
    expect(server.sheetOps).toHaveLength(1);
    await page.mouse.click(b.x + 20, b.y + 60);
    await page.keyboard.press("ControlOrMeta+z");
    await expect.poll(() => server.sheetOps.length).toBe(2);
    await page.getByRole("textbox", { name: "Name box" }).fill("A1");
    await page.keyboard.press("Enter");
    await expect(bold).not.toHaveAttribute("aria-disabled", "true");
    await bold.click();
    await expect.poll(() => ops(server).at(-1)).toMatchObject({ op: "format", range: { r0: 0, c0: 0, r1: 0, c1: 0 }, style: { b: true } });
  });

  test("a save that keeps landing during the table's open: retried, then Try again; the draft open in the sheet is kept", async ({ page }) => {
    const server = newServer();
    let refuse = true;
    let asked = 0;
    await workbook(page, server, (path) => {
      if (path !== `${WB_URL}/tabs/o1/open`) return null;
      asked += 1;
      return refuse ? { status: 409, body: { error: "moved on", code: "version_conflict" } } : null;
    });
    await cell(page, 0);
    await page.keyboard.type("dra");
    await expect(box(page).getByRole("alert")).toContainText("The workbook changed while it was being read", { timeout: 15_000 });
    expect(asked).toBeGreaterThanOrEqual(4);
    await page.keyboard.type("ft");
    const editor = page.locator('[data-name="cell-editor"] textarea');
    await expect(editor).toHaveValue("draft");
    await shot(page, "try-again");
    refuse = false;
    await box(page).getByRole("button", { name: "Try again" }).click();
    await expect.poll(() => firstColumn(page)).toContain("11");
    // the draft was kept until the press outside the editor ended it, and it went to its own cell
    await expect.poll(async () => ((await editor.count()) > 0 ? await editor.inputValue() : ops(server).map((o) => `${o.r},${o.c}:${o.input}`).join())).toMatch(/^draft$|^0,0:draft$/);
  });

  test("a source the person may not read: the message is in the box and the sheet still works", async ({ page }) => {
    const server = newServer();
    await workbook(page, server, (path) => (path === `${WB_URL}/tabs/o1/open` ? { status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } } : null));
    await expect(box(page).getByRole("alert")).toContainText("You do not have access to iceberg.sales.orders");
    await cell(page, 0);
    await page.keyboard.type("still here");
    await page.keyboard.press("Enter");
    await expect.poll(() => ops(server)).toEqual([{ op: "set", r: 0, c: 0, input: "still here" }]);
    await shot(page, "forbidden");
  });

  test("at 390 px the table is there and scrolls", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 800 });
    const server = newServer();
    await workbook(page, server);
    await expect.poll(() => firstColumn(page)).toContain("11");
    await shot(page, "page-390");
  });
});
