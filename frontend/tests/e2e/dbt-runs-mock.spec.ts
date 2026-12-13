import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * The workspace Runs list in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the mock follows the real list contract of platform #1128). Proves layout and the main flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. The clock is pinned to the mock's "now".
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-runs-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-runs-shots";
const PERMS = ["dbt:read", "dbt:run:read", "dbt:cr:read"];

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
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

test.describe("dbt Runs list on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.wsRuns.seed();
    return server;
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`list, a backfill opened, CI included: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, "runs", theme, width);
        await expect(page.getByTestId("run-row-r-running")).toBeVisible();
        await expect(page.getByTestId("run-detail-r-running")).toHaveText("build_marts, 4 of 14 models");
        await expect(page.getByTestId("run-detail-r-nototal")).toHaveText("dbt run, 3 models");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/runs-${theme}-${width}.png`, fullPage: true });

        await page.getByRole("button", { name: "Show partitions of daily_sales" }).click();
        await expect(page.getByTestId("run-row-c2")).toBeVisible();
        await page.getByRole("switch", { name: /Include CI/ }).click();
        await expect(page.getByTestId("run-row-ci1")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        // Tall enough that the CI row at the bottom is not cut by the footer.
        await page.setViewportSize({ width, height: 1300 });
        await page.screenshot({ path: `${SHOTS}/runs-open-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  test("model filter finds the runs that built a model", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "runs?model=fct_revenue&since=all");
    await expect(page.getByTestId("run-row-r-running")).toBeVisible();
    await expect(page.getByTestId("run-row-r-failed")).toBeVisible();
    await expect(page.getByTestId("run-row-r-ok")).toHaveCount(0);
    await expect(page.getByLabel("Model")).toHaveValue("fct_revenue");
    await page.screenshot({ path: `${SHOTS}/runs-model-filter.png`, fullPage: true });
  });

  test("a CI source without permission says so", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:run:read"] });
    server.wsRuns.seed();
    await mockApi(page, server);
    await go(page, "runs?ci=1");
    await expect(page.getByTestId("runs-source-ci-forbidden")).toBeVisible();
    await expect(page.getByTestId("run-row-r-running")).toBeVisible();
  });

  test("a failing source keeps the other rows", async ({ page }) => {
    const server = fresh();
    server.wsRuns.sources = [{ source: "pipeline", status: "ok" }, { source: "backfill", status: "error" }];
    await mockApi(page, server);
    await go(page, "runs");
    await expect(page.getByTestId("runs-source-backfill")).toBeVisible();
    await expect(page.getByTestId("run-row-r-running")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/runs-source-error.png` });
  });

  test("empty last 24 hours offers 7 days", async ({ page }) => {
    const server = fresh();
    server.wsRuns.rows = [];
    await mockApi(page, server);
    await go(page, "runs");
    await expect(page.getByText("No runs in the last 24 hours")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/runs-empty.png` });
    await page.getByRole("button", { name: "Show last 7 days" }).click();
    await expect(page).toHaveURL(/since=7d/);
  });
});
