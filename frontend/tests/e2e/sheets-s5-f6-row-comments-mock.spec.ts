import { expect, test, type Browser, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { RowCommentsDb, RowCommentsServer } from "../../src/components/sheets/collab/comments/__tests__/fakeRowComments";
import { TAB, WB_URL, WORKBOOK, WS } from "../../src/components/sheets/grid/__tests__/fakeSheetsServer";

/**
 * S5 F6: comments on rows of a connected table, in a real browser on the in-memory sheets server of `fakeRowComments.ts`, where
 * each person sees only some rows. Opt-in: EGRET_E2E_SHEETS_S5_ROWS_MOCK=1 with Vite on EGRET_E2E_BASE_URL. PNGs go to
 * EGRET_E2E_SHOTS (at 2x), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5_ROWS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";
const GUTTER = 56;
const HEADER = 44;
const ROW = 21;

interface Person {
  canWrite?: boolean;
  theme?: "light" | "dark";
  width?: number;
  url?: string;
}

async function open(browser: Browser, server: RowCommentsServer, { canWrite = true, theme = "light", width = 1280, url = "" }: Person = {}) {
  const context = await browser.newContext({ viewport: { width, height: width === 390 ? 844 : 800 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const state = { status: "free", holder: null, remaining_ms: null, idle_ms: null, handover: null, requests: [], can: { edit: canWrite, take_over: false, comment: server.canComment }, rev: 3, version: 3, layout_rev: 1, doc_rev: 1, refresh_point_at: null, refresh_min_ms: 1000 };
  const urls: string[] = [];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const at = new URL(req.url());
    urls.push(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (at.pathname === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (at.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (at.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets"], permissions: ["sheet:read", "workspace:read", "sheet:comment", ...(canWrite ? ["sheet:write"] : [])] }]);
    }
    if (at.pathname === `${WB_URL}/stream`) return json({ error: "busy", code: "rate_limited" }, 429);
    if (at.pathname.startsWith(`${WB_URL}/edit`)) return json(state);
    const reply = server.handle(req.method(), `${at.pathname}${at.search}`, req.postDataJSON() ?? undefined, new Headers(req.headers()));
    return route.fulfill({ status: reply.status, contentType: "application/json", headers: reply.headers, body: reply.body === undefined ? undefined : JSON.stringify(reply.body) });
  });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`${BASE}/explore/${WS}/sheets/${WORKBOOK}${url}`);
  await expect(page.locator("canvas").first()).toBeVisible({ timeout: 30_000 });
  return { page, urls, close: () => context.close() };
}

/** A data tab whose rows are orders, with the row key chosen. */
function orders(db = new RowCommentsDb(), key: string[] | null = ["order_id"]) {
  if (key !== null) db.keys[TAB] = key;
  return new RowCommentsServer(db);
}
/** The same table inside a sheet, from B3. */
function inSheet(server: RowCommentsServer, key: string[] | null = ["order_id"]) {
  const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
  if (key !== null) server.db.keys.o1 = key;
  server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects: [{ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 10, cols: 3 }, source }] }] } };
  return server;
}

