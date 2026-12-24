import { test, expect, type Page } from "@playwright/test";

/**
 * S4 F6: Workspace settings → Egret Sheets (limits and the workbook schedules list) against a mocked API.
 * Opt-in: EGRET_E2E_SHEETS_ADMIN_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_ADMIN_MOCK === "1";

const WS = "acme";
const SETTINGS = {
  max_tabs: 20, window_max_rows: 500, copy_max_cells: 100_000, max_cells: 200_000, max_calc_columns: 50,
  max_sheet_rows: 100_000, viz_max_rows: 10_000, paste_from_data: "allow",
  import_max_mb: 100, export_max_rows: 1_000_000, refresh_schedules: "allow",
};
const SCHEDULE = { cadence: "daily", minute: 15, hour: 8, weekday: null, timezone: "Asia/Bangkok" };
const ITEM = {
  workbook_id: "wb1", workbook_name: "Revenue by region", owner_id: "u2", owner_name: "Lan Pham", schedule: SCHEDULE,
  enabled: true, next_run_at: "2026-12-24T01:15:00Z",
  status: { state: "ok", at: "2026-12-23T01:00:00Z", via: "schedule", tabs: [] },
};

type Call = { method: string; path: string; body: unknown };
type Options = { sheets?: boolean; schedules?: "ok" | "forbidden" };

/** Every `/api/` call answered here; writes are recorded with their bodies. */
async function mockApi(page: Page, opts: Options = {}) {
  const { sheets = true, schedules = "ok" } = opts;
  const calls: Call[] = [];
  let settings = { ...SETTINGS };
  let items = [{ ...ITEM }];
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const method = req.method();
    const body = method === "GET" ? undefined : req.postDataJSON();
    if (method !== "GET") calls.push({ method, path, body });
    const json = (b: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(b) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "admin@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      // The PDP answers `sheet:manage` whether or not the module is on: only `features` says it is off.
      // `workspace:manage_members` is what `PUT …/sheets/settings` checks.
      return json([
        {
          id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z",
          features: sheets ? ["sheets"] : ["sql_lab"],
          permissions: ["sheet:read", "sheet:write", "sheet:manage", "workspace:read", "workspace:manage_members"],
        },
      ]);
    }
    if (path === `/api/v1/ws/${WS}/sheets/settings`) {
      if (method === "PUT") settings = { ...settings, ...(body as object) };
      return json(settings);
    }
    if (path === `/api/v1/ws/${WS}/sheets/schedules`) {
      if (schedules === "forbidden") return json({ error: "forbidden", code: "forbidden" }, 403);
      return json({ items });
    }
    const refresh = path.match(new RegExp(`^/api/v1/ws/${WS}/sheets/([^/]+)/refresh$`));
    if (refresh && method === "PUT") {
      const b = body as { enabled: boolean };
      items = items.map((i) => (i.workbook_id === refresh[1] ? { ...i, enabled: b.enabled } : i));
      return json({ mode: "scheduled", schedule: SCHEDULE, enabled: b.enabled });
    }
    return json({ detail: "not mocked" }, 404);
  });
  return calls;
}

const PAGE = `/explore/${WS}/settings/sheets`;

async function openPage(page: Page) {
  await page.goto(PAGE);
  await expect(page.getByRole("heading", { name: "Egret Sheets", level: 2 })).toBeVisible();
  await expect(page.getByRole("spinbutton", { name: "Largest import (MB)" })).toHaveValue("100");
}

