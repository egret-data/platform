import { test, expect, type Browser, type Page } from "@playwright/test";
import { readFileSync, existsSync } from "node:fs";
import { Api, ADMIN, USERS, S3_ENABLED, WS, DATABASE, S3_TABLE, tableSource, pivotViz, chartViz, loginAs, nextRun, type Json } from "./sheetsS3Real";

/**
 * S3 checks after the main sync (R5 S3 E2E re-run), against a REAL server and the demo Trino. Opt-in:
 * EGRET_E2E_SHEETS_S3=1 on a stack seeded with `deploy/demo/sheets-e2e/seed-s3.sh`.
 *   (A) the seed's chart t3 on the pivot t2 draws, saved as a tab of format 1 and shown as an object on its sheet (ex-bug A: "This chart cannot be calculated.");
 *   (B) count distinct past the engine's memory: the pivot tab and a chart tab show their fixed 422 sentence. Needs the
 *       10M-row table of `seed-10m-s3.sh` (its own engine `sheets-perf-s3`); skipped without it;
 *   (C) a dashboard tile seen by a viewer who may read the dashboard but not the workbook (O3): it draws, is titled
 *       "Chart from Sheets" and offers no "Open in Sheets".
 * The PDF export placeholder is checked outside Playwright (a report run's PDF, see README "S3").
 */
const FIXTURE = process.env.SHEETS_S3_FIXTURE ?? "/tmp/egret-sheets-s3-e2e.json";
const PERF_FIXTURE = process.env.SHEETS_PERF_FIXTURE ?? "/tmp/egret-sheets-s3-perf.json";
const PERF_DATABASE = process.env.EGRET_E2E_SHEETS_S3_PERF_DATABASE ?? "sheets-perf-s3";
const PERF_TABLE = { catalog: S3_TABLE.catalog, schema: "sheets_perf_s3", table: "s3_perf_10m" };
const PIVOT_TOO_HEAVY = "This pivot needs more memory than the engine allows. Remove a count distinct or add a filter.";
const CHART_TOO_HEAVY = "This chart needs more memory than the engine allows. Remove a count distinct or add a filter.";