const dataTab = (page: Page) => page.locator('[data-name="sheet-grid"]');
const table = (page: Page) => page.locator('[data-object-id="o1"]');
const at = async (page: Page, row: number) => {
  const b = (await dataTab(page).boundingBox())!;
  return { x: b.x + GUTTER + 40, y: b.y + HEADER + row * ROW + ROW / 2 };
};
const inTable = async (page: Page, row: number) => {
  const b = (await table(page).boundingBox())!;
  return { x: b.x + 40, y: b.y + (2 + row) * ROW + ROW / 2 };
};
/** The rows with an amber corner, read from the painted pixels: at the right end of the row numbers, or of the first column. */
async function marks(page: Page, where: "tab" | "table"): Promise<number[]> {
  const root = where === "tab" ? dataTab(page) : table(page);
  return root.locator("canvas").first().evaluate((el, o) => {
    const c = el as HTMLCanvasElement;
    const scale = c.width / c.getBoundingClientRect().width;
    const ctx = c.getContext("2d")!;
    const out: number[] = [];
    for (let row = 0; o.header + (row + 1) * o.row < c.height / scale; row++) {
      const x = o.where === "tab" ? o.gutter - 8 : 60;
      const w = o.where === "tab" ? 8 : 80;
      const px = ctx.getImageData(Math.round(x * scale), Math.round((o.header + row * o.row + 1) * scale), Math.round(w * scale), Math.round(5 * scale)).data;
      let amber = 0;
      for (let i = 0; i < px.length; i += 4) if (px[i]! > 230 && px[i + 1]! > 140 && px[i + 1]! < 180 && px[i + 2]! < 40) amber += 1;
      if (amber > 8) out.push(row);
    }
    return out;
  }, { where, header: where === "tab" ? HEADER : ROW, row: ROW, gutter: GUTTER });
}
const shot = async (page: Page, name: string) => {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.waitForTimeout(250);
  await page.screenshot({ path: `${SHOTS}/${name}.png` });
};
const toggle = (page: Page) => page.getByRole("button", { name: /^Comments, / });
const seed = (db: RowCommentsDb, object = TAB) => {
  db.add(object, ["order_id"], ["1007"], "Paid twice. I asked finance for the second receipt.");
  db.add(object, ["order_id"], ["1003"], "The day is wrong: this order was placed on 2 January.", { id: "u3", name: "Minh" });
  db.add(object, ["order_id"], ["1012"], "Checked with the shop.", undefined, true);
};

