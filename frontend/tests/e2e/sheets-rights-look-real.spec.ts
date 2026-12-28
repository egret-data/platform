import { randomUUID } from "node:crypto";
import { expect, test, type Page } from "@playwright/test";
import { Book, RIGHTS_ENABLED, browserOf, goTo, select, sheet, showTab, signIn, valueAt } from "./sheetsRightsReal";

/**
 * Looking at a tab is not an edit (F1): two people open any tab of one workbook, and neither takes control from the other. Seen from the
 * server: `GET …/edit` names no holder, the revision stays, and the other person's edit is taken.
 * Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(120_000);

/** Longer than the autosave waits after a change (1.5 s), so a look that was an edit would be saved by then. */
const SAVED_BY_NOW = 3_000;
const CLIENT = randomUUID();
const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const isOpen = (page: Page, name: string) => expect(tab(page, name)).toHaveAttribute("aria-selected", "true");
const grid = (page: Page) => page.locator('[data-name="sheet-tab-grid"] canvas[data-testid="data-grid-canvas"]').first();
/** One key at a time, as a person types. */
const type = async (page: Page, at: string, text: string) => {
  await select(page, at);
  await page.keyboard.type(text, { delay: 40 });
  await page.keyboard.press("Enter");
};

test("two people look at any tab, and neither takes control from the other", async ({ browser }) => {
  const all = await signIn("all");
  const book = await Book.make(all, "look", [sheet("a", "Plan"), sheet("b", "Notes"), sheet("c", "Budget")]);
  const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, "north")]);
  const refused: string[] = [];
  const saves: string[] = [];
  for (const [who, { page }] of [["a", a], ["b", b]] as const) {
    page.on("response", reply => void (reply.status() === 409 && refused.push(`${who} ${reply.request().method()} ${new URL(reply.url()).pathname}`)));
    page.on("request", request => void (request.method() === "PUT" && saves.push(`${who} ${new URL(request.url()).pathname}`)));
  }
  await Promise.all([goTo(a.page, book), goTo(b.page, book)]);
  await Promise.all([grid(a.page).waitFor(), grid(b.page).waitFor()]);
  const before = await book.rev();
  const free = async () => {
    await b.page.waitForTimeout(SAVED_BY_NOW);
    expect((await book.ok("GET", `/edit?client=${CLIENT}`)).holder, "nobody has control").toBeNull();
    expect(await book.rev(), "nothing was saved").toBe(before);
    expect(saves).toEqual([]);
  };

  // With the mouse, the keys of the grid, the list and the name box.
  await showTab(b.page, "Notes");
  await isOpen(b.page, "Notes");
  await grid(b.page).waitFor();
  await b.page.keyboard.press("Tab");
  await select(b.page, "A1");
  await b.page.keyboard.press("Alt+ArrowDown");
  await isOpen(b.page, "Budget");
  await b.page.getByRole("button", { name: "All sheets" }).click();
  await b.page.getByRole("menuitemradio", { name: "Plan" }).click();
  await isOpen(b.page, "Plan");
  const box = b.page.getByRole("textbox", { name: "Name box" });
  await box.fill("Notes!B2");
  await box.press("Enter");
  await isOpen(b.page, "Notes");
  await isOpen(a.page, "Plan");
  await free();

  // After a reload the person is where they were; the other one, and whoever opens the workbook next, is not.
  await b.page.reload();
  await isOpen(b.page, "Notes");
  await free();
  expect((await book.ok("GET", "")).doc.active_tab).toBe("a");

  // The other person's edit is taken while this one goes on looking.
  await type(a.page, "A1", "=1+1");
  await showTab(b.page, "Budget");
  await type(a.page, "A2", "typed by all");
  await showTab(b.page, "Plan");
  await expect.poll(() => valueAt(b.page, "A2"), { timeout: 30_000 }).toBe("typed by all");
  await expect.poll(() => valueAt(b.page, "A1"), { timeout: 30_000 }).toBe("2");
  await isOpen(a.page, "Plan");
  expect(refused).toEqual([]);
  const holder = (await book.ok("GET", `/edit?client=${CLIENT}`)).holder;
  expect(holder?.user?.name ?? "").toContain("all");

  // Undo takes back the edit, not the look.
  await showTab(a.page, "Budget");
  await showTab(a.page, "Plan");
  await grid(a.page).waitFor();
  await a.page.getByRole("button", { name: "Undo", exact: true }).click();
  await expect.poll(() => valueAt(b.page, "A2"), { timeout: 30_000 }).toBe("");
  await isOpen(a.page, "Plan");

  await Promise.all([a.context.close(), b.context.close()]);
  await all.trash(book.id);
  await all.dispose();
});

test("a link to a comment opens its tab without taking control", async ({ browser }) => {
  const all = await signIn("all");
  const book = await Book.make(all, "look link", [sheet("a", "Plan"), sheet("b", "Notes")]);
  const made = await book.ok("POST", "/comments", { rev: await book.rev(), anchor: { kind: "cell", tab: "b", r: 1, c: 1 }, body: "look here", mentions: [] });
  const before = await book.rev();
  const { context, page } = await browserOf(browser, "north");
  await page.goto(`/explore/default/sheets/${book.id}?comment=${made.id ?? made.thread?.id}`);
  await tab(page, "Notes").waitFor({ timeout: 60_000 });
  await isOpen(page, "Notes");
  await page.waitForTimeout(SAVED_BY_NOW);
  expect((await book.ok("GET", `/edit?client=${CLIENT}`)).holder).toBeNull();
  expect(await book.rev()).toBe(before);
  await context.close();
  await all.trash(book.id);
  await all.dispose();
});
