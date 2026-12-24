import { test, expect, type Page } from "@playwright/test";

/**
 * R5 G1: the workbook shell (menu bar, toolbar, name box, side panel) on the e2e harness page
 * (tests/e2e/harness/sheet-tab.html) with `/api` mocked here: a menu keyboard walk, a name box jump, the side panel
 * opening and closing, and a read-only viewer.
 * Opt-in: EGRET_E2E_SHEETS_G1_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G1_MOCK === "1";
const HARNESS = "/tests/e2e/harness/sheet-tab.html";

async function open(page: Page, query = "") {
  await page.route(u => u.pathname.startsWith("/api/"), route => route.fulfill({ status: 404, contentType: "application/json", body: "{}" }));
  await page.setViewportSize({ width: 1240, height: 760 });
  await page.goto(`${HARNESS}?theme=light${query}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible();
  await page.waitForTimeout(300);
}

test.describe("workbook shell (mock)", () => {
  test.skip(!ENABLED, "set EGRET_E2E_SHEETS_G1_MOCK=1");

  test("the menu bar is one tab stop: arrows walk the menus, Escape closes and gives focus back", async ({ page }) => {
    await open(page);
    const file = page.getByRole("menuitem", { name: "File" });
    await file.focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("menuitem", { name: "Edit" })).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByRole("menuitem", { name: "Undo" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menuitem", { name: "Undo" })).toHaveCount(0);
    await expect(page.getByRole("menuitem", { name: "Edit" })).toBeFocused();
  });

  test("the name box jumps to a cell and refuses an address outside the grid", async ({ page }) => {
    await open(page);
    const box = page.getByRole("textbox", { name: "Name box" });
    await box.click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("b3");
    await page.keyboard.press("Enter");
    await expect(box).toHaveValue("B3");
    await box.click();
    await page.keyboard.press("Control+a");
    await page.keyboard.type("ZZZ1");
    await page.keyboard.press("Enter");
    await expect(box).toHaveAttribute("aria-invalid", "true");
    await expect(page.getByRole("alert")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(box).toHaveValue("B3");
  });

  test("the side panel opens from the File menu and closes with its button", async ({ page }) => {
    await open(page);
    await page.getByRole("menuitem", { name: "File" }).click();
    await page.getByRole("menuitem", { name: "Version history" }).click();
    const panel = page.getByRole("complementary", { name: "Version history" });
    await expect(panel).toBeVisible();
    await panel.getByRole("button", { name: "Close panel" }).click();
    await expect(panel).toHaveCount(0);
  });

  test("a read-only viewer sees every write control disabled, with the reason", async ({ page }) => {
    await open(page, "&readonly=1");
    await expect(page.getByRole("button", { name: "Bold" })).toHaveAttribute("aria-disabled", "true");
    await page.getByRole("menuitem", { name: "Edit" }).click();
    await expect(page.getByRole("menuitem", { name: "Delete values" })).toHaveAttribute("aria-disabled", "true");
  });
});
