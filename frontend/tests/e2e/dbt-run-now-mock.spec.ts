import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { TODAY } from "../../src/components/dbt/__tests__/fakeBackfills";
import { FIXED_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * Run now, the Backfill wizard and Backfill detail in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-run-now-shots";
const PERMS = ["dbt:read", "dbt:run:read", "pipeline:manage", "dbt:job:run", "pipeline:backfill"];

async function mockApi(page: Page, server: FakeDbtServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 1500) {
  await page.clock.install({ time: new Date(FIXED_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
const DETAIL = `${PROJECT}/pipelines/daily_sales`;

test.describe("dbt run now and backfill on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`detail, run now, wizard and backfill: ${theme} ${width}px`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: PERMS });
        server.wsRuns.seed();
        server.seedPipelineRuns();
        await mockApi(page, server);
        await go(page, DETAIL, theme, width, width < 1000 ? 1700 : 1300);
        await expect(page.getByTestId("partition-grid").locator("li")).toHaveCount(30);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pipeline-detail-${theme}-${width}.png`, fullPage: true });

        await page.getByTestId("run-now").click();
        await expect(page.getByLabel("Day to run")).toHaveValue(TODAY);
        await page.getByLabel("Full refresh").check();
        await expect(page.getByTestId("run-now-start")).toBeDisabled();
        await page.screenshot({ path: `${SHOTS}/run-now-${theme}-${width}.png` });
        await page.keyboard.press("Escape");

        await page.getByTestId("backfill-open").click();
        await page.getByLabel("From").fill("2026-12-02");
        await page.screenshot({ path: `${SHOTS}/backfill-range-${theme}-${width}.png` });
        await page.getByTestId("backfill-preview").click();
        await expect(page.getByTestId("plan-summary")).toContainText("9 partitions: 4 to build, 4 skipped, 1 blocked.");
        await page.screenshot({ path: `${SHOTS}/backfill-dry-run-${theme}-${width}.png` });
        await expect(page.getByTestId("skipped-2026-12-03")).toContainText("skipped: already built on this release.");
        await page.getByTestId("backfill-wizard").screenshot({ path: `${SHOTS}/backfill-dry-run-dialog-${theme}-${width}.png` });
        await page.getByTestId("backfill-next").click();
        await expect(page.getByTestId("warn-prod_write")).toBeVisible();
        await page.getByLabel(/Type daily_sales to confirm/).fill("daily_sales");
        await page.screenshot({ path: `${SHOTS}/backfill-confirm-${theme}-${width}.png` });
        await page.getByTestId("backfill-run").click();
        await expect(page.getByTestId("approval-note")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/backfill-awaiting-${theme}-${width}.png`, fullPage: true });

        server.backfills.seedRunningBackfill();
        await page.goto(`/explore/${WS}/dbt/backfills/${PROJECT}/bf-1`);
        await expect(page.getByTestId("progress-text")).toHaveText("14/31 partitions");
        await page.getByTestId("cell-2026-11-21").getByRole("button").click();
        await expect(page.getByTestId("bf-cell-detail")).toContainText("Column");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/backfill-detail-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  test("a 422 partition_invalid on the grid says the first day is after the last day", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.wsRuns.seed();
    server.seedPipelineRuns();
    server.failAlways.set("GET /pipelines/daily_sales/partitions", { status: 422, body: { error: "partition_invalid", code: "partition_invalid" } });
    await mockApi(page, server);
    await go(page, DETAIL, "light", 1440, 900);
    await expect(page.getByTestId("grid-error")).toContainText("The first day is after the last day, so there are no partitions to show.");
    await page.screenshot({ path: `${SHOTS}/pipeline-grid-partition-invalid.png` });
  });

  test("run now opens the new run, and a reader sees the buttons locked with the reason", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await go(page, DETAIL);
    await page.getByTestId("run-now").click();
    await page.getByTestId("run-now-start").click();
    await expect(page).toHaveURL(/\/runs\/p1\/run-now-1$/);
    const reader = new FakeDbtServer({ permissions: ["dbt:read", "dbt:run:read"] });
    await mockApi(page, reader);
    await page.goto(`/explore/${WS}/dbt/${DETAIL}`);
    await expect(page.getByTestId("run-now")).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByTestId("backfill-open")).toHaveAttribute("title", "You need the pipeline:backfill permission.");
  });
});