test.describe("Sheets S3 checks (real stack)", () => {
  test.skip(!S3_ENABLED, "opt-in: EGRET_E2E_SHEETS_S3=1");
  test.setTimeout(240_000);

  let admin: Api;
  const workbooks: string[] = [];
  const dashboards: string[] = [];

  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
  });
  test.afterAll(async () => {
    for (const d of dashboards) await admin.trashDashboard(d).catch(() => {});
    for (const w of workbooks) await admin.trash(w).catch(() => {});
    await admin.dispose();
  });

  async function asUser(browser: Browser, user: { email: string; password: string }): Promise<{ page: Page; close: () => Promise<void> }> {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await ctx.newPage();
    await loginAs(page, user);
    return { page, close: () => ctx.close() };
  }

  /** The next viz/run answer of one tab, whatever its status. */
  function nextRunAny(page: Page, tab: string) {
    return page.waitForResponse((r) => r.url().includes(`/tabs/${tab}/viz/run`) && r.request().method() === "POST", { timeout: 120_000 });
  }

  test("(A) the seed's chart tab on the pivot (t3) draws", async ({ browser }) => {
    const f: Json = JSON.parse(readFileSync(FIXTURE, "utf8"));
    const { page, close } = await asUser(browser, ADMIN);
    try {
      await page.goto(`/explore/${WS}/sheets/${f.workbook_id}`);
      const run = nextRun(page, f.tabs.chart, 90_000);
      await page.getByRole("tab", { name: "Revenue chart", exact: true }).click();
      const body = await run;
      expect(body.rows.length, "t3 returned rows").toBeGreaterThan(0);
      await expect(page.getByText("This chart cannot be calculated.")).toHaveCount(0);
      await expect(page.locator('[data-object-id="t3"]').getByRole("img", { name: /^Bar chart/ })).toBeVisible({ timeout: 30_000 });
    } finally {
      await close();
    }
  });

  test("(B) count distinct over the engine's memory: the pivot and the chart tab say so (422 viz_too_heavy)", async ({ browser }) => {
    test.skip(!existsSync(PERF_FIXTURE), "needs deploy/demo/sheets-e2e/seed-10m-s3.sh");
    const dbId = await admin.databaseId(PERF_DATABASE);
    const metrics = ["sum:amount", "count:*", "count_distinct:customer"];
    const heavyChart = chartViz({ tab: "tdata" }, "bar", metrics, ["region", "order_date"]);
    heavyChart.params.spec.temporal_units = { order_date: "month" };
    const id = await admin.createWorkbook("s3 heavy", {
      schema: 1, active_tab: "tdata",
      tabs: [
        { key: "tdata", name: "Orders", kind: "data", source: tableSource(dbId, PERF_TABLE), calculated: [] },
        { key: "tpivot", name: "Heavy pivot", kind: "pivot", viz: pivotViz("tdata", { rows: ["region"], cols: ["order_date"], metrics, units: { order_date: "month" } }) },
        { key: "tchart", name: "Heavy chart", kind: "chart", viz: heavyChart },
      ],
    });
    workbooks.push(id);
    const { page, close } = await asUser(browser, ADMIN);
    try {
      await page.goto(`/explore/${WS}/sheets/${id}`);
      // A pivot's reason comes with its sheet, a chart's with its own run.
      await page.getByRole("tab", { name: "Heavy pivot", exact: true }).click();
      await expect(page.getByText(PIVOT_TOO_HEAVY, { exact: true })).toBeVisible({ timeout: 120_000 });
      const run = nextRunAny(page, "tchart");
      await page.getByRole("tab", { name: "Heavy chart", exact: true }).click();
      const res = await run;
      expect(res.status(), await res.text()).toBe(422);
      expect((await res.json()).code).toBe("viz_too_heavy");
      await expect(page.getByText(CHART_TOO_HEAVY, { exact: true })).toBeVisible({ timeout: 30_000 });
    } finally {
      await close();
    }
  });

  test("(C) a viewer who may read the dashboard but not the workbook: the tile draws, neutral title, no Open link", async ({ browser }) => {
    const dbId = await admin.databaseId(DATABASE);
    const id = await admin.createWorkbook("s3 o3", {
      schema: 1, active_tab: "tdata",
      tabs: [
        { key: "tdata", name: "Orders", kind: "data", source: tableSource(dbId, S3_TABLE), calculated: [] },
        { key: "tpivot", name: "Paid by region", kind: "pivot", viz: pivotViz("tdata", { rows: ["region"], cols: [], metrics: ["sum:amount"] }) },
        { key: "tbar", name: "Region chart", kind: "chart", viz: chartViz({ pivot: "tpivot" }, "bar", ["sum:amount"], ["region"]) },
      ],
    });
    workbooks.push(id);
    const dash = await admin.createDashboard("s3 o3 dash");
    dashboards.push(dash);
    const add = await admin.call("POST", `/api/ws/${WS}/dashboards/${dash}/cards/sheet-chart`, { workbook_id: id, tab_key: "tbar" });
    expect(add.status, JSON.stringify(add.body)).toBeLessThan(300);
    await admin.share("dashboard", dash, USERS.a.email); // the dashboard only: no grant on the workbook
    // The fixture users are ws_editor, whose role holds sheet:read on every workbook. For this test user A's workspace
    // role becomes one holding dashboard:read only (their table grants and row filter stay), restored in `finally`.
    const restore = await asDashboardReaderOnly(USERS.a.email);
    try {
      const viewer = await Api.login("viewer", USERS.a);
      try {
        const wb = await viewer.call("GET", `/api/v1/ws/${WS}/sheets/${id}`);
        expect([403, 404], `${USERS.a.email} cannot read the workbook`).toContain(wb.status);
      } finally {
        await viewer.dispose();
      }
      await tileAsNonReader(browser, dash);
    } finally {
      await restore();
    }
  });

  /** Make `email`'s workspace role one with `dashboard:read` only; returns the undo (back to its old role). */
  async function asDashboardReaderOnly(email: string): Promise<() => Promise<void>> {
    const ROLE = "s3e2e_dash_reader";
    const roles = await admin.call("GET", "/api/control-plane/access/roles");
    const list: Json[] = Array.isArray(roles.body) ? roles.body : roles.body.items ?? roles.body.roles ?? [];
    let role = list.find((r) => r.name === ROLE);
    if (!role) {
      const made = await admin.call("POST", "/api/control-plane/access/roles", { scope: "workspace", name: ROLE, description: "E2E ONLY: Sheets S3 O3 check" });
      expect(made.status, JSON.stringify(made.body)).toBe(201);
      role = made.body;
    }
    const perms = await admin.call("PUT", `/api/control-plane/access/roles/${role.id}/permissions`, { permissions: ["dashboard:read"] });
    expect(perms.status, JSON.stringify(perms.body)).toBe(204);
    const users = await admin.call("GET", "/api/control-plane/users");
    const uid: string = (users.body as Json[]).find((u) => u.email === email).id;
    const members = await admin.call("GET", `/api/ws/${WS}/members`);
    const old: string = (members.body as Json[]).find((m) => m.principal_id === uid).role;
    const setRole = async (r: string) => {
      await admin.call("DELETE", `/api/ws/${WS}/members/user/${uid}`);
      const res = await admin.call("POST", `/api/ws/${WS}/members`, { principal_type: "user", principal_id: uid, role: r });
      expect(res.status, `member ${email} as ${r}: ${JSON.stringify(res.body)}`).toBeLessThan(300);
    };
    await setRole(ROLE);
    return () => setRole(old);
  }

  async function tileAsNonReader(browser: Browser, dash: string) {
    const { page, close } = await asUser(browser, USERS.a);
    try {
      const data = page.waitForResponse((r) => /\/cards\/[^/]+\/data$/.test(new URL(r.url()).pathname) && r.request().method() === "POST");
      await page.goto(`/explore/${WS}/dashboards/${dash}`);
      const res = await data;
      expect(res.status(), await res.text()).toBe(200);
      const body = await res.json();
      expect(body.rows.length, "the viewer's own rows").toBeGreaterThan(0);
      expect(body.sheet_chart?.workbook_name ?? null, "no workbook name for a non-reader").toBeNull();
      const tile = page.locator('[data-card-type="sheet_chart"]');
      await expect(tile.getByRole("heading", { name: "Chart from Sheets" })).toBeVisible({ timeout: 30_000 });
      await expect(tile.locator('[aria-label^="Bar chart"]')).toBeVisible({ timeout: 30_000 });
      await expect(tile.getByRole("link", { name: "Open in Sheets" })).toHaveCount(0);
      await tile.hover();
      await tile.getByRole("button", { name: "Card menu" }).click();
      await expect(page.getByRole("menuitem", { name: "Open in Sheets" })).toHaveCount(0);
      await expect(page.getByText("Not linked to dashboard filters")).toBeVisible();
      await page.screenshot({ path: process.env.EGRET_E2E_SHEETS_S3_SHOTS ? `${process.env.EGRET_E2E_SHEETS_S3_SHOTS}/o3-viewer-tile.png` : test.info().outputPath("o3-viewer-tile.png") });
    } finally {
      await close();
    }
  }
});
