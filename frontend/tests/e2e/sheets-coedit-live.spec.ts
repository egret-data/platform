import { readFileSync } from "node:fs";
import { expect, test, type Browser, type Page, type Route } from "@playwright/test";
import { ADMIN, Api, WS, type Json } from "./sheetsS2Real";
import {
  Book, FX, RIGHTS_ENABLED, browserOf, forbiddenIn, goTo, record, rowCount, sheet, signIn, table, type Person,
} from "./sheetsRightsReal";

/**
 * Co-editing T17: live browser tests against the real stack of `deploy/sheets-e2e` with `sheets.coedit = on`.
 * Opt-in: `just sheets-e2e-coedit-test` (needs the switch-on server and a frontend build with co-editing; see
 * deploy/sheets-e2e/README.md). Every test makes its own workbook and moves it to the trash; the setting is turned
 * on for the run and put back afterwards. No sleeps: every wait is an expectation on the server or the screen.
 */
const ENABLED = RIGHTS_ENABLED && process.env.EGRET_E2E_SHEETS_COEDIT === "1";
const SCROLLER = '[data-name="sheet-tab-grid"] .dvn-scroller';
const AXE = "node_modules/axe-core/axe.min.js";

const escapeName = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const tab = (page: Page, name: string) => page.getByRole("tab", { name: new RegExp(`^${escapeName(name)}(?:\\s|—|$)`) });

async function openSoon(page: Page) {
  await expect(page.locator(SCROLLER).first()).toBeVisible({ timeout: 60_000 });
}

async function openBook(page: Page, book: Book) {
  await goTo(page, book);
  await openSoon(page);
}

async function openTab(page: Page, name: string) {
  await tab(page, name).click();
  await expect(tab(page, name)).toHaveAttribute("aria-selected", "true", { timeout: 30_000 });
  await openSoon(page);
}

async function goToCell(page: Page, at: string) {
  const name = page.getByRole("textbox", { name: "Name box" });
  await name.fill(at);
  await name.press("Enter");
  await expect.poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')?.contains(document.activeElement) === true)).toBe(true);
}

async function cellValue(page: Page, at: string): Promise<string> {
  await goToCell(page, at);
  return page.getByRole("textbox", { name: "Formula bar" }).inputValue();
}

async function expectCell(page: Page, at: string, text: string, timeout = 30_000) {
  await expect.poll(() => cellValue(page, at), { timeout }).toBe(text);
}

