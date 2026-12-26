import { test, expect, type Page, type Route } from "@playwright/test";

/**
 * Data > Refresh settings… (KI-461) on an in-memory mock of the Sheets API: open, change the mode, save, Refresh now, and the
 * data tab opens again at the new refresh point.
 * Opt-in: EGRET_E2E_SHEETS_REFRESH_MOCK=1 with Vite on EGRET_E2E_BASE_URL. EGRET_E2E_SHOTS_DIR=<dir> also writes the docs picture.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_REFRESH_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS_DIR;
const WS = "acme";
const WB = "wb1";
const SHEETS = `/api/v1/ws/${WS}/sheets`;
const FIRST = "2026-12-26T01:00:00Z";
const SECOND = "2026-12-26T02:30:00Z";

const COLUMNS = [
  { id: "region", title: "Region", type: "s", key: false },
  { id: "amount", title: "Amount", type: "n", key: false },
].map((c) => ({ ...c, masked: false, calc: false, formula: null, error: null }));
const ROWS = [["EMEA", "100"], ["AMER", "50"], ["APAC", "75"]].map(([r, a]) => [{ t: "s", v: r }, { t: "n", v: a }]);
const DOC = {
  schema: 1, active_tab: "t1",
  tabs: [{ key: "t1", name: "Orders", kind: "data", source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } }],
};

interface State { opens: number; puts: unknown[]; runs: number; asOf: string; policy: Record<string, unknown>; errors: string[]; unmocked: string[] }

async function mockApi(page: Page, st: State) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route: Route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const call = `${req.method()} ${path}`;
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: JSON.stringify(body) });

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets", "dashboards", "charts", "datasets"],
        permissions: ["sheet:read", "sheet:write"] }]);
    }
    if (path === `${SHEETS}/settings`) return json({ max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, viz_max_rows: 10000 });
    if (path === `${SHEETS}/functions`) return json([]);
    if (call === `GET ${SHEETS}/${WB}`) {
      return json({ id: WB, name: "Revenue", folder_id: null, created_by: "u1", created_at: "2026-12-01T08:00:00Z", updated_at: FIRST, version: 3, deleted_at: null, doc: DOC }, 200, { etag: '"3"' });
    }
    if (call === `GET ${SHEETS}/${WB}/refresh`) return json(st.policy);
    if (call === `PUT ${SHEETS}/${WB}/refresh`) {
      const update = req.postDataJSON() as Record<string, unknown>;
      st.puts.push(update);
      st.asOf = FIRST;
      st.policy = { ...st.policy, ...update, point_at: FIRST, next_run_at: "2026-12-27T01:00:00Z", status: { state: "ok", at: FIRST, via: "run_now", tabs: [] } };
      return json(st.policy);
    }
    if (call === `POST ${SHEETS}/${WB}/refresh/run`) {
      st.runs += 1;
      st.asOf = SECOND;
      st.policy = { ...st.policy, point_at: SECOND, status: { state: "ok", at: SECOND, via: "run_now", tabs: [] } };
      return json(st.policy.status);
    }
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/open`) {
      st.opens += 1;
      return json({ kind: "data", session: `sess-${st.opens}`, columns: COLUMNS, data_as_of: st.asOf, pinned: true, warnings: [] });
    }
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/window`) return json({ offset: 0, rows: ROWS, total: 3, total_exact: true, session: `sess-${st.opens}`, data_as_of: st.asOf });
    if (call === `POST ${SHEETS}/${WB}/tabs/t1/count`) return json({ total: 3, exact: true });
    st.unmocked.push(call);
    return json([]);
  });
}

test.describe("Sheets refresh settings, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_REFRESH_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);
  test.use({ actionTimeout: 15_000, deviceScaleFactor: 2, viewport: { width: 1440, height: 900 }, timezoneId: "Asia/Bangkok" });

  test("open, set a schedule, save, Refresh now: the data tab opens again at the new point", async ({ page }) => {
    const st: State = {
      opens: 0, puts: [], runs: 0, asOf: "2026-12-26T00:10:00Z", errors: [], unmocked: [],
      policy: { mode: "on_open", schedule: null, enabled: true, owner_id: "u1", point_at: null, next_run_at: null, status: null, can_edit_schedule: true },
    };
    page.on("pageerror", (e) => st.errors.push(e.message));
    await mockApi(page, st);
    await page.goto(`/explore/${WS}/sheets/${WB}`);
    await expect(page.getByText("Data as of 2026-12-26 00:10 UTC")).toBeVisible({ timeout: 120_000 });
    const opened = st.opens;

    await page.getByRole("menuitem", { name: "Data", exact: true }).click();
    await page.getByRole("menuitem", { name: "Refresh settings…" }).click();
    const dialog = page.getByRole("dialog", { name: "Refresh settings" });
    await expect(dialog.getByRole("radio", { name: "Every time a tab opens" })).toBeChecked();
    await expect(dialog.getByRole("button", { name: "Refresh now" })).toBeHidden();

    await dialog.getByRole("radio", { name: "On a schedule" }).click();
    await expect(dialog.getByRole("combobox", { name: "Time zone" })).toHaveText("Asia/Bangkok");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog.getByRole("status")).toContainText("Saved.");
    expect(st.puts).toEqual([{ mode: "scheduled", enabled: true, schedule: { cadence: "daily", minute: 0, hour: 8, weekday: null, timezone: "Asia/Bangkok" } }]);
    // Nothing in the dialog is wider than it, and all of it is on screen.
    expect(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await expect(dialog.getByRole("button", { name: "Save" })).toBeInViewport({ ratio: 1 });

    await dialog.getByRole("button", { name: "Refresh now" }).click();
    await expect(dialog.getByRole("status")).toHaveText("Data refreshed.");
    await expect.poll(() => st.opens).toBe(opened + 1);
    expect(st.runs).toBe(1);
    if (SHOTS !== undefined) {
      await page.evaluate(() => document.fonts.ready);
      await page.mouse.move(0, 0);
      await dialog.screenshot({ path: `${SHOTS}/sheets-refresh-settings-light.png`, animations: "disabled" });
    }
    await dialog.getByRole("button", { name: "Close" }).first().click();
    await expect(dialog).toBeHidden();
    await expect(page.getByText("Data as of 2026-12-26 02:30 UTC")).toBeVisible();
    // The keyboard is back on the grid.
    await expect.poll(() => page.evaluate(() => document.querySelector('[data-testid="sheet-grid"], [data-name="workbook-grid-area"]')?.contains(document.activeElement))).toBe(true);
    expect(st.errors).toEqual([]);
    expect(st.unmocked).toEqual([]);
  });
});
