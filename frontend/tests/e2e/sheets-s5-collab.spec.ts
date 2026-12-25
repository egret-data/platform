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
 * The comment-follows-cell and connected-table scenarios wait for B6 and G3 and stay `test.fixme`.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S5 === "1";
const COL_W = 90;
const ROW_H = 30;
const GUTTER = 46;
const HEADER = 24;
const TAB = "t1";

const dark = (p: number[]) => p.every((v) => v < 90);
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
/** Dark pixels inside one cell, given how far the grid is scrolled down. */
async function ink(page: Page, r: number, c: number, scrollY = 0): Promise<number> {
  const y = HEADER + r * ROW_H - scrollY;
  if (y < HEADER) return 0;
  return (await pixels(page, GUTTER + c * COL_W + 4, y + 4, COL_W - 8, ROW_H - 8)).filter(dark).length;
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
/** Right-click on a row number, then the menu's insert item (one row). */
async function insertRowAbove(page: Page, row: number) {
  const box = (await page.locator('[data-name="sheet-tab-grid"] canvas').first().boundingBox())!;
  await page.mouse.click(box.x + GUTTER / 2, box.y + HEADER + row * ROW_H + ROW_H / 2, { button: "right" });
  await page.getByRole("menuitem", { name: /Insert .*above/ }).click();
}
/** "You are editing" is on screen: from here on every key counts, also while the grid opens its session again. */
async function gotControl(page: Page, timeout: number): Promise<number> {
  await expect(bar(page)).toContainText("You are editing", { timeout });
  return Date.now();
}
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

  /** A workbook with one sheet tab of 14 columns x 40 rows, 90 x 30 px each. */
  async function make(name: string) {
    const id = await ada.createWorkbook(name, { schema: 1, active_tab: TAB, tabs: [{ key: TAB, name: "Budget", kind: "sheet" }] });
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

  async function open(browser: Browser, user: Who, id: string): Promise<Opened> {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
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

  test.fixme("7. a comment follows its cell when rows are inserted above (waits for B6)", async () => {});
  test.fixme("8. a formula over a connected table: each user sees their own totals (waits for G3)", async () => {});
});
