import { randomBytes } from "node:crypto";
import { chromium, test, expect, type Browser, type BrowserContext, type Page, type Route } from "@playwright/test";
import { Api, ADMIN, WS, loginAs, cellAt, type Json } from "./sheetsS2Real";

/**
 * Plan Q1: the S5 hand-over and live view in two real browsers (two `browser.newContext()`), two real users, one of them the owner
 * (the admin), against a real server. Opt-in: EGRET_E2E_SHEETS_S5=1, Vite proxying `/api` to a migrated server with an admin
 * (see sheets-s5-lease-real.spec.ts for the set-up; the second user is made here and deleted at the end).
 *
 * Sheet tabs only. The grid is a canvas, so what a person sees is read from its pixels (fixed geometry: a `resize` op makes
 * every column 90 px and every row 30 px), and what the server holds is read through the API. Every scenario ends with that
 * second read and compares it with the writes the server accepted (`accepted`).
 * Times are measured and logged (`[time]` lines); no limit was loosened to make a run pass.
 *
 * The connected-table scenario waits for G3 and stays `test.fixme`.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5 === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const COL_W = 90;
const ROW_H = 30;
const GUTTER = 46;
const HEADER = 24;
const TAB = "t1";

/** Far from the cell's own fill, so text counts in the light and the dark theme. */
const unlike = (fill: number[]) => (p: number[]) => p.some((v, i) => Math.abs(v - fill[i]!) > 110);
const addr = (r: number, c: number) => `${String.fromCharCode(65 + c)}${r + 1}`;
const log = (what: string, ms: number) => console.log(`[time] ${what}: ${ms} ms`);

type Who = { email: string; password: string };
type Opened = { context: BrowserContext; page: Page; cellWrites: () => number; writes: { method: string; url: string }[] };

/** Every pixel in a rectangle of the grid canvas, in CSS pixels. */
async function pixels(page: Page, x: number, y: number, w: number, h: number): Promise<number[][]> {
  return page.evaluate(
    ([x0, y0, w0, h0]) => {
      const canvas = document.querySelector<HTMLCanvasElement>('[data-name="sheet-tab-grid"] canvas')!;
      const k = canvas.width / canvas.getBoundingClientRect().width;
      const d = canvas.getContext("2d")!.getImageData(Math.round(x0! * k), Math.round(y0! * k), Math.round(w0! * k), Math.round(h0! * k)).data;
      const out: number[][] = [];
      for (let i = 0; i < d.length; i += 4) out.push([d[i]!, d[i + 1]!, d[i + 2]!]);
      return out;
    },
    [x, y, w, h],
  );
}
/** How far the grid is scrolled (the sum over every scrolled element inside it). */
const scrolled = (page: Page) =>
  page.evaluate(() => {
    const root = document.querySelector('[data-name="sheet-tab-grid"]')!;
    return [root, ...Array.from(root.querySelectorAll("*"))].reduce((n, e) => n + e.scrollTop + e.scrollLeft, 0);
  });