async function typeAt(page: Page, at: string, text: string) {
  await goToCell(page, at);
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

const presence = (page: Page, people: number) =>
  expect(page.getByRole("button", { name: people === 1 ? "1 person here" : `${people} people here` })).toBeVisible({ timeout: 30_000 });

async function browserAs(browser: Browser, email: string, password: string) {
  const context = await browser.newContext({ baseURL: FX.base_url as string, viewport: { width: 1440, height: 900 }, permissions: ["clipboard-read", "clipboard-write"] });
  const reply = await context.request.post("/api/auth/login", { data: { email, password } });
  expect(reply.status(), `login ${email}`).toBe(200);
  return { context, page: await context.newPage() };
}

/** Holds the next `POST .../cells` request until released, so a read or an insert can happen while that write waits. */
async function holdNextCellsWrite(page: Page) {
  const matches = (url: URL) => url.pathname.endsWith("/cells");
  let release!: () => void;
  const held = new Promise<void>(resolve => {
    release = resolve;
  });
  let hit!: () => void;
  const first = new Promise<void>(resolve => {
    hit = resolve;
  });
  let seen = 0;
  const handler = async (route: Route) => {
    const request = route.request();
    if (request.method() === "POST" && matches(new URL(request.url()))) {
      seen += 1;
      if (seen === 1) {
        hit();
        await held;
      }
    }
    await route.continue();
  };
  await page.route(matches, handler);
  return { first, release, restore: () => page.unroute(matches, handler) };
}

async function rowHeaderMenu(page: Page, row: number, item: RegExp) {
  const b = (await page.locator(SCROLLER).first().boundingBox())!;
  await page.mouse.click(b.x + 20, b.y + 24 + row * 21 + 10, { button: "right" });
  await page.getByRole("menuitem", { name: item }).click();
}

async function deleteTab(page: Page, name: string) {
  await tab(page, name).click({ button: "right" });
  await page.getByRole("menu", { name: `Tab ${name}` }).getByRole("menuitem", { name: "Delete" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete tab" }).click();
}

/** axe violations of the serious or critical kind inside `of`. */
async function serious(page: Page, of: string) {
  // The CSP of the served app refuses an added <script>; evaluate is not subject to it.
  await page.evaluate(readFileSync(AXE, "utf8"));
  return page.evaluate(async where => {
    const axe = (window as unknown as { axe: { run: (c: unknown, o: object) => Promise<{ violations: { id: string; impact: string | null; nodes: { html: string }[] }[] }> } }).axe;
    const { violations } = await axe.run(where, { resultTypes: ["violations"] });
    return violations.filter(v => v.impact === "serious" || v.impact === "critical").map(v => `${v.id}: ${v.nodes.map(n => n.html.slice(0, 160)).join(" | ")}`);
  }, of);
}

const plainSheet = (): Json[] => [sheet("s1", "Plan"), sheet("s2", "Notes")];

test.describe("Sheets: editing together on the real server (T17)", () => {
  test.skip(!ENABLED, "opt-in: just sheets-e2e-coedit-test (needs the sheets-e2e stack and the switch-on server)");
  test.setTimeout(180_000);

  let admin: Api;
  let previous = "off";

  test.beforeAll(async () => {
    if (!ENABLED) return;
    admin = await Api.login("admin", ADMIN);
    const before = await admin.settings();
    previous = (before.body?.coedit as string | undefined) ?? "off";
    const on = await admin.putSettings({ coedit: "on" });
    if (on.status >= 300) {
      throw new Error(`this stack cannot co-edit (${on.status} ${JSON.stringify(on.body)}); it needs the switch-on build (coedit::READY = true) and a frontend with the co-editing screens`);
    }
    expect(on.status, JSON.stringify(on.body)).toBe(200);
  });

  test.afterAll(async () => {
    if (!ENABLED) return;
    await admin?.putSettings({ coedit: previous });
    await admin?.dispose();
  });

  test("two and three browsers: type and see each other; the same cell goes to the last writer, who is named", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit typing", plainSheet());
    const [a, b, c] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north"), browserOf(browser, "masked")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      await openBook(c.page, book);
      await Promise.all([presence(a.page, 2), presence(b.page, 2), presence(c.page, 2)]);

      await typeAt(a.page, "A1", "from all");
      await Promise.all([expectCell(b.page, "A1", "from all"), expectCell(c.page, "A1", "from all")]);
      await typeAt(c.page, "B2", "from masked");
      await Promise.all([expectCell(a.page, "B2", "from masked"), expectCell(b.page, "B2", "from masked")]);
      await typeAt(b.page, "C3", "from north");
      await Promise.all([expectCell(a.page, "C3", "from north"), expectCell(c.page, "C3", "from north")]);

      // The same cell: the last writer wins; the earlier writer is told who changed it.
      await typeAt(b.page, "D4", "north first");
      await expectCell(a.page, "D4", "north first");
      await typeAt(a.page, "D4", "all last");
      await expectCell(c.page, "D4", "all last");
      await expect(b.page.locator('[data-name="coedit-status"]'), "the overwritten writer sees who changed the cell").toContainText(/changed D4/, { timeout: 30_000 });
    } finally {
      await Promise.all([a.context.close(), b.context.close(), c.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("a row inserted above while the other types below moves their waiting write down", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit insert", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    const hold = await holdNextCellsWrite(b.page);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      await typeAt(a.page, "A1", "top");
      await expectCell(b.page, "A1", "top");

      // North's write on row 5 waits in flight on its old base while All inserts a row above row 1.
      await typeAt(b.page, "A5", "below");
      await hold.first;
      await rowHeaderMenu(a.page, 0, /^Insert 1 row above/);
      await expectCell(a.page, "A2", "top");
      hold.release();

      // The waiting write is rebased past the insert: row 5 became row 6 on both screens.
      await expectCell(a.page, "A6", "below");
      await expectCell(b.page, "A6", "below");
      await expectCell(a.page, "A1", "");
      await expectCell(b.page, "A1", "");
    } finally {
      await hold.restore().catch(() => undefined);
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("undo takes back only my own change; a cell someone else overwrote is kept and said", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit undo", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);

      await typeAt(a.page, "B2", "mine");
      await expectCell(b.page, "B2", "mine");
      await typeAt(b.page, "B2", "theirs");
      await expectCell(a.page, "B2", "theirs");

      const undo = a.page.getByRole("button", { name: "Undo", exact: true });
      await expect(undo).toBeEnabled({ timeout: 20_000 });
      await undo.click();
      await expect(a.page.locator('[data-name="coedit-status"]')).toContainText(/were kept because .* changed them/, { timeout: 30_000 });
      await expectCell(b.page, "B2", "theirs");

      // A cell of my own that nobody touched is taken back.
      await typeAt(a.page, "D2", "mine alone");
      await expectCell(b.page, "D2", "mine alone");
      await expect(undo).toBeEnabled({ timeout: 20_000 });
      await undo.click();
      await expectCell(b.page, "D2", "");
      await expectCell(a.page, "D2", "");
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("deleting a sheet someone is on opens the next sheet for them and says why", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit delete tab", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      await openTab(b.page, "Notes");
      await expect(a.page.getByRole("tab", { name: /^Notes —/ })).toBeVisible({ timeout: 30_000 });
      await deleteTab(a.page, "Notes");
      await expect(a.page.getByRole("tab", { name: /^Notes/ })).toHaveCount(0);
      await expect(b.page.getByText('The tab "Notes" was deleted by another editor. Showing "Plan".')).toBeVisible({ timeout: 30_000 });
      await expect(tab(b.page, "Plan")).toHaveAttribute("aria-selected", "true");
      await openSoon(b.page);
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("restoring an earlier version puts it back for everybody", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit restore version", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      // Autosaves of everyone fold into one version row for ten minutes; version 1, the new workbook, never takes them.
      await typeAt(a.page, "A1", "v1");
      await expectCell(b.page, "A1", "v1");
      await typeAt(a.page, "A1", "v2");
      await expectCell(b.page, "A1", "v2");

      await a.page.getByRole("menuitem", { name: "File", exact: true }).click();
      await a.page.getByRole("menuitem", { name: "Version history" }).click();
      const restore = a.page.getByRole("button", { name: "Restore version 1" });
      await expect(restore).toBeEnabled({ timeout: 30_000 });
      await restore.click();
      await expectCell(b.page, "A1", "", 45_000);
      await expectCell(a.page, "A1", "", 45_000);
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("offline: the banner says so, the text stays, and it lands once when the connection returns", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit offline", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      await a.context.setOffline(true);
      await typeAt(a.page, "A1", "offline text");
      await expect(a.page.locator('[data-name="coedit-banner"]')).toContainText("Offline. Your changes will be sent when you reconnect.", { timeout: 20_000 });
      expect(await cellValue(a.page, "A1")).toBe("offline text");
      expect(await cellValue(b.page, "A1")).toBe("");

      await a.context.setOffline(false);
      await expectCell(b.page, "A1", "offline text", 45_000);
      await expect(a.page.locator('[data-name="coedit-banner"]')).not.toBeVisible({ timeout: 30_000 });
      await expectCell(a.page, "A1", "offline text");
    } finally {
      await a.context.setOffline(false).catch(() => undefined);
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  // The three below force the timing instead of waiting for a busy machine to hit it. They need a built app (the queue is its own chunk).
  const QUEUE_CHUNK = "**/assets/coeditQueue-*.js";
  const saveState = (page: Page) => page.locator('[data-name="title-row"] [role="status"]');

  test("typed while the queue's module is still loading: shown, not Saved, and it lands once", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit slow module", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    let release = () => {};
    const held = new Promise<void>(resolve => (release = resolve));
    let asked = 0;
    let writes = 0;
    await a.context.route(QUEUE_CHUNK, async route => {
      asked += 1;
      await held;
      await route.continue();
    });
    a.page.on("request", request => {
      if (request.method() === "POST" && new URL(request.url()).pathname.endsWith("/cells")) writes += 1;
    });
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await expect.poll(() => asked, { timeout: 30_000 }).toBeGreaterThan(0);
      await typeAt(a.page, "A1", "early");
      expect(await cellValue(a.page, "A1")).toBe("early");
      await expect(saveState(a.page)).not.toHaveText("Saved");
      release();
      await expectCell(b.page, "A1", "early", 45_000);
      await expect(saveState(a.page)).toHaveText("Saved");
      expect(writes).toBe(1);
    } finally {
      release();
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("the queue's module does not load: the text is kept, the page reloads on reconnect and sends it", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit lost module", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    let block = true;
    let failed = 0;
    await a.context.route(QUEUE_CHUNK, route => {
      if (!block) return route.continue();
      failed += 1;
      return route.abort("internetdisconnected");
    });
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await expect.poll(() => failed, { timeout: 30_000 }).toBeGreaterThan(0);
      await expect(a.page.getByText("Editing together could not load.").first()).toBeVisible({ timeout: 20_000 });
      await a.context.setOffline(true);
      await typeAt(a.page, "A1", "kept text");
      expect(await cellValue(a.page, "A1")).toBe("kept text");
      await expect(saveState(a.page)).not.toHaveText("Saved");
      expect(await cellValue(b.page, "A1")).toBe("");

      block = false;
      const reloaded = a.page.waitForEvent("load", { timeout: 30_000 });
      await a.context.setOffline(false);
      await reloaded;
      await expectCell(b.page, "A1", "kept text", 45_000);
      await expectCell(a.page, "A1", "kept text");
      await expect(saveState(a.page)).toHaveText("Saved", { timeout: 30_000 });
    } finally {
      await a.context.setOffline(false).catch(() => undefined);
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("a write whose answer is lost is not called Saved, and lands once", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit lost answer", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    const ids: string[] = [];
    let drop = true;
    await a.context.route(/\/tabs\/[^/]+\/cells$/, async route => {
      if (route.request().method() !== "POST") return route.continue();
      ids.push(route.request().headers()["x-egret-sheet-write"] ?? "");
      if (!drop) return route.continue();
      await route.fetch(); // the server has it
      return route.abort("internetdisconnected");
    });
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      await typeAt(a.page, "A1", "once");
      await expectCell(b.page, "A1", "once", 45_000);
      await expect.poll(() => ids.length).toBeGreaterThan(0);
      await expect(saveState(a.page)).not.toHaveText("Saved");
      expect(await cellValue(a.page, "A1")).toBe("once");
      drop = false;
      await expect(saveState(a.page)).toHaveText("Saved", { timeout: 60_000 });
      expect(new Set(ids).size).toBe(1);
      await expectCell(a.page, "A1", "once");
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  for (const failure of ["offline", "lost answer"] as const) {
    test(`typed before the screen knows the workbook is shared (${failure}): not dropped, and it lands once`, async ({ browser }) => {
      const owner = await signIn("all");
      const book = await Book.make(owner, `coedit early ${failure}`, plainSheet());
      const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
      let release = () => {};
      const held = new Promise<void>(resolve => (release = resolve));
      // The stream's first message is what says the workbook is edited together.
      await a.context.route(/\/stream(\?|$)/, async route => {
        await held;
        await route.continue();
      });
      const ids: string[] = [];
      let drop = true;
      await a.context.route(/\/tabs\/[^/]+\/cells$/, async route => {
        if (route.request().method() !== "POST") return route.continue();
        ids.push(route.request().headers()["x-egret-sheet-write"] ?? "");
        if (!drop) return route.continue();
        drop = false;
        if (failure === "lost answer") await route.fetch(); // the server has it
        return route.abort("internetdisconnected");
      });
      try {
        await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
        await typeAt(a.page, "A1", "early");
        await expect.poll(() => ids.length).toBeGreaterThan(0);
        await expect(saveState(a.page)).not.toHaveText("Saved");
        release();
        await expectCell(b.page, "A1", "early", 45_000);
        await expectCell(a.page, "A1", "early");
        await expect(saveState(a.page)).toHaveText("Saved", { timeout: 30_000 });
        expect(ids).toHaveLength(2);
        expect(ids[1]).toBe(ids[0]);
      } finally {
        release();
        await Promise.all([a.context.close(), b.context.close()]);
        await owner.trash(book.id);
        await owner.dispose();
      }
    });
  }

  test("reload with unsent work sends it again with the same write id", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit reload", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    const writeIds: string[] = [];
    a.page.on("request", request => {
      if (request.method() === "POST" && new URL(request.url()).pathname.endsWith("/cells")) {
        const id = request.headers()["x-egret-sheet-write"];
        if (id !== undefined) writeIds.push(id);
      }
    });
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      // Hold the first cell write forever; the reload drops that request and the restored copy goes again.
      await a.page.evaluate(() => {
        const own = window.fetch.bind(window);
        const seen: string[] = [];
        (window as unknown as { __writeIds: string[] }).__writeIds = seen;
        let held = false;
        window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
          if (/\/tabs\/[^/]+\/cells(\?|$)/.test(url) && (init?.method ?? "GET").toUpperCase() === "POST") {
            const id = new Headers(init?.headers).get("X-Egret-Sheet-Write");
            if (id !== null) seen.push(id);
            if (!held) {
              held = true;
              return new Promise<Response>(() => undefined);
            }
          }
          return own(input, init);
        };
      });
      await typeAt(a.page, "B2", "after reload");
      await expect.poll(() => a.page.evaluate(() => (window as unknown as { __writeIds?: string[] }).__writeIds?.length ?? 0), { timeout: 20_000 }).toBeGreaterThan(0);
      const firstId = await a.page.evaluate(() => (window as unknown as { __writeIds: string[] }).__writeIds[0]!);
      await a.page.addInitScript(() => {
        const own = window.fetch.bind(window);
        const seen: string[] = [];
        (window as unknown as { __writeIds: string[] }).__writeIds = seen;
        window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
          const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
          if (/\/tabs\/[^/]+\/cells(\?|$)/.test(url) && (init?.method ?? "GET").toUpperCase() === "POST") {
            const id = new Headers(init?.headers).get("X-Egret-Sheet-Write");
            if (id !== null) seen.push(id);
          }
          return own(input, init);
        };
      });

      await a.page.reload();
      await openBook(a.page, book);
      await expectCell(b.page, "B2", "after reload", 45_000);
      await expect.poll(() => a.page.evaluate(id => ((window as unknown as { __writeIds?: string[] }).__writeIds ?? []).filter(x => x === id).length, firstId), { timeout: 45_000 }).toBeGreaterThanOrEqual(1);
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("keyboard only: reach the grid, type, undo and keep nothing from the pointer", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit keyboard", plainSheet());
    const { context, page } = await browserOf(browser, "all");
    try {
      await openBook(page, book);
      let reached = false;
      for (let i = 0; i < 80 && !reached; i++) {
        await page.keyboard.press("Tab");
        reached = await page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')?.contains(document.activeElement) === true);
      }
      expect(reached, "Tab reaches the grid").toBe(true);
      await page.keyboard.press("ArrowRight");
      await page.keyboard.press("ArrowDown");
      const answered = page.waitForResponse(r => r.request().method() === "POST" && /\/tabs\/s1\/cells(\?|$)/.test(r.url()) && r.status() === 200, { timeout: 30_000 });
      const readBack = page.waitForResponse(r => r.request().method() === "POST" && /\/tabs\/s1\/cells\/read$/.test(r.url()), { timeout: 30_000 });
      await page.keyboard.type("keyboard only");
      await page.keyboard.press("Enter");
      await answered;
      await readBack;
      await expect.poll(async () => (await book.ok("POST", "/tabs/s1/cells/read", { range: { r0: 1, c0: 1, r1: 1, c1: 1 } })).cells.find((c: Json) => c.r === 1 && c.c === 1)?.i, { timeout: 30_000 }).toBe("keyboard only");
      await expect.poll(() => page.evaluate(() => document.querySelector('[data-name="sheet-tab-grid"]')?.contains(document.activeElement) === true), { timeout: 10_000 }).toBe(true);
      await page.keyboard.press("ControlOrMeta+z");
      await expect.poll(async () => (await book.ok("POST", "/tabs/s1/cells/read", { range: { r0: 1, c0: 1, r1: 1, c1: 1 } })).cells.length, { timeout: 30_000 }).toBe(0);
    } finally {
      await context.close();
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("axe: no serious finding on the edited-together sheet, its bars and the people list", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit axe", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await Promise.all([presence(a.page, 1), presence(b.page, 1)]);
      expect(await serious(b.page, '[data-name="shell-bars"]')).toEqual([]);
      expect(await serious(b.page, '[data-name="workbook-grid-area"]')).toEqual([]);
      await b.page.getByRole("button", { name: "1 person here" }).click();
      const list = b.page.getByRole("list", { name: "People here" });
      await expect(list).toBeVisible();
      expect(await serious(b.page, 'ul[aria-label="People here"]')).toEqual([]);
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("leak check, three people and a refused source: answers, stream and page hold nothing another person may not see", async ({ browser }) => {
    const deniedEmail = `sheets_coedit_refused_${Date.now().toString(36)}@egret.local`;
    const deniedPassword = "Sheets-refused-1!";
    const users = await admin.call("GET", "/api/control-plane/users");
    const rows: Json[] = Array.isArray(users.body) ? users.body : (users.body?.items ?? []);
    let deniedId = (rows.find(u => u.email === deniedEmail)?.id as string | undefined) ?? "";
    if (deniedId === "") {
      const created = await admin.call("POST", "/api/control-plane/users", { email: deniedEmail, name: "sheets_coedit_refused", password: deniedPassword });
      expect(created.status, JSON.stringify(created.body)).toBeLessThan(300);
      deniedId = created.body.id as string;
    }
    const member = await admin.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: deniedId, role: "ws_editor" });
    expect(member.status, JSON.stringify(member.body)).toBeLessThan(300);

    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit leak", [sheet("s1", "Data", [table("staff", "Staff")]), sheet("s2", "Notes")]);
    const [all, masked, north] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "masked"), browserOf(browser, "north")]);
    const refused = await browserAs(browser, deniedEmail, deniedPassword);
    try {
      const [allRec, maskedRec, northRec, refusedRec] = await Promise.all([record(all.page), record(masked.page), record(north.page), record(refused.page)]);
      await Promise.all([openBook(all.page, book), openBook(masked.page, book), openBook(north.page, book), openBook(refused.page, book)]);
      // The three who may read the table see their own rows; the fourth is refused at the source.
      await expect(rowCount(all.page)).toContainText("rows", { timeout: 60_000 });
      await expect(rowCount(masked.page)).toContainText("rows", { timeout: 60_000 });
      await expect(rowCount(north.page)).toContainText("rows", { timeout: 60_000 });
      await expect.poll(() => refusedRec.answers.some(answer => /source_forbidden/.test(answer.text)), { timeout: 60_000 }).toBe(true);

      // A typed marker and formulas over a masked column and a filtered table, written by All on Notes.
      const secret = `leak-check-${Date.now().toString(36)}`;
      await openTab(all.page, "Notes");
      await typeAt(all.page, "A1", secret);
      await typeAt(all.page, "A2", "=SUM(Staff[salary])");
      await typeAt(all.page, "A3", "=XLOOKUP(5,Staff[id],Staff[email])");
      await Promise.all([openTab(masked.page, "Notes"), openTab(north.page, "Notes")]);
      await Promise.all([expectCell(masked.page, "A1", secret, 60_000), expectCell(north.page, "A1", secret, 60_000)]);
      // The formula bar shows the input, the same for all; the value is computed for the person who reads.
      const sumAs = async (who: Person) => {
        const api = await signIn(who);
        const read = await book.as(api).ok("POST", "/tabs/s2/cells/read", { range: { r0: 1, c0: 0, r1: 1, c1: 0 } });
        await api.dispose();
        return JSON.stringify(read.cells[0]?.v);
      };
      await expect.poll(() => sumAs("masked"), { timeout: 60_000 }).toContain("#VALUE!");
      expect(await sumAs("north")).not.toBe(await sumAs("all"));
      expect(await sumAs("north")).not.toContain("#");

      for (const rec of [allRec, maskedRec, northRec, refusedRec]) {
        expect(rec.stream.join(""), "the stream carries places, never the typed value").not.toContain(secret);
        expect(rec.stream.join(""), "the stream carries no seeded e-mail address").not.toMatch(/mark-\d{6}/);
        expect(rec.stream.join("")).toMatch(/event: ?(?:edits|presence)/);
      }
      for (const who of ["masked", "north"] as const satisfies readonly Person[]) {
        const rec = who === "masked" ? maskedRec : northRec;
        expect(await rec.leaks(who), `${who}: values only others may see`).toEqual([]);
      }
      // The refused person's answers, stream and page hold no value of the table.
      const refusedText = [
        JSON.stringify(refusedRec.answers),
        refusedRec.stream.join(""),
        await refused.page.evaluate(() => `${document.body.textContent ?? ""}\n${document.documentElement.outerHTML.replace(/<(style|script)[^>]*>.*?<\/\1>/gs, "")}`),
      ].join("\n");
      expect(refusedText).not.toMatch(/mark-\d{6}/);
      expect(refusedText).not.toMatch(/\d{5}\.25/);
      expect(forbiddenIn("masked", JSON.stringify(allRec.answers)).length, "All's answers do hold the masked values").toBeGreaterThan(0);
    } finally {
      await Promise.all([all.context.close(), masked.context.close(), north.context.close(), refused.context.close()]);
      await admin.call("DELETE", `/api/control-plane/users/${deniedId}`).catch(() => undefined);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });
});
