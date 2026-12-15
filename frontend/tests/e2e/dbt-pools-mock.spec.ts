import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";
import { legacyWorkflowsBase } from "../../src/lib/legacyWorkflowsRoutes";

/**
 * Concurrency pools, the Pipelines list, the Home cards and the moved Workflow engine in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-pools-shots";
const PERMS = ["dbt:read", "dbt:run:read", "dbt:manage", "pipeline:manage", "dbt:job:run", "pipeline:backfill", "workflow:manage", "workflow:read"];

async function mockApi(page: Page, server: FakeDbtServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab", "workflows"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    if (path === `/api/ws/${WS}/workflows/executions`) {
      return json({ rows: [], total: 0, limit: 50, offset: 0, worker_enabled: true });
    }
    if (path === `/api/ws/${WS}/workflows/executions/namespaces`) return json([]);
    if (path === `/api/ws/${WS}/workflows/flows`) return json([]);
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 1500) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(path.startsWith("/") ? path : `/explore/${WS}/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

function fresh(): FakeDbtServer {
  const server = new FakeDbtServer({ permissions: PERMS });
  server.wsRuns.seed();
  server.seedPipelineRuns();
  server.backfills.seedRunningBackfill();
  return server;
}

test.describe("pools, pipelines list, home and workflow engine on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`pools, list and home: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, "settings/pools", theme, width, 900);
        await expect(page.getByTestId("pool-lake_write")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pools-${theme}-${width}.png` });

        await page.getByTestId("new-pool").click();
        await page.getByLabel("Name").fill("bq_load");
        await page.screenshot({ path: `${SHOTS}/pool-new-${theme}-${width}.png` });
        await page.getByTestId("save-pool").click();
        await expect(page.getByTestId("pool-bq_load")).toBeVisible();

        await page.getByRole("button", { name: "Delete lake_write" }).click();
        await page.getByTestId("delete-pool-confirm").click();
        await expect(page.getByTestId("delete-error")).toContainText("daily_sales");
        await page.screenshot({ path: `${SHOTS}/pool-in-use-${theme}-${width}.png` });

        await go(page, "dbt/pipelines", theme, width, 700);
        await expect(page.getByTestId("pipeline-daily_sales")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pipelines-list-${theme}-${width}.png` });

        await go(page, "dbt/home", theme, width, 700);
        await expect(page.getByTestId("card-failing-value")).toHaveText("1");
        await expect(page.getByTestId("card-backfills-value")).toHaveText("1");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/home-cards-${theme}-${width}.png` });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`one pool and the waiting runs: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, "settings/pools", theme, width, 900);
        await page.getByTestId("pool-link-lake_write").click();
        await expect(page.getByTestId("pool-queue")).toBeVisible();
        await expect(page.getByTestId("queue-r-waiting")).toContainText("Production");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pool-detail-${theme}-${width}.png` });

        await go(page, "dbt/runs?status=waiting", theme, width, 700);
        await expect(page.getByTestId("run-detail-r-waiting")).toContainText("Waiting for pool lake_write, position 2");
        await expect(page.getByTestId("run-row-r-running")).toHaveCount(0);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/runs-waiting-${theme}-${width}.png` });

        await go(page, `dbt/runs/${PROJECT}/r-waiting`, theme, width, 700);
        await expect(page.getByTestId("run-waiting")).toContainText("Waiting for pool lake_write, position 2");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/run-waiting-${theme}-${width}.png` });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    test(`one pool without dbt:run:read shows the counts and the note: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS.filter((p) => p !== "dbt:run:read") });
      server.wsRuns.seed();
      server.seedPipelineRuns();
      await mockApi(page, server);
      await go(page, "settings/pools/lake_write", theme, 1440, 700);
      await expect(page.getByTestId("runs-need-run-read")).toBeVisible();
      await expect(page.getByTestId("slots-production")).toBeVisible();
      await expect(page.getByTestId("pool-holders")).toHaveCount(0);
      await expect(page.getByTestId("pool-queue")).toHaveCount(0);
      expect(await noHScroll(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/pool-detail-no-run-read-${theme}-1440.png` });
    });
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 390]) {
      test(`pools not turned on (501): ${theme} ${width}px`, async ({ page }) => {
        const server = fresh();
        server.failAlways.set(`GET /api/ws/${WS}/dbt/pools`, { status: 501, body: { error: { code: "not_implemented", message: "x" }, code: "not_implemented", message: "x" } });
        await mockApi(page, server);
        await go(page, "settings/pools", theme, width, 700);
        await expect(page.getByTestId("pools-not-enabled")).toBeVisible();
        await expect(page.getByTestId("new-pool")).toHaveCount(0);
        await expect(page.getByRole("table")).toHaveCount(0);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pools-not-enabled-${theme}-${width}.png` });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 390]) {
      test(`pools not turned on (503 dbt_not_configured): ${theme} ${width}px`, async ({ page }) => {
        const server = fresh();
        server.failAlways.set(`GET /api/ws/${WS}/dbt/pools`, { status: 503, body: { error: { code: "dbt_not_configured", message: "x" }, code: "dbt_not_configured", message: "x" } });
        await mockApi(page, server);
        await go(page, "settings/pools", theme, width, 700);
        await expect(page.getByTestId("pools-not-configured")).toBeVisible();
        await expect(page.getByTestId("new-pool")).toHaveCount(0);
        await expect(page.getByRole("table")).toHaveCount(0);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/pools-not-configured-${theme}-${width}.png` });
      });
    }
  }

  test("sidebar has no Workflows group; the legacy workflow page and the settings nav use the Pipelines location", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "dbt/home", "light", 1440, 900);
    await expect(page.getByTestId("app-sidebar").getByRole("link", { name: "Pipelines", exact: true })).toHaveAttribute("href", `/pipelines/${WS}`);
    await expect(page.getByRole("button", { name: /^Workflows$/ })).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Executions" })).toHaveCount(0);

    await page.goto(`/explore/${WS}/settings/advanced/workflow-engine/executions?state=FAILED`);
    await expect(page).toHaveURL(new RegExp(`${legacyWorkflowsBase(WS)}/executions\\?state=FAILED`));
    await expect(page.getByTestId("workflow-engine-banner")).toContainText("Pipelines are managed from Data processing");
    // Wait for the settled list content, not the loading skeleton, before screenshotting.
    await expect(page.getByRole("heading", { level: 1, name: "Executions" })).toBeVisible();
    await expect(page.getByText("No executions match the current filters.")).toBeVisible();
    await expect(page.getByTestId("list-skeleton")).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Concurrency pools" }).first()).toBeVisible();
    await expect(page.getByRole("link", { name: "Legacy workflows" }).first()).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/workflow-engine-light-1440.png` });
  });

  test("the older /workflows address redirects to the new base with query and hash", async ({ page }) => {
    await mockApi(page, fresh());
    await page.goto(`/explore/${WS}/workflows/flows?x=1#h`);
    await expect(page).toHaveURL(`${legacyWorkflowsBase(WS)}/flows?x=1#h`);
    await expect(page.getByRole("heading", { level: 1, name: "Flows" })).toBeVisible();
    await expect(page.getByText("No flows yet")).toBeVisible();
    await expect(page.getByTestId("list-skeleton")).toHaveCount(0);
  });

  test("without workflow:manage the engine is refused and its link is not offered", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: ["dbt:read", "workflow:read"] });
    await mockApi(page, server);
    await go(page, `${legacyWorkflowsBase(WS)}/flows`, "light", 1440, 900);
    await expect(page.getByText(/workflow:manage/)).toBeVisible();
  });
});