test.describe("Sheets admin settings (S4 F6), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_ADMIN_MOCK=1 (mock API, Vite dev server)");
  test.use({ viewport: { width: 1440, height: 900 } });

  test("Manage → Workspace settings → Egret Sheets opens the page when the module is on", async ({ page }) => {
    await mockApi(page);
    await page.goto(`/explore/${WS}/settings/general`);
    await page.getByRole("link", { name: "Workspace settings" }).first().click();
    const nav = page.locator("nav[aria-label='Workspace settings sections']:visible");
    await nav.getByRole("link", { name: "Egret Sheets" }).click();
    await expect(page).toHaveURL(new RegExp(`${PAGE}$`));
    await expect(page.getByRole("heading", { name: "Egret Sheets", level: 2 })).toBeVisible();
    await expect(page.getByRole("spinbutton", { name: "Largest import (MB)" })).toHaveValue("100");
    await expect(page.getByRole("spinbutton", { name: "Most rows in one export" })).toHaveValue("1000000");
    await expect(page.getByRole("row", { name: /Revenue by region/ })).toBeVisible();
  });

  test("the Egret Sheets entry is left out when the module is off", async ({ page }) => {
    await mockApi(page, { sheets: false });
    await page.goto(`/explore/${WS}/settings/general`);
    const nav = page.locator("nav[aria-label='Workspace settings sections']:visible");
    await expect(nav.getByRole("link", { name: "General" })).toBeVisible();
    await expect(nav.getByRole("link", { name: "Egret Sheets" })).toHaveCount(0);
  });

  test("limits: 1.5 and 1000.5 are refused inline and nothing is sent; a whole number is saved", async ({ page }) => {
    const calls = await mockApi(page);
    await openPage(page);
    const save = page.getByRole("button", { name: "Save limits" });
    const importMb = page.getByRole("spinbutton", { name: "Largest import (MB)" });
    const exportRows = page.getByRole("spinbutton", { name: "Most rows in one export" });

    await importMb.fill("1.5");
    await expect(page.locator("#sheets-import-max-mb-err")).toHaveText("Enter a whole number from 1 to 100.");
    await expect(importMb).toHaveAttribute("aria-invalid", "true");
    await expect(save).toBeDisabled();
    await importMb.fill("100");
    await exportRows.fill("1000.5");
    await expect(page.locator("#sheets-export-max-rows-err")).toHaveText("Enter a whole number from 1 to 1,000,000.");
    await expect(save).toBeDisabled();
    await save.click({ force: true });
    expect(calls.filter((c) => c.path.endsWith("/sheets/settings"))).toEqual([]);

    await importMb.fill("25");
    await exportRows.fill("50000");
    await expect(page.getByRole("alert")).toHaveCount(0);
    await save.click();
    await expect(page.getByText("Limits saved")).toBeVisible();
    expect(calls.filter((c) => c.path.endsWith("/sheets/settings"))).toEqual([
      { method: "PUT", path: `/api/v1/ws/${WS}/sheets/settings`, body: { import_max_mb: 25, export_max_rows: 50000, refresh_schedules: "allow" } },
    ]);
    await expect(importMb).toHaveValue("25");
  });

  test("refresh schedules switch from allow to block and back", async ({ page }) => {
    const calls = await mockApi(page);
    await openPage(page);
    const mode = page.getByRole("combobox", { name: "Refresh schedules" });
    const save = page.getByRole("button", { name: "Save limits" });

    await mode.click();
    await page.getByRole("option", { name: "Blocked" }).click();
    await expect(mode).toHaveText("Blocked");
    await save.click();
    await expect(page.getByText("Limits saved")).toBeVisible();
    await expect(save).toBeDisabled();

    await mode.click();
    await page.getByRole("option", { name: "Allowed" }).click();
    await save.click();
    await expect.poll(() => calls.length).toBe(2);
    expect(calls.map((c) => c.body)).toEqual([
      { import_max_mb: 100, export_max_rows: 1000000, refresh_schedules: "block" },
      { import_max_mb: 100, export_max_rows: 1000000, refresh_schedules: "allow" },
    ]);
  });

  test("Pause sends the same schedule (minute 15) with enabled: false", async ({ page }) => {
    const calls = await mockApi(page);
    await openPage(page);
    const row = page.getByRole("row", { name: /Revenue by region/ });
    await expect(row).toContainText("Daily at 08:15");
    await expect(row).toContainText("Lan Pham");
    await row.getByRole("button", { name: "Pause Revenue by region" }).click();
    await expect(page.getByText("Paused the schedule of Revenue by region")).toBeVisible();
    await expect(row.getByText("Paused")).toBeVisible();
    expect(calls).toEqual([
      {
        method: "PUT",
        path: `/api/v1/ws/${WS}/sheets/wb1/refresh`,
        body: { mode: "scheduled", schedule: { cadence: "daily", minute: 15, hour: 8, weekday: null, timezone: "Asia/Bangkok" }, enabled: false },
      },
    ]);
  });

  test("a 403 on the schedules list shows the section refusal and no table", async ({ page }) => {
    await mockApi(page, { schedules: "forbidden" });
    await openPage(page);
    const section = page.locator("section[aria-labelledby='sheets-schedules-h']");
    await expect(section.getByText("Only a workspace admin can see the schedules.")).toBeVisible();
    await expect(section.getByRole("table")).toHaveCount(0);
    await expect(section.getByText(/could not be loaded/)).toHaveCount(0);
  });

  test("at 375 px nothing scrolls sideways", async ({ page }) => {
    await page.setViewportSize({ width: 375, height: 800 });
    await mockApi(page);
    await openPage(page);
    await expect(page.getByRole("row", { name: /Revenue by region/ })).toBeVisible();
    const overflow = await page.evaluate(() => document.scrollingElement!.scrollWidth - window.innerWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    const mainOverflow = await page.locator("main").evaluate((m) => m.scrollWidth - m.clientWidth);
    expect(mainOverflow).toBeLessThanOrEqual(0);
    // The schedules table still scrolls sideways inside its own box: the fix kept it from widening the page,
    // not from scrolling.
    const scroller = page
      .getByRole("table")
      .filter({ has: page.getByRole("row", { name: /Revenue by region/ }) })
      .locator("xpath=ancestor::div[@data-slot='table-container'][1]");
    const { scrollWidth, clientWidth } = await scroller.evaluate((el) => ({
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
    }));
    expect(scrollWidth).toBeGreaterThan(clientWidth);
  });
});