test.describe("S5 F6 row comments, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5_ROWS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);

  for (const theme of ["light", "dark"] as const) for (const width of [1280, 390]) {
    test(`choose the key, comment, see the marker: ${theme}, ${width}px`, async ({ browser }) => {
      const server = orders(new RowCommentsDb(), null);
      const { page, urls, close } = await open(browser, server, { theme, width });
      await expect(toggle(page)).toBeVisible();
      await page.mouse.click((await at(page, 5)).x, (await at(page, 5)).y, { button: "right" });
      await shot(page, `row-menu-${width}-${theme}`);
      await page.getByRole("menuitem", { name: "Comment on this row" }).click();
      const dialog = page.getByRole("dialog", { name: "Row key of Orders" });
      await expect(dialog).toContainText("must be unique in the whole table");
      const d = (await dialog.boundingBox())!;
      expect(d.x).toBeGreaterThanOrEqual(0);
      expect(d.x + d.width).toBeLessThanOrEqual(width);
      await dialog.getByRole("checkbox", { name: "order_id" }).click();
      await shot(page, `row-key-dialog-${width}-${theme}`);
      await dialog.getByRole("button", { name: "Save row key" }).click();
      const box = page.getByRole("textbox", { name: "Comment on Orders, order_id 1005" });
      await expect(box).toBeFocused();
      await page.keyboard.type("Please check the amount");
      await page.keyboard.press("Control+Enter");
      await expect(box).toHaveValue("");
      await expect.poll(() => marks(page, "tab")).toEqual([5]);
      const pane = page.locator('[data-name="side-panel"]');
      expect(await pane.evaluate((e) => e.scrollWidth - e.clientWidth), "the pane does not scroll sideways").toBeLessThanOrEqual(0);
      await shot(page, `row-comment-${width}-${theme}`);
      expect(urls.join("\n")).not.toContain("1005");
      await close();
    });

    test(`the pane of a table with comments: ${theme}, ${width}px`, async ({ browser }) => {
      const server = orders();
      seed(server.db);
      const { page, close } = await open(browser, server, { theme, width });
      await expect.poll(() => marks(page, "tab")).toEqual([3, 7]);
      await toggle(page).click();
      await expect(page.getByText("Paid twice.")).toBeVisible();
      await page.mouse.click((await at(page, 1)).x, (await at(page, 1)).y);
      await shot(page, `row-pane-${width}-${theme}`);
      await close();
    });
  }

  test("by keyboard alone: the row, the key, the comment and back", async ({ browser }) => {
    const server = orders(new RowCommentsDb(), null);
    const { page, close } = await open(browser, server);
    await expect(toggle(page)).toBeVisible();
    await page.mouse.click((await at(page, 0)).x, (await at(page, 0)).y);
    for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Control+Alt+m");
    const dialog = page.getByRole("dialog", { name: "Row key of Orders" });
    await expect(dialog.getByRole("checkbox", { name: "order_id" })).toBeFocused();
    await page.keyboard.press("Space");
    for (let i = 0; i < 6 && !(await dialog.getByRole("button", { name: "Save row key" }).evaluate((e) => e === document.activeElement)); i++) await page.keyboard.press("Tab");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("textbox", { name: "Comment on Orders, order_id 1004" })).toBeFocused();
    await page.keyboard.type("Typed only");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByText("Typed only")).toBeVisible();
    await expect.poll(() => page.locator('[data-name="row-comment-note"]').textContent()).toBe("Row 5 has a comment");
    // Esc in the dialog closes the dialog, not the pane
    await page.getByRole("button", { name: "Change row key" }).focus();
    await page.keyboard.press("Enter");
    await expect(dialog).toContainText("A new key is for new comments only.");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(page.locator('[data-name="side-panel"]')).toBeVisible();
    await close();
  });

  test("the marker follows its row through a sort and after a reload with other rows", async ({ browser }) => {
    const server = orders();
    server.orders = 14;
    server.syncTotal();
    seed(server.db);
    const { page, close } = await open(browser, server);
    await expect.poll(() => marks(page, "tab")).toEqual([3, 7]);
    const head = await at(page, 0);
    await page.mouse.click(head.x, head.y - ROW, { button: "right" });
    await page.getByRole("menuitem", { name: /Sort Z/ }).click();
    await expect.poll(() => marks(page, "tab")).toEqual([6, 10]);
    server.orders = 16;
    server.syncTotal();
    await page.reload();
    await expect.poll(() => marks(page, "tab")).toEqual([8, 12]);
    await close();
  });

  test("two people with different row filters see different threads", async ({ browser }) => {
    const db = new RowCommentsDb();
    const people = [orders(db), orders(db)] as const;
    people[0].sees = (n) => n < 6;
    people[1].sees = (n) => n >= 6;
    people.forEach((p) => p.syncTotal());
    seed(db);
    const [a, b] = await Promise.all(people.map((p) => open(browser, p)));
    await Promise.all([a!, b!].map(({ page }) => toggle(page).click()));
    await expect(a!.page.getByText("The day is wrong")).toBeVisible();
    await expect(b!.page.getByText("Paid twice.")).toBeVisible();
    await expect(a!.page.getByText("Paid twice.")).toHaveCount(0);
    await expect(b!.page.getByText("The day is wrong")).toHaveCount(0);
    expect(await marks(a!.page, "tab")).toEqual([3]);
    expect(await marks(b!.page, "tab")).toEqual([1]);
    await expect(toggle(a!.page)).toHaveAccessibleName("Comments, 1 open");
    await shot(a!.page, "rows-person-a");
    await shot(b!.page, "rows-person-b");
    await Promise.all([a!.close(), b!.close()]);
  });

  for (const theme of ["light", "dark"] as const) {
    test(`a table inside a sheet: menu, marker, and the sheet's own comments one press away: ${theme}`, async ({ browser }) => {
      const server = inSheet(new RowCommentsServer());
      seed(server.db, "o1");
      const { page, close } = await open(browser, server, { theme });
      await expect.poll(() => marks(page, "table")).toEqual([3, 7]);
      const p = await inTable(page, 5);
      await page.mouse.click(p.x, p.y, { button: "right" });
      await page.getByRole("menuitem", { name: "Comment on this row" }).click();
      const box = page.getByRole("textbox", { name: "Comment on Orders, order_id 1005" });
      await expect(box).toBeFocused();
      await page.keyboard.type("From the sheet");
      await shot(page, `row-in-sheet-${theme}`);
      await page.keyboard.press("Control+Enter");
      await expect.poll(() => marks(page, "table")).toEqual([3, 5, 7]);
      expect(server.sheetOps, "nothing typed went into the cells under the table").toEqual([]);
      await page.getByRole("button", { name: "Cells", exact: true }).click();
      await expect(page.getByRole("textbox", { name: /^Comment on Plan!/ })).toBeVisible();
      await close();
    });
  }

  test("the keyboard in a table inside a sheet: Shift+F10 opens the row's menu, Esc gives the focus back", async ({ browser }) => {
    const server = inSheet(new RowCommentsServer());
    const { page, close } = await open(browser, server);
    await expect(toggle(page)).toBeVisible();
    const p = await inTable(page, 2);
    await page.mouse.click(p.x, p.y);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menuitem", { name: "Comment on this row" })).toBeVisible();
    await page.keyboard.press("Escape");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Shift+F10");
    await expect(page.getByRole("menuitem", { name: "Comment on this row" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("textbox", { name: "Comment on Orders, order_id 1004" })).toBeFocused();
    await close();
  });

  test("a link to a comment on a row of a table below the first screen", async ({ browser }) => {
    const server = inSheet(new RowCommentsServer());
    const doc = server.workbook.doc;
    const tab = doc.tabs![0]!;
    server.workbook = { ...server.workbook, doc: { ...doc, tabs: [{ ...tab, objects: [{ ...tab.objects![0]!, anchor: { r: 70, c: 1 } } as never] }] } };
    seed(server.db, "o1");
    const { page, close } = await open(browser, server, { url: `?comment=${server.db.threads.find((t) => t.anchor.key!.values[0] === "1007")!.id}` });
    await expect(table(page)).toBeVisible();
    await expect(page.getByText("Paid twice.")).toBeVisible();
    await expect.poll(() => page.locator('[data-name="row-comment-note"]').textContent()).toBe("Row 8 has a comment");
    await close();
  });

  test("rows that cannot be looked up: one sentence, the same with and without comments", async ({ browser }) => {
    const seen: string[] = [];
    for (const some of [true, false]) {
      const server = orders();
      if (some) seed(server.db);
      server.unavailable = true;
      const { page, close } = await open(browser, server);
      await toggle(page).click();
      await expect(page.getByText("The comments of this table cannot be shown right now.")).toBeVisible();
      seen.push((await page.locator('[data-name="side-panel"]').innerText()).trim());
      expect(await marks(page, "tab")).toEqual([]);
      if (some) await shot(page, "rows-unavailable");
      await close();
    }
    expect(seen[0]).toBe(seen[1]);
  });

  test("someone who may only comment is told that there is no row key", async ({ browser }) => {
    const { page, close } = await open(browser, orders(new RowCommentsDb(), null), { canWrite: false });
    await expect(toggle(page)).toBeVisible();
    await page.mouse.click((await at(page, 2)).x, (await at(page, 2)).y);
    await page.keyboard.press("Control+Alt+m");
    await expect(page.locator('[data-name="row-key"]')).toHaveText("This table has no row key yet. Someone who can edit this workbook has to choose one.");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await shot(page, "rows-no-key-commenter");
    await close();
  });

  test("mention suggestions: a 429 changes nothing on the screen but the wait", async ({ browser }) => {
    const server = orders();
    let calls = 0;
    server.refuse = (route) => (route.endsWith("mention-candidates") && ++calls > 1 ? { status: 429, body: { error: "slow down", code: "rate_limited" } } : null);
    const { page, close } = await open(browser, server);
    await expect(toggle(page)).toBeVisible();
    await page.mouse.click((await at(page, 2)).x, (await at(page, 2)).y);
    await page.keyboard.press("Control+Alt+m");
    await expect(page.getByRole("textbox", { name: "Comment on Orders, order_id 1002" })).toBeFocused();
    await page.keyboard.type("@");
    await expect(page.getByRole("option")).toHaveCount(3);
    await page.keyboard.type("la");
    await expect(page.getByRole("option")).toHaveCount(2);
    await expect.poll(() => calls).toBe(2);
    await expect(page.locator('[data-name="mention-picker"] [role="status"]')).toHaveCount(0);
    await expect(page.getByRole("alert")).toHaveCount(0);
    await page.keyboard.press("Enter");
    await expect(page.getByRole("textbox", { name: /^Comment on Orders/ })).toHaveValue("@Lan Trần ");
    await close();
  });
});
