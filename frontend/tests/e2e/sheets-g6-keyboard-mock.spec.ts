import { test, expect, type Page } from "@playwright/test";

/**
 * R5 G6 T9: keyboard access to every menu and region, on the e2e harness page (tests/e2e/harness/sheet-tab.html) with
 * `/api` mocked here. Alt+Shift+letter opens a menu (the Mac's Ctrl+Option is not pressed: these runs are on Linux),
 * a typed letter moves to an item, Esc gives focus back to the same cell, F6 and Shift+F6 cycle the regions and leave
 * the key to the browser from the last one, F6 inside an editor keeps its text, and an off item can be reached.
 * Each test notes in its annotations which chords the browser let through.
 * Opt-in: EGRET_E2E_SHEETS_G6_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G6_MOCK === "1";
const HARNESS = "/tests/e2e/harness/sheet-tab.html";

async function open(page: Page, { query = "", width = 1240 }: { query?: string; width?: number } = {}) {
  await page.route(u => u.pathname.startsWith("/api/"), route => route.fulfill({ status: 404, contentType: "application/json", body: "{}" }));
  await page.setViewportSize({ width, height: 900 });
  await page.goto(`${HARNESS}?theme=light${query}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(300);
  // Records, after every handler, whether the last F6 was taken (prevented) by the page.
  await page.evaluate(() => {
    window.addEventListener("keydown", e => {
      if (e.key === "F6") (window as unknown as { lastF6: boolean }).lastF6 = e.defaultPrevented;
    });
  });
}

const nameBox = (page: Page) => page.getByRole("textbox", { name: "Name box" });

/** Selects a cell with the name box, which hands focus back to the grid. */
async function goTo(page: Page, address: string) {
  await nameBox(page).click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type(address);
  await page.keyboard.press("Enter");
  await expect(nameBox(page)).toHaveValue(address);
}

/** Where focus is, in words: a region name and the focused control's name. */
async function focusedRegion(page: Page) {
  return page.evaluate(() => {
    const el = document.activeElement as HTMLElement | null;
    if (el === null || el === document.body) return "body";
    if (el.closest('[role="menubar"]')) return `menubar:${el.textContent}`;
    if (el.closest('[role="toolbar"]')) return `toolbar:${el.getAttribute("aria-label")}`;
    if (el.getAttribute("aria-label") === "Name box") return "namebox";
    if (el.closest('[data-name="side-panel"]')) return `sidepanel:${el.getAttribute("aria-label") ?? el.textContent}`;
    if (el.closest('[role="tablist"]')) return `tabs:${el.textContent?.trim()}`;
    if (el.closest('[data-name="sheet-tab-grid"]')) return "grid";
    return `other:${el.tagName}`;
  });
}

const lastF6 = (page: Page) => page.evaluate(() => (window as unknown as { lastF6?: boolean }).lastF6);