/** Text pixels inside one cell, given how far the grid is scrolled down. */
async function ink(page: Page, r: number, c: number, scrollY = 0): Promise<number> {
  const y = HEADER + r * ROW_H - scrollY;
  if (y < HEADER) return 0;
  const seen = await pixels(page, GUTTER + c * COL_W + 4, y + 4, COL_W - 8, ROW_H - 8);
  return seen.filter(unlike(seen[0]!)).length;
}
async function select(page: Page, range: string) {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.click();
  await box.fill(range);
  await page.keyboard.press("Enter");
  await page.waitForTimeout(150);
}
/** Types into a cell the way a person does: select it, type, Enter. */
async function type(page: Page, at: string, text: string, commit = true) {
  await select(page, at);
  await page.keyboard.type(text);
  if (commit) await page.keyboard.press("Enter");
}
/** Amber pixels in the top-right corner of a cell: the comment marker. */
async function marker(page: Page, r: number, c: number, up = 0): Promise<number> {
  return (await pixels(page, GUTTER + (c + 1) * COL_W - 9, HEADER + r * ROW_H - up, 9, 9)).filter(([red, green, blue]) => red! > 200 && green! > 120 && green! < 200 && blue! < 110).length;
}
const commentsToggle = (page: Page) => page.locator('[data-name="comments-toggle"]');
async function cellMenu(page: Page, r: number, c: number) {
  const box = (await page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
  await page.mouse.click(box.x + GUTTER + c * COL_W + COL_W / 2, box.y + HEADER + r * ROW_H + ROW_H / 2, { button: "right" });
}
/** Right-click on a row number, then one of the menu's items. */
async function rowMenu(page: Page, row: number, item: RegExp) {
  const box = (await page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
  await page.mouse.click(box.x + GUTTER / 2, box.y + HEADER + row * ROW_H + ROW_H / 2, { button: "right" });
  await page.getByRole("menuitem", { name: item }).click();
}
const insertRowAbove = (page: Page, row: number) => rowMenu(page, row, /Insert .*above/);
/** Ctrl+Z in the grid. */
async function undo(page: Page) {
  await select(page, "D1");
  await page.locator('[data-name="sheet-tab-grid"] canvas').first().focus();
  await page.keyboard.press("Control+z");
}
/** "You are editing" is on screen: from here on every key counts, also while the grid opens its session again. */
async function gotControl(page: Page, timeout: number): Promise<number> {
  await expect(bar(page)).toContainText("You are editing", { timeout });
  return Date.now();
}
/** A picture for the reviewer, only when EGRET_E2E_SHOTS names a folder. */
const shot = (page: Page, name: string) => (SHOTS ? page.screenshot({ path: `${SHOTS}/${name}.png` }) : Promise.resolve());
const bar = (page: Page) => page.locator('[data-name="edit-bar"]');
const recovery = (page: Page) => page.getByRole("region", { name: "Unsaved changes" });

test.describe("Sheets S5 hand-over and live view (real server, two browsers, two users)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S5=1");
  test.setTimeout(240_000);

  let ada: Api; // the owner (admin)
  let lan: Api; // an editor
  let lanLogin: Who;
  const made: string[] = [];
  const cleanup: (() => Promise<unknown>)[] = [];

  test.beforeAll(async () => {
    ada = await Api.login("ada", ADMIN);
    const email = `s5-q1-${randomBytes(4).toString("hex")}@egret.local`;
    const password = `Ln-${randomBytes(12).toString("hex")}`;
    const created = await ada.call("POST", "/api/control-plane/users", { email, name: "Lan", password });
    expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
    const userId = created.body.id as string;
    cleanup.push(() => ada.call("DELETE", `/api/control-plane/users/${userId}`));
    const member = await ada.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: userId, role: "ws_editor" });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);
    lanLogin = { email, password };
    lan = await Api.login("lan", lanLogin);
  });
  test.afterAll(async () => {
    for (const id of made) await ada.trash(id).catch(() => {});
    for (const fn of cleanup) await fn().catch(() => {});
    await lan?.dispose();
    await ada?.dispose();
  });

  /** A new local user with one role in the workspace, deleted at the end. */
  async function person(name: string, role: string): Promise<Who> {
    const email = `s5-q1-${randomBytes(4).toString("hex")}@egret.local`;
    const password = `Pw-${randomBytes(12).toString("hex")}`;
    const created = await ada.call("POST", "/api/control-plane/users", { email, name, password });
    expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
    // First in the list: the user goes before the role they hold.
    cleanup.unshift(() => ada.call("DELETE", `/api/control-plane/users/${created.body.id}`));
    const member = await ada.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: created.body.id, role });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);
    return { email, password };
  }

  /** A workbook with one sheet tab of 14 columns x 40 rows, 90 x 30 px each. */
  async function make(name: string, more: Json[] = []) {
    const id = await ada.createWorkbook(name, { schema: 1, active_tab: TAB, tabs: [{ key: TAB, name: "Budget", kind: "sheet" }, ...more] });
    made.push(id);
    const o = await ada.open(id, TAB);
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    const cols = Object.fromEntries(Array.from({ length: 14 }, (_, c) => [String(c), COL_W]));
    const rows = Object.fromEntries(Array.from({ length: 40 }, (_, r) => [String(r), ROW_H]));
    const r = await ada.ops(id, TAB, o.body.session, [{ op: "resize", cols, rows }]);
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    return id;
  }
  /** What the server holds now: input of each non-empty cell by address. */
  async function held(id: string, api: Api = ada): Promise<Record<string, string>> {
    const o = await api.open(id, TAB);
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    const out: Record<string, string> = {};
    for (const cell of o.body.sheet.cells as Json[]) {
      if (cell.i !== undefined && cell.i !== "") out[addr(cell.r, cell.c)] = String(cell.i);
    }
    return out;
  }
  /** The closing check of every scenario: the workbook holds exactly what the server accepted. */
  async function closing(id: string, accepted: Record<string, string>) {
    expect(await held(id)).toEqual(accepted);
  }

  async function open(browser: Browser, user: Who, id: string, theme: "light" | "dark" = "light"): Promise<Opened> {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    await context.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
    const page = await context.newPage();
    const writes: { method: string; url: string }[] = [];
    page.on("request", (r) => {
      if (r.method() !== "GET" && r.url().includes(`/sheets/${id}`)) writes.push({ method: r.method(), url: new URL(r.url()).pathname });
    });
    // The login page's config request is the one step that is not under test and sometimes answers late on a loaded machine: once more.
    await loginAs(page, user).catch(async () => loginAs(page, user));
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
    return { context, page, writes, cellWrites: () => writes.filter((w) => w.method === "POST" && /\/cells$/.test(w.url)).length };
  }
  const takeOver = async (page: Page) => {
    await bar(page).getByRole("button", { name: "Take over" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Take over" }).click();
  };
  /** Waits for the grid to be saved: no bar notice and the server holds the text. */
  const saved = (id: string, at: string, text: string, timeout = 20_000) =>
    expect.poll(async () => (await held(id))[at], { timeout, message: `${at} reaches the server` }).toBe(text);

  test("1. A types 20 cells: B sees each within 2 s, without a reload, scroll place unchanged; B cannot type", async ({ browser }) => {
    const id = await make("s5q1 live");
    const a = await open(browser, ADMIN, id);
    const b = await open(browser, lanLogin, id);
    const accepted: Record<string, string> = {};
    try {
      // B scrolls down 10 rows and stays there
      const box = (await b.page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
      await b.page.mouse.move(box.x + 300, box.y + 200);
      await b.page.mouse.wheel(0, 300);
      await expect.poll(() => scrolled(b.page)).toBeGreaterThan(0);
      const place = await scrolled(b.page);
      // rows 10..19, columns A and B: 20 cells, all in view for B
      const worst: number[] = [];
      for (let n = 0; n < 20; n++) {
        const r = 10 + (n >> 1);
        const c = n & 1;
        expect(await ink(b.page, r, c, place), `${addr(r, c)} is empty for B before`).toBe(0);
        const text = `v${n}`;
        await type(a.page, addr(r, c), text);
        accepted[addr(r, c)] = text;
        const t0 = Date.now();
        await expect.poll(() => ink(b.page, r, c, place), { timeout: 2_000, message: `B sees ${addr(r, c)} within 2 s` }).toBeGreaterThan(0);
        worst.push(Date.now() - t0);
      }
      log("1 B sees a typed cell (after A pressed Enter), worst of 20", Math.max(...worst));
      log("1 B sees a typed cell, median of 20", [...worst].sort((x, y) => x - y)[10]!);
      expect(await scrolled(b.page), "B's scroll place did not move").toBe(place);
      await expect(bar(a.page)).toContainText("You are editing");
      await expect(bar(b.page)).toContainText("is editing");
      // B cannot type
      const before = b.cellWrites();
      await type(b.page, "D32", "nope");
      await b.page.waitForTimeout(1_000);
      expect(b.cellWrites(), "B sent no cell write").toBe(before);
      expect((await held(id)).D32).toBeUndefined();
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("2. B asks, A gives while a cell editor is open: A's text is saved, B types, A sees it", async ({ browser }) => {
    const id = await make("s5q1 give");
    const a = await open(browser, ADMIN, id);
    const b = await open(browser, lanLogin, id);
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "first");
      accepted.A1 = "first";
      await saved(id, "A1", "first");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      await b.page.getByRole("button", { name: "Ask to edit" }).click();
      await expect(b.page.getByText(/Waiting for .* to answer/)).toBeVisible();
      // A has a cell editor open with text not yet committed when the request lands
      await type(a.page, "A2", "typed while asked", false);
      const banner = a.page.locator('[data-name="edit-request"]');
      await expect(banner).toBeVisible({ timeout: 10_000 });
      const t0 = Date.now();
      await banner.getByRole("button", { name: "Give control" }).click();
      accepted.A2 = "typed while asked";
      const got = await gotControl(b.page, 15_000);
      log("2 B gets control after A gave it", got - t0);
      await saved(id, "A2", "typed while asked");
      await type(b.page, "B1", "from B");
      accepted.B1 = "from B";
      await saved(id, "B1", "from B");
      const t1 = Date.now();
      await expect.poll(() => ink(a.page, 0, 1), { timeout: 5_000, message: "A sees B's cell" }).toBeGreaterThan(0);
      log("2 A sees B's cell", Date.now() - t1);
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("2b. B types while the grid opens its session again after the grant: a word, Enter, Tab, a paste and a fill all land", async ({ browser }) => {
    const id = await make("s5q1 window");
    const a = await open(browser, ADMIN, id);
    const b = await open(browser, lanLogin, id);
    await b.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(b.page.url()).origin });
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "first");
      accepted.A1 = "first";
      await saved(id, "A1", "first");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      await b.page.getByRole("button", { name: "Ask to edit" }).click();
      const banner = a.page.locator('[data-name="edit-request"]');
      await expect(banner).toBeVisible({ timeout: 10_000 });
      await b.page.evaluate(() => navigator.clipboard.writeText("p1\tp2"));
      // From here every re-open of B's tab takes 3 s, so all of B's keys fall inside it. A new look (Bold) is what makes B re-open.
      let opening = 0;
      await b.page.route(/\/tabs\/[^/]+\/open$/, async (route) => {
        opening++;
        await new Promise((r) => setTimeout(r, 3_000));
        await route.continue().catch(() => {});
        opening--;
      });
      await select(a.page, "A1");
      await a.page.keyboard.press("Control+b");
      await expect.poll(() => opening, { timeout: 10_000, message: "B opens its tab again" }).toBeGreaterThan(0);
      await banner.getByRole("button", { name: "Give control" }).click();
      await gotControl(b.page, 15_000);
      await select(b.page, "B1");
      await b.page.keyboard.type("fast");
      await b.page.keyboard.press("Enter");
      await b.page.keyboard.type("tabbed");
      await b.page.keyboard.press("Tab");
      await b.page.keyboard.type("next");
      await b.page.keyboard.press("Enter");
      await select(b.page, "D1");
      await b.page.keyboard.press("Control+v");
      await select(b.page, "B1:B3");
      await b.page.keyboard.press("Control+d");
      await select(b.page, "G1");
      await b.page.keyboard.type("still open");
      expect(opening, "every key above was pressed while the tab was being opened").toBeGreaterThan(0);
      await expect.poll(() => opening, { timeout: 15_000 }).toBe(0);
      await b.page.waitForTimeout(500);
      await b.page.keyboard.type("!");
      await b.page.keyboard.press("Enter");
      // Ctrl+D copies B1 over B2 and B3
      Object.assign(accepted, { B1: "fast", B2: "fast", B3: "fast", C2: "next", D1: "p1", E1: "p2", G1: "still open!" });
      await saved(id, "G1", "still open!");
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("2c. A inserts a row while B has a draft open, then gives control: B's text is listed, not written into what is another cell now", async ({ browser }) => {
    const id = await make("s5q1 moved");
    const a = await open(browser, ADMIN, id);
    const b = await open(browser, lanLogin, id);
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A5", "row five");
      await saved(id, "A5", "row five");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      await b.page.getByRole("button", { name: "Ask to edit" }).click();
      const banner = a.page.locator('[data-name="edit-request"]');
      await expect(banner).toBeVisible({ timeout: 10_000 });
      await type(b.page, "B5", "beside five", false);
      await insertRowAbove(a.page, 1);
      accepted.A6 = "row five";
      await saved(id, "A6", "row five");
      await banner.getByRole("button", { name: "Give control" }).click();
      await gotControl(b.page, 15_000);
      await b.page.keyboard.press("Enter");
      await expect(recovery(b.page)).toContainText("B5: beside five", { timeout: 10_000 });
      await expect(recovery(b.page)).toContainText("Rows, columns, tabs or objects changed since you typed this");
      // B now sees the moved row and what B types next goes out
      await expect.poll(() => ink(b.page, 5, 0), { timeout: 10_000 }).toBeGreaterThan(0);
      await type(b.page, "B8", "after");
      accepted.B8 = "after";
      await saved(id, "B8", "after");
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("3. the owner takes over from a frozen A: granted after the grace, A wakes with the message and the typed values, no cell of the owner changed", async ({ browser }) => {
    const id = await make("s5q1 frozen");
    const a = await open(browser, lanLogin, id); // A: the editor, B: the owner
    const b = await open(browser, ADMIN, id);
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "a-one");
      accepted.A1 = "a-one";
      await saved(id, "A1", "a-one");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      // two values A typed that are still on their way when the page stops (their requests are held)
      const onTheWay: Route[] = [];
      await a.page.route(/\/tabs\/[^/]+\/cells$/, (route) => void onTheWay.push(route));
      await type(a.page, "A5", "late-1");
      await type(a.page, "A6", "late-2");
      await expect.poll(() => onTheWay.length, { timeout: 10_000 }).toBeGreaterThan(0);
      const cdp = await a.context.newCDPSession(a.page);
      // a page that does not answer: its JavaScript stops (timers, renewals, the stream's handlers) until it is resumed
      await cdp.send("Debugger.enable");
      await cdp.send("Debugger.pause");
      const t0 = Date.now();
      await takeOver(b.page);
      const waited = (await gotControl(b.page, 40_000)) - t0;
      log("3 owner's take-over of a frozen A granted after", waited);
      expect(waited, "the grace of a page that does not answer is 10 s").toBeGreaterThanOrEqual(9_000);
      await type(b.page, "H1", "owner");
      accepted.H1 = "owner";
      await saved(id, "H1", "owner");
      await cdp.send("Debugger.resume");
      await a.page.unroute(/\/tabs\/[^/]+\/cells$/);
      for (const route of onTheWay) await route.continue().catch(() => {});
      // A wakes: the message, and the two typed values in the list
      await expect(a.page.getByText(/You no longer have control/).first()).toBeVisible({ timeout: 30_000 });
      await expect(recovery(a.page)).toBeVisible({ timeout: 20_000 });
      await expect(recovery(a.page)).toContainText("late-1");
      await expect(recovery(a.page)).toContainText("late-2");
      expect((await held(id)).H1, "the owner's cell did not change").toBe("owner");
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("4. A offline types 5 values, is taken over, comes online: all 5 in the list, Copy all has them", async ({ browser }) => {
    const id = await make("s5q1 offline");
    const a = await open(browser, lanLogin, id);
    const b = await open(browser, ADMIN, id);
    await a.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(a.page.url()).origin }).catch(() => {});
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "online");
      accepted.A1 = "online";
      await saved(id, "A1", "online");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      await a.context.setOffline(true);
      const values = ["o1", "o2", "o3", "o4", "o5"];
      for (const [n, v] of values.entries()) await type(a.page, addr(n + 3, 2), v);
      const t0 = Date.now();
      await takeOver(b.page); // A cannot answer: the grace runs out
      const got = await gotControl(b.page, 40_000);
      log("4 owner took over from an A that was offline", got - t0);
      await a.context.setOffline(false);
      await expect(recovery(a.page)).toBeVisible({ timeout: 40_000 });
      for (const v of values) await expect(recovery(a.page)).toContainText(v);
      await recovery(a.page).getByRole("button", { name: "Copy all" }).click();
      const clip = await a.page.evaluate(() => navigator.clipboard.readText());
      for (const v of values) expect(clip, `Copy all has ${v}`).toContain(v);
      for (const n of values.keys()) expect((await held(id))[addr(n + 3, 2)], "nothing of the offline values was accepted").toBeUndefined();
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  test("5a. A closed hard: B gets control after at most 65 s", async ({ browser }) => {
    const id = await make("s5q1 closed");
    // A has a browser of its own, so that killing it cannot touch B.
    const aBrowser = await chromium.launch();
    const a = await open(aBrowser, ADMIN, id);
    const b = await open(browser, lanLogin, id);
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "gone");
      accepted.A1 = "gone";
      await saved(id, "A1", "gone");
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      // A hard close: the whole browser process dies, so no pagehide runs and nothing releases the lease. Only its expiry frees it.
      const cdp = await aBrowser.newBrowserCDPSession();
      await Promise.race([cdp.send("Browser.crash").catch(() => undefined), new Promise((r) => setTimeout(r, 3_000))]);
      const t0 = Date.now();
      // B types while A still holds control: the text stays in the editor (nothing is sent). B presses Enter every second, as a person would.
      await type(b.page, "B1", "after", false);
      await expect
        .poll(
          async () => {
            await b.page.keyboard.press("Enter");
            const got = (await held(id)).B1;
            return got;
          },
          { timeout: 65_000, intervals: [1_000], message: "B writes within 65 s of A being closed" },
        )
        .toBe("after");
      accepted.B1 = "after";
      log("5a B got control after A was closed hard", Date.now() - t0);
      await expect(bar(b.page)).toContainText("You are editing");
    } finally {
      await b.context.close();
      await Promise.race([aBrowser.close().catch(() => {}), new Promise((r) => setTimeout(r, 5_000))]);
    }
    await closing(id, accepted);
  });

  test("5b. A in two tabs: Edit here keeps the first tab's text", async ({ browser }) => {
    const id = await make("s5q1 tabs");
    const one = await open(browser, ADMIN, id);
    const accepted: Record<string, string> = {};
    try {
      await type(one.page, "A1", "tab one", false); // typed, editor open, not committed
      await saved(id, "A1", "tab one", 20_000).catch(() => {}); // may stay local until Enter
      await one.page.keyboard.press("Enter");
      accepted.A1 = "tab one";
      await saved(id, "A1", "tab one");
      const two = await one.context.newPage();
      await two.goto(one.page.url());
      await expect(two.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 30_000 });
      await type(one.page, "A2", "first tab draft", false);
      await expect(bar(two)).toContainText("You are editing in another tab", { timeout: 20_000 });
      const t0 = Date.now();
      await bar(two).getByRole("button", { name: "Edit here" }).click();
      await expect(bar(two)).toContainText(/^\s*You are editing\s*(?!in another)/, { timeout: 20_000 });
      log("5b Edit here moved control to the second tab", Date.now() - t0);
      await expect(bar(one.page)).toContainText("another tab", { timeout: 20_000 });
      accepted.A2 = "first tab draft";
      // the first tab's uncommitted text is kept: committed or listed, never lost
      await one.page.keyboard.press("Enter");
      await expect
        .poll(async () => {
          const onServer = (await held(id)).A2;
          const listed = (await recovery(one.page).count()) > 0 && (await recovery(one.page).innerText()).includes("first tab draft");
          return onServer === "first tab draft" || listed;
        }, { timeout: 20_000 })
        .toBe(true);
      if ((await held(id)).A2 === undefined) delete accepted.A2;
    } finally {
      await one.context.close();
    }
    await closing(id, accepted);
  });

  test("6. G7a over the lease: a non-holder cannot format, merge or paint format, including the mouse release of a paint format after the lease was lost", async ({ browser }) => {
    const id = await make("s5q1 g7a");
    const a = await open(browser, lanLogin, id); // holds first, then loses it to the owner
    const b = await open(browser, ADMIN, id);
    const accepted: Record<string, string> = {};
    try {
      await type(a.page, "A1", "bold me");
      accepted.A1 = "bold me";
      await saved(id, "A1", "bold me");
      // the holder can format
      await select(a.page, "A1");
      await a.page.keyboard.press("Control+b");
      await expect
        .poll(async () => {
          const o = await ada.open(id, TAB);
          const cell = cellAt(o.body.sheet.cells, 0, 0);
          return (o.body.sheet.styles as Json[]).find((s) => s.id === (cell?.s ?? 0))?.b === true;
        }, { timeout: 15_000, message: "the holder's Bold reached the server" })
        .toBe(true);
      // the holder arms Paint format, the owner takes over, then the mouse is released on the grid
      await a.page.getByRole("button", { name: "Paint format", exact: true }).first().click();
      await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
      await takeOver(b.page);
      await gotControl(b.page, 40_000);
      await expect(bar(a.page)).toContainText("is editing", { timeout: 30_000 });
      const before = a.cellWrites();
      const box = (await a.page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
      await a.page.mouse.click(box.x + GUTTER + 4 * COL_W + 20, box.y + HEADER + 4 * ROW_H + 10);
      await a.page.waitForTimeout(1_000);
      expect(a.cellWrites(), "the paint format release sent nothing").toBe(before);
      // a non-holder: toolbar and menu are locked, keys write nothing
      await select(a.page, "A1:B2");
      for (const name of ["Bold", "Fill colour", "Borders"]) {
        await expect(a.page.getByRole("button", { name, exact: true }).first(), `${name} locked`).toHaveAttribute("aria-disabled", "true");
      }
      await a.page.getByRole("menuitem", { name: "Format", exact: true }).click();
      await a.page.getByRole("menuitem", { name: "Merge cells" }).hover();
      await expect(a.page.getByRole("menuitem", { name: "Merge all", exact: true })).toHaveAttribute("aria-disabled", "true");
      await a.page.keyboard.press("Escape");
      await a.page.keyboard.press("Control+b");
      await a.page.waitForTimeout(1_000);
      expect(a.cellWrites(), "no key wrote either").toBe(before);
      const o = await ada.open(id, TAB);
      expect(o.body.sheet.merges ?? [], "no merge").toEqual([]);
      const painted = cellAt(o.body.sheet.cells, 4, 4);
      expect(painted === undefined || (painted.s ?? 0) === 0, "E5 was not painted").toBe(true);
    } finally {
      await a.context.close();
      await b.context.close();
    }
    await closing(id, accepted);
  });

  for (const theme of ["light", "dark"] as const) {
    test(`7. a comment follows its cell when another person inserts a row above, for both, and goes back with the undo (${theme})`, async ({ browser }) => {
      const id = await make("s5q1 comment");
      const a = await open(browser, ADMIN, id, theme);
      const b = await open(browser, lanLogin, id, theme);
      const accepted: Record<string, string> = {};
      try {
        await type(a.page, "B4", "asked about");
        accepted.B4 = "asked about";
        await saved(id, "B4", "asked about");
        // B, who does not hold control, comments on B4: a comment needs no control
        await expect(bar(b.page)).toContainText("is editing", { timeout: 10_000 });
        await commentsToggle(b.page).click();
        await select(b.page, "B4");
        const box = b.page.getByRole("textbox", { name: "Comment on Budget!B4" });
        await box.fill("is this right?");
        await b.page.getByRole("button", { name: "Comment", exact: true }).click();
        await expect(b.page.getByRole("button", { name: "Show Budget!B4" })).toBeVisible({ timeout: 10_000 });
        await commentsToggle(a.page).click();
        await expect(a.page.getByRole("button", { name: "Show Budget!B4" })).toBeVisible({ timeout: 10_000 });
        for (const [who, p] of [["A", a.page], ["B", b.page]] as const) {
          await expect.poll(() => marker(p, 3, 1), { timeout: 10_000, message: `${who} sees the marker on B4` }).toBeGreaterThan(0);
        }
        // `up`: an inserted row has the default 21 px, so what is below it sits 9 px higher than 30 px rows would
        const shown = async (at: string, r: number, gone: number, up: number) => {
          for (const [who, p] of [["A", a.page], ["B", b.page]] as const) {
            await expect(p.getByRole("button", { name: `Show Budget!${at}` }), `${who}'s pane says ${at}`).toBeVisible({ timeout: 10_000 });
            await expect.poll(() => marker(p, r, 1, up), { timeout: 10_000, message: `${who} sees the marker on ${at}` }).toBeGreaterThan(0);
            expect(await marker(p, gone, 1, up), `${who} sees no marker where it was`).toBe(0);
            await expect.poll(() => ink(p, r, 1, up), { timeout: 10_000, message: `${who} sees the text on ${at}` }).toBeGreaterThan(0);
          }
        };
        const t0 = Date.now();
        await insertRowAbove(a.page, 1);
        await shown("B5", 4, 3, ROW_H - 21);
        log("7 the comment is on its moved cell for both", Date.now() - t0);
        delete accepted.B4;
        accepted.B5 = "asked about";
        await saved(id, "B5", "asked about");
        await undo(a.page);
        await shown("B4", 3, 4, 0);
        delete accepted.B5;
        accepted.B4 = "asked about";
        // The person who wrote it goes on in the same thread
        await b.page.getByRole("textbox", { name: "Reply" }).fill("found it");
        await b.page.getByRole("button", { name: "Reply to thread at Budget!B4" }).click();
        await expect(a.page.getByText("found it")).toBeVisible({ timeout: 10_000 });
        await shot(b.page, `comment-${theme}`);
      } finally {
        await a.context.close();
        await b.context.close();
      }
      await closing(id, accepted);
    });
  }

  test("7b. a view-only person: with the comment right they comment and cannot edit; without it they read the threads and get no box", async ({ browser }) => {
    const id = await make("s5q1 viewers");
    const none = await make("s5q1 no threads");
    const role = await ada.call("POST", "/api/control-plane/access/roles", { scope: "workspace", name: `s5_q1_read_${randomBytes(3).toString("hex")}` });
    expect(role.status, JSON.stringify(role.body)).toBeLessThan(300);
    cleanup.push(() => ada.call("DELETE", `/api/control-plane/access/roles/${role.body.id}`));
    const set = await ada.call("PUT", `/api/control-plane/access/roles/${role.body.id}/permissions`, { permissions: ["sheet:read"] });
    expect(set.status, JSON.stringify(set.body)).toBeLessThan(300);
    const vera = await person("Vera", "ws_viewer");
    const rae = await person("Rae", role.body.name as string);
    const v = await open(browser, vera, id);
    const r = await open(browser, rae, id);
    try {
      // No thread yet: the one who may comment has the button, the other has no comments at all
      await expect(commentsToggle(v.page)).toBeVisible({ timeout: 10_000 });
      await expect(commentsToggle(r.page)).toHaveCount(0);
      await commentsToggle(v.page).click();
      await select(v.page, "C3");
      await v.page.getByRole("textbox", { name: "Comment on Budget!C3" }).fill("from a viewer");
      await v.page.getByRole("button", { name: "Comment", exact: true }).click();
      await expect(v.page.getByRole("button", { name: "Show Budget!C3" })).toBeVisible({ timeout: 10_000 });
      await expect.poll(() => marker(v.page, 2, 2), { timeout: 10_000 }).toBeGreaterThan(0);
      // Commenting is not editing: no control, and typing writes nothing
      await expect(bar(v.page).getByRole("button", { name: /Done editing|Take over|Ask to edit/ })).toHaveCount(0);
      await type(v.page, "C3", "nope");
      expect(v.cellWrites()).toBe(0);
      // The thread reaches the reader without the right: marker and text, nothing to write with
      await expect(commentsToggle(r.page)).toBeVisible({ timeout: 10_000 });
      await commentsToggle(r.page).click();
      await expect(r.page.getByText("from a viewer")).toBeVisible();
      await expect.poll(() => marker(r.page, 2, 2), { timeout: 10_000 }).toBeGreaterThan(0);
      const pane = r.page.locator('[data-name="comments-panel"]');
      await expect(pane.getByRole("textbox")).toHaveCount(0);
      await expect(pane.getByRole("button", { name: /Reply|Resolve thread|Edit comment|Delete comment/ })).toHaveCount(0);
      await cellMenu(r.page, 2, 2);
      await expect(r.page.getByRole("menuitem", { name: "Add comment" })).toHaveCount(0);
      await r.page.keyboard.press("Escape");
      const reader = await Api.login("rae", rae);
      try {
        const held0 = await reader.call("GET", `/api/v1/ws/${WS}/sheets/${none}/edit?client=${crypto.randomUUID()}`);
        expect(held0.body.can.comment).toBe(false);
      } finally {
        await reader.dispose();
      }
    } finally {
      await v.context.close();
      await r.context.close();
    }
    await closing(id, {});
  });

  for (const theme of ["light", "dark"] as const) {
    test(`7c. a comment whose row is deleted, whose cell is overwritten or whose tab goes is detached and says why; the undo puts it back (${theme})`, async ({ browser }) => {
      const id = await make("s5q1 detached", [{ key: "t2", name: "Plan", kind: "sheet" }]);
      const a = await open(browser, ADMIN, id, theme);
      const b = await open(browser, lanLogin, id, theme);
      const both = [["A", a.page], ["B", b.page]] as const;
      const accepted: Record<string, string> = {};
      const comment = async (tab: string, r: number, c: number, body: string) => {
        const rev = Number((await lan.workbook(id)).etag.replace(/\D/g, ""));
        const made = await lan.call("POST", `/api/v1/ws/${WS}/sheets/${id}/comments`, { rev, anchor: { kind: "cell", tab, r, c }, body, mentions: [] });
        expect(made.status, JSON.stringify(made.body)).toBe(201);
      };
      try {
        for (const [at, text] of [["B4", "on a row"], ["B7", "in the way"], ["D10", "moving"]] as const) {
          await type(a.page, at, text);
          accepted[at] = text;
          await saved(id, at, text);
        }
        await comment(TAB, 3, 1, "about the row");
        await comment(TAB, 6, 1, "about the cell");
        await comment("t2", 0, 0, "about the plan");
        for (const [who, p] of both) {
          await expect(commentsToggle(p), `${who} counts three threads`).toHaveAccessibleName("Comments, 3 open", { timeout: 10_000 });
          await commentsToggle(p).click();
          await expect(p.getByRole("button", { name: "Show Budget!B4" })).toBeVisible();
          await expect.poll(() => marker(p, 3, 1), { timeout: 10_000, message: `${who} sees the marker on B4` }).toBeGreaterThan(0);
        }
        const filter = (p: Page, name: string) => p.locator('[data-name="comments-panel"]').getByRole("button", { name });
        const detachedAs = async (n: number, why: string, body: string) => {
          for (const [who, p] of both) {
            await expect(filter(p, `Detached (${n})`), `${who}: ${why}`).toBeVisible({ timeout: 10_000 });
            await filter(p, `Detached (${n})`).click();
            const thread = p.getByRole("article", { name: why });
            await expect(thread, who).toContainText(body);
            await expect(thread.getByRole("button", { name: /^Show / }), "nowhere to go").toHaveCount(0);
          }
        };

        // The row goes: detached with the reason, no marker left on what is row 4 now
        await rowMenu(a.page, 3, /^Delete row/);
        await detachedAs(1, "Cell deleted (was B4)", "about the row");
        for (const [who, p] of both) {
          await expect.poll(() => marker(p, 3, 1), { message: `${who} sees no marker on row 4` }).toBe(0);
          // The cells follow too: row 4 is empty now and "in the way" went up to row 6, under its marker.
          await expect.poll(() => ink(p, 3, 1), { timeout: 5_000, message: `${who} sees the text of row 4 go` }).toBe(0);
          await expect.poll(() => ink(p, 5, 1), { timeout: 5_000, message: `${who} sees B7's text on B6` }).toBeGreaterThan(0);
          expect(await marker(p, 5, 1), `${who} sees the marker beside it`).toBeGreaterThan(0);
        }
        await shot(b.page, `detached-${theme}`);
        expect((await held(id)).B4).toBeUndefined();
        // The undo brings the row, its text and its comment back for both
        await undo(a.page);
        for (const [who, p] of both) {
          await expect(filter(p, "Detached (0)"), who).toBeVisible({ timeout: 10_000 });
          await filter(p, "Open (3)").click();
          await expect(p.getByRole("button", { name: "Show Budget!B4" })).toBeVisible();
          await expect.poll(() => marker(p, 3, 1), { timeout: 10_000, message: `${who} sees the marker on B4 again` }).toBeGreaterThan(0);
          await expect.poll(() => ink(p, 3, 1), { timeout: 10_000, message: `${who} sees the text on B4 again` }).toBeGreaterThan(0);
        }

        // Another cell is moved onto B7
        await a.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(a.page.url()).origin });
        await select(a.page, "D10");
        await a.page.keyboard.press("Control+x");
        await select(a.page, "B7");
        await a.page.keyboard.press("Control+v");
        await detachedAs(1, "Cell overwritten (was B7)", "about the cell");
        delete accepted.D10;
        accepted.B7 = "moving";
        await saved(id, "B7", "moving");
        // A detached thread still takes a reply
        const thread = b.page.getByRole("article", { name: "Cell overwritten (was B7)" });
        await thread.getByRole("textbox", { name: "Reply" }).fill("kept for later");
        await thread.getByRole("button", { name: "Reply to thread at Cell overwritten (was B7)" }).click();
        await expect(a.page.getByText("kept for later")).toBeVisible({ timeout: 10_000 });

        // The tab goes
        await a.page.getByRole("tab", { name: /^Plan/ }).click({ button: "right" });
        await a.page.getByRole("menuitem", { name: /^Delete/ }).click();
        const confirm = a.page.getByRole("alertdialog").getByRole("button", { name: /^Delete/ });
        if (await confirm.isVisible({ timeout: 2_000 }).catch(() => false)) await confirm.click();
        await detachedAs(2, "Tab deleted (was A1)", "about the plan");
      } finally {
        await a.context.close();
        await b.context.close();
      }
      await closing(id, accepted);
    });
  }

  test("9. on a server set to doc_schema 1 a workbook with comments keeps schema 1 and gains no field", async ({ browser }) => {
    test.skip(process.env.EGRET_E2E_SHEETS_DOC_SCHEMA !== "1", "opt-in: EGRET_E2E_SHEETS_DOC_SCHEMA=1, for a server that is set to 1");
    const id = await make("s5q1 schema");
    const a = await open(browser, ADMIN, id);
    try {
      const before = (await ada.workbook(id)).doc;
      expect(before.schema).toBe(1);
      expect(before.tabs[0].objects, "no objects list").toBeUndefined();
      const puts: Json[] = [];
      a.page.on("request", (r) => {
        if (r.method() === "PUT" && r.url().endsWith(`/sheets/${id}`)) puts.push(r.postDataJSON());
      });
      await a.page.getByRole("tab", { name: /^Budget/ }).dblclick();
      await a.page.keyboard.press("Control+a");
      await a.page.keyboard.type("Costs");
      await a.page.keyboard.press("Enter");
      await expect.poll(async () => (await ada.workbook(id)).doc.tabs[0].name, { timeout: 15_000 }).toBe("Costs");
      expect(puts.length).toBeGreaterThan(0);
      for (const put of puts) expect(put.doc.schema).toBe(1);
      const after = (await ada.workbook(id)).doc;
      expect({ ...after, tabs: after.tabs.map((t: Json) => ({ ...t, name: "" })) }).toEqual({ ...before, tabs: before.tabs.map((t: Json) => ({ ...t, name: "" })) });
    } finally {
      await a.context.close();
    }
  });

  test.fixme("8. a formula over a connected table: each user sees their own totals (waits for G3)", async () => {});
});
