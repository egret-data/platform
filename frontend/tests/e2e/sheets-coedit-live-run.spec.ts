import { expect, test, type Page } from "@playwright/test";
import { ADMIN, Api, type Json } from "./sheetsS2Real";
import { Book, RIGHTS_ENABLED, browserOf, goTo, sheet, signIn } from "./sheetsRightsReal";

/**
 * Co-editing live run without T9 (undo) and T10 (stream edits/presence): type and save, offline retry,
 * reload with unsent work, a deleted sheet, and the same cell after a reload. Scratch branch only.
 */
const ENABLED = RIGHTS_ENABLED && process.env.EGRET_E2E_SHEETS_COEDIT === "1";
const SCROLLER = '[data-name="sheet-tab-grid"] .dvn-scroller';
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
async function readServerCell(book: Book, at: { r: number; c: number }): Promise<string> {
  const cells = (await book.ok("POST", "/tabs/s1/cells/read", { range: { r0: at.r, c0: at.c, r1: at.r, c1: at.c } })).cells as Json[];
  return (cells.find((c: Json) => c.r === at.r && c.c === at.c)?.i as string | undefined) ?? "";
}
async function expectServerCell(book: Book, at: { r: number; c: number }, text: string, timeout = 30_000) {
  await expect.poll(() => readServerCell(book, at), { timeout }).toBe(text);
}
async function deleteTab(page: Page, name: string) {
  await tab(page, name).click({ button: "right" });
  await page.getByRole("menu", { name: `Tab ${name}` }).getByRole("menuitem", { name: "Delete" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete tab" }).click();
}
const plainSheet = (): Json[] => [sheet("s1", "Plan"), sheet("s2", "Notes")];

test.describe("Sheets: co-editing live run (T17 partial)", () => {
  test.skip(!ENABLED, "opt-in: just sheets-e2e-coedit (needs the sheets-e2e stack and the switch-on server)");
  test.setTimeout(180_000);

  let admin: Api;
  let previous = "off";
  test.beforeAll(async () => {
    if (!ENABLED) return;
    admin = await Api.login("admin", ADMIN);
    const before = await admin.settings();
    previous = (before.body?.coedit as string | undefined) ?? "off";
    const on = await admin.putSettings({ coedit: "on" });
    expect(on.status, JSON.stringify(on.body)).toBe(200);
  });
  test.afterAll(async () => {
    if (!ENABLED) return;
    await admin?.putSettings({ coedit: previous });
    await admin?.dispose();
  });

  test("type and save", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit run type", plainSheet());
    const { context, page } = await browserOf(browser, "all");
    try {
      await openBook(page, book);
      await typeAt(page, "A1", "typed once");
      await expectServerCell(book, { r: 0, c: 0 }, "typed once");
      await page.reload();
      await openBook(page, book);
      await expectCell(page, "A1", "typed once");
    } finally {
      await context.close();
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("a retry after offline lands once the connection returns", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit run offline", plainSheet());
    const { context, page } = await browserOf(browser, "all");
    try {
      await openBook(page, book);
      await context.setOffline(true);
      await typeAt(page, "A1", "offline text");
      await expect(page.locator('[data-name="coedit-banner"]')).toContainText("Offline. Your changes will be sent when you reconnect.", { timeout: 20_000 });
      expect(await cellValue(page, "A1")).toBe("offline text");
      await context.setOffline(false);
      await expectServerCell(book, { r: 0, c: 0 }, "offline text", 45_000);
      await expect(page.locator('[data-name="coedit-banner"]')).not.toBeVisible({ timeout: 30_000 });
      await expectCell(page, "A1", "offline text");
    } finally {
      await context.setOffline(false).catch(() => undefined);
      await context.close();
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("reload with unsent work sends it again with the same write id", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit run reload", plainSheet());
    const { context, page } = await browserOf(browser, "all");
    const writeIds: string[] = [];
    page.on("request", request => {
      if (request.method() === "POST" && new URL(request.url()).pathname.endsWith("/cells")) {
        const id = request.headers()["x-egret-sheet-write"];
        if (id !== undefined) writeIds.push(id);
      }
    });
    try {
      await openBook(page, book);
      await page.evaluate(() => {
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
      await typeAt(page, "B2", "after reload");
      await expect.poll(() => page.evaluate(() => (window as unknown as { __writeIds?: string[] }).__writeIds?.length ?? 0), { timeout: 20_000 }).toBeGreaterThan(0);
      const firstId = await page.evaluate(() => (window as unknown as { __writeIds: string[] }).__writeIds[0]!);
      await page.addInitScript(() => {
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
      await page.reload();
      await openBook(page, book);
      await expectServerCell(book, { r: 1, c: 1 }, "after reload", 45_000);
      await expect.poll(() => page.evaluate(id => ((window as unknown as { __writeIds?: string[] }).__writeIds ?? []).filter(x => x === id).length, firstId), { timeout: 45_000 }).toBeGreaterThanOrEqual(1);
      await expectCell(page, "B2", "after reload");
    } finally {
      await context.close();
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("a deleted sheet keeps its name in the kept list, not its key", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit run delete tab", plainSheet());
    const { context, page } = await browserOf(browser, "all");
    try {
      await openBook(page, book);
      await openTab(page, "Notes");
      await page.route(url => url.pathname.endsWith("/tabs/s2/cells") && url.pathname.includes(`/sheets/${book.id}/`), async route => {
        if (route.request().method() !== "POST") return route.continue();
        await route.fulfill({
          status: 409,
          contentType: "application/json",
          body: JSON.stringify({ error: "someone changed this", code: "op_rejected", details: { index: 0, reason: "changed", by: { id: "u2", name: "Lan" } } }),
        });
      });
      await typeAt(page, "A1", "kept text");
      await expect(page.getByLabel("Unsaved changes")).toContainText("kept text");
      await deleteTab(page, "Notes");
      await expect(tab(page, "Notes")).toHaveCount(0);
      await expect(tab(page, "Plan")).toHaveAttribute("aria-selected", "true");
      const banner = page.locator('[data-name="coedit-workbook-banner"]');
      await expect(banner).toBeVisible({ timeout: 30_000 });
      await expect(banner).toContainText("Notes!A1: kept text");
      await expect(banner).not.toContainText("s2!");
    } finally {
      await context.close();
      await owner.trash(book.id);
      await owner.dispose();
    }
  });

  test("the same cell goes to the last writer and stays after a reload", async ({ browser }) => {
    const owner = await signIn("all");
    const book = await Book.make(owner, "coedit run same cell", plainSheet());
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
    try {
      await Promise.all([openBook(a.page, book), openBook(b.page, book)]);
      await typeAt(a.page, "D4", "all first");
      await expectServerCell(book, { r: 3, c: 3 }, "all first");
      await expectCell(b.page, "D4", "all first", 45_000);
      await typeAt(b.page, "D4", "north last");
      await expectServerCell(book, { r: 3, c: 3 }, "north last", 45_000);
      await expectCell(b.page, "D4", "north last");
      await a.page.reload();
      await openBook(a.page, book);
      await expectCell(a.page, "D4", "north last", 45_000);
    } finally {
      await Promise.all([a.context.close(), b.context.close()]);
      await owner.trash(book.id);
      await owner.dispose();
    }
  });
});