test.describe("keyboard access to every menu and region (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_G6_MOCK=1");

  test("Alt+Shift+letter opens each menu from the grid; Esc gives focus back to the same cell", async ({ page }) => {
    await open(page);
    const kept: string[] = [];
    for (const [letter, menu] of [["F", "File"], ["E", "Edit"], ["V", "View"], ["I", "Insert"], ["O", "Format"], ["D", "Data"], ["H", "Help"]] as const) {
      await goTo(page, "B3");
      await page.keyboard.press(`Alt+Shift+${letter}`);
      await expect(page.getByRole("menuitem", { name: menu, exact: true })).toHaveAttribute("aria-expanded", "true");
      await expect(page.getByRole("menu")).toBeVisible();
      kept.push(`Alt+Shift+${letter}`);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("menu")).toHaveCount(0);
      await expect.poll(() => focusedRegion(page), { message: `after ${menu}` }).toBe("grid");
      await expect(nameBox(page)).toHaveValue("B3");
    }
    test.info().annotations.push({ type: "chords kept", description: kept.join(", ") });
  });

  test("a typed letter moves to the matching item; Esc from a submenu still returns to the cell", async ({ page }) => {
    await open(page);
    await goTo(page, "C4");
    await page.keyboard.press("Alt+Shift+E");
    await expect(page.getByRole("menu")).toBeVisible();
    await page.keyboard.press("c");
    await expect(page.getByRole("menuitem", { name: "Cut" })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
    // The menu gives focus back just after it is gone; a chord in between would open a menu that this closes again.
    await expect.poll(() => focusedRegion(page)).toBe("grid");
    await page.keyboard.press("Alt+Shift+O");
    await page.keyboard.press("n");
    await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("menu")).toHaveCount(2);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
    await expect.poll(() => focusedRegion(page)).toBe("grid");
    await expect(nameBox(page)).toHaveValue("C4");
  });

  test("F6 visits menu bar, toolbar, name box, grid, side panel and sheet tabs; from the tabs the browser gets it", async ({ page }) => {
    await open(page);
    await page.getByRole("menuitem", { name: "File" }).click();
    await page.getByRole("menuitem", { name: "Version history" }).click();
    await expect(page.getByRole("complementary", { name: "Version history" })).toBeVisible();
    await page.getByRole("menuitem", { name: "File" }).focus();
    const seen = [await focusedRegion(page)];
    for (let i = 0; i < 5; i++) {
      await page.keyboard.press("F6");
      expect(await lastF6(page)).toBe(true);
      seen.push(await focusedRegion(page));
    }
    expect(seen).toEqual(["menubar:File", "toolbar:Undo", "namebox", "grid", "sidepanel:Close panel", "tabs:Sheet tabPlan"]);
    await page.keyboard.press("F6");
    expect(await lastF6(page)).toBe(false);
    const back = [];
    await page.getByRole("tab", { name: "Plan" }).focus();
    for (let i = 0; i < 5; i++) {
      await page.keyboard.press("Shift+F6");
      back.push(await focusedRegion(page));
    }
    expect(back).toEqual(["sidepanel:Close panel", "grid", "namebox", "toolbar:Undo", "menubar:File"]);
    await page.keyboard.press("Shift+F6");
    expect(await lastF6(page)).toBe(false);
    test.info().annotations.push({ type: "chords kept", description: "F6, Shift+F6" });
  });

  test("a viewer at 390 px: F6 skips the closed side panel and still reaches every region", async ({ page }) => {
    await open(page, { query: "&readonly=1", width: 390 });
    await page.getByRole("menuitem", { name: "File" }).focus();
    const seen = [await focusedRegion(page)];
    while (seen.length < 8) {
      await page.keyboard.press("F6");
      if ((await lastF6(page)) !== true) break;
      seen.push(await focusedRegion(page));
    }
    expect(seen).toEqual(["menubar:File", "toolbar:Undo", "namebox", "grid", "tabs:Sheet tabPlan"]);
  });

  test("an off item can be reached with the keys and says why; Enter leaves the menu open", async ({ page }) => {
    await open(page, { query: "&readonly=1" });
    await goTo(page, "B2");
    await page.keyboard.press("Alt+Shift+E");
    const undo = page.getByRole("menuitem", { name: "Undo" });
    await expect(undo).toBeFocused();
    await expect(undo).toHaveAttribute("aria-disabled", "true");
    await expect(undo).toHaveAccessibleDescription("You can view this workbook but not edit it");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("menu")).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Redo" })).toBeFocused();
  });

  test("F6 inside the cell editor and the formula bar keeps the half-typed text and focus", async ({ page }) => {
    await open(page);
    await goTo(page, "D5");
    await page.keyboard.type("half");
    const editor = page.locator('[data-name="cell-editor"] textarea');
    await expect(editor).toBeFocused();
    await page.keyboard.press("F6");
    await expect(editor).toBeFocused();
    await expect(editor).toHaveValue("half");
    await page.keyboard.press("Escape");
    await expect(editor).toHaveCount(0);
    const bar = page.getByRole("textbox", { name: "Formula bar" });
    await bar.click();
    await page.keyboard.type("=1+");
    await page.keyboard.press("F6");
    await expect(bar).toBeFocused();
    await expect(bar).toHaveValue("=1+");
    await page.keyboard.press("Shift+F6");
    await expect(bar).toBeFocused();
    await expect(bar).toHaveValue("=1+");
  });
});
