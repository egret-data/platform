import { test, expect } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { go, mockApi } from "./dbtMock";

/**
 * dbt projects bound to StarRocks connections in a real browser, against the IN-MEMORY MOCK of
 * the API (`FakeDbtServer`). Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-starrocks-shots";
const PERMS = [
  "dbt:read", "dbt:manage", "dbt:develop", "dbt:environment:read", "dbt:cr:read", "dbt:cr:create",
  "dbt:ci:preview", "dbt:policy:manage", "dbt:release:read", "dbt:job:read", "dbt:run:read",
  "secret:use",
];
const connections = [
  { id: "db1", name: "Trino prod", engine: "trino", delegated: true },
  { id: "db2", name: "StarRocks dev", engine: "starrocks", delegated: true },
  { id: "db3", name: "Postgres app", engine: "postgres", delegated: true },
];
const prodEnv = {
  id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null,
  target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc" },
  job_count: 0, state: null, release_id: null,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
};

test.describe("dbt StarRocks project binding on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    test(`project form selects a StarRocks connection; the saved project notes the limits: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS, connections, engineKind: "starrocks" });
      await mockApi(page, server);
      await go(page, "new", theme, 1440);
      await page.getByLabel("Name").fill("analytics");
      await page.getByLabel("Repository URL").fill("https://git.example.com/acme/analytics.git");
      await page.getByRole("combobox", { name: "Engine" }).click();
      await expect(page.getByRole("option", { name: "Trino prod · Trino" })).toBeVisible();
      await expect(page.getByRole("option", { name: "Postgres app · Postgres" })).toHaveCount(0);
      await page.getByRole("option", { name: "StarRocks dev · StarRocks" }).click();
      await page.getByLabel("Dev catalog").fill("dev");
      // Nothing has asked the engine yet, so the form claims no limits.
      await expect(page.getByText("The catalog dbt builds in.")).toBeVisible();
      await expect(page.getByTestId("engine-limits")).toHaveCount(0);
      await expect(page.getByText("Only Trino and StarRocks connections")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/dbt-starrocks-project-form-${theme}.png` });
      await page.getByRole("button", { name: "Create project" }).click();
      await expect.poll(() => server.calls.some((c) => c.method === "POST" && c.path === `/api/ws/${WS}/dbt/projects`)).toBe(true);
      const create = server.calls.find((c) => c.method === "POST" && c.path === `/api/ws/${WS}/dbt/projects`);
      expect(create?.body).toMatchObject({ engine_database_id: "db2" });

      // A saved project knows its engine: its settings note the limits.
      await page.goto(`/explore/${WS}/dbt/${PROJECT}/settings`);
      await expect(page.getByTestId("engine-limits")).toContainText("Studio sessions");
      await expect(page.getByTestId("engine-limits")).toContainText("Write-audit-publish");
      await page.screenshot({ path: `${SHOTS}/dbt-starrocks-settings-limits-${theme}.png` });
    });

    test(`StarRocks project hides Studio and disables safe publish: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS, connections, engineKind: "starrocks" });
      server.environments.push(prodEnv);
      await mockApi(page, server);
      await go(page, PROJECT, theme, 1440);
      await expect(page.getByTestId("studio-unavailable")).toBeVisible();
      await expect(page.getByRole("link", { name: /Open Studio/ })).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/dbt-starrocks-project-${theme}.png` });
      await page.getByRole("tab", { name: "Environments" }).click();
      const sw = page.getByRole("switch", { name: /Safe publish/ });
      await expect(sw).toBeDisabled();
      await expect(page.getByText(/not available on StarRocks projects/)).toBeVisible();
      await page.setViewportSize({ width: 2400, height: 900 });
      await page.screenshot({ path: `${SHOTS}/dbt-starrocks-wap-disabled-${theme}.png` });
    });

    test(`data diff marks uncomparable StarRocks columns not compared: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS, connections, engineKind: "starrocks" });
      server.seedChangeRequests();
      server.seedDataDiff("rich");
      await mockApi(page, server);
      await go(page, "changes/p1/12?tab=checks", theme, 1440);
      await page.getByTestId("ci-check-data-diff").getByRole("button", { name: /Data diff/ }).click();
      const stg = page.getByTestId("data-diff-model-stg_orders");
      await expect(stg).toBeVisible();
      await expect(stg.getByRole("row", { name: /event_bitmap/ })).toContainText("not compared");
      await page.getByTestId("data-diff").screenshot({ path: `${SHOTS}/dbt-starrocks-data-diff-${theme}.png` });
    });
  }
});
