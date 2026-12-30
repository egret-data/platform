import { test, expect, type Locator, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { go, mockApi } from "./dbtMock";

/**
 * #1350: layout faults of a dbt project's Environments and Jobs tabs, measured in a real browser on
 * the IN-MEMORY MOCK of the API. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-environments-layout-shots";
const THEMES = ["light", "dark"] as const;
const PERMS = [
  "dbt:read", "dbt:manage", "dbt:policy:manage", "dbt:environment:read", "dbt:environment:manage", "dbt:release:read",
  "dbt:job:read", "dbt:job:manage", "dbt:job:run", "dbt:run:read", "secret:use", "secret:read",
];
const env = (id: string, name: string, deployment_type: string, wap: object) => ({
  id, project_id: PROJECT, name, kind: "deployment", deployment_type, git_ref: null, target_catalog: "analytics", target_schema: name === "prod" ? "marts" : "staging",
  dbt_version: "1.9.4", env_vars: {}, run_as: { principal: `dbt-${name}-runner` }, job_count: 0, state: { at: "2026-12-01T00:00:00Z" }, release_id: null, wap,
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
});

function serverFor(engine: "trino" | "starrocks") {
  const server = new FakeDbtServer({
    permissions: PERMS, engineKind: engine,
    connections: [{ id: "db1", name: "Trino prod", engine: "trino", delegated: true }, { id: "db2", name: "StarRocks dev", engine: "starrocks", delegated: true }],
  });
  server.environments.push(env("env1", "prod", "production", { enabled: engine === "trino", adopted: false }), env("env2", "staging", "staging", { enabled: false, adopted: false }));
  return server;
}

async function openTab(page: Page, server: FakeDbtServer, tab: string, theme: (typeof THEMES)[number], width: number) {
  await mockApi(page, server);
  await page.route((u) => /^\/api\/.*secrets$/.test(u.pathname), (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify([{ name: "warehouse-password" }, { name: "stale-secret" }]) }));
  await go(page, `${PROJECT}?tab=${tab}`, theme, width);
}

const box = async (l: Locator) => {
  const b = await l.boundingBox();
  if (!b) throw new Error("not painted");
  return { ...b, right: b.x + b.width, bottom: b.y + b.height };
};
/** How many lines of text the element paints. */
const lines = (l: Locator) => l.evaluate((e) => {
  const range = document.createRange();
  range.selectNodeContents(e);
  return new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size;
});

test.describe("#1350 dbt Environments and Jobs layout, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of THEMES) for (const engine of ["trino", "starrocks"] as const) for (const width of [390, 768, 1280, 1580]) {
    test(`environments: notes are readable and the State column shows, ${engine} ${width}px ${theme}`, async ({ page }) => {
      await openTab(page, serverFor(engine), "environments", theme, width);
      const table = page.getByTestId("environments-table");
      await expect(table).toBeVisible({ timeout: 60_000 });
      await page.screenshot({ path: `${SHOTS}/environments-${engine}-${width}-${theme}.png` });
      const note = engine === "starrocks" ? page.getByTestId("wap-unavailable-prod") : page.getByText("The first deployment moves the existing tables.");
      const label = page.getByTestId("engine-runtime-prod").locator("span").last();
      expect(await lines(label), "lines of the Workflows engine label").toBeLessThanOrEqual(3);
      if (width >= 768) {
        const actions = await box(page.getByRole("button", { name: "Who can deploy to prod" }).locator("xpath=ancestor::td"));
        expect((await box(note)).right, "the safe publish note ends before the actions").toBeLessThanOrEqual(actions.x);
        if (width >= 1024) {
          expect((await box(page.getByRole("columnheader", { name: "State" }))).right, "State ends before the actions").toBeLessThanOrEqual(actions.x + 1);
        }
        if (width >= 1280) {
          expect((await box(page.getByRole("columnheader", { name: "State" }))).width, "State has room for its column").toBeGreaterThanOrEqual(80);
          expect(await lines(table.getByText("9 days ago").first()), "the relative time stays on one line").toBeLessThanOrEqual(1);
        }
      }
    });
  }

  // Below 1280px Target and State sit under the name, in the same column.
  for (const width of [1280, 1580]) {
    test(`environments: a long Target name wraps and does not push the table sideways, ${width}px`, async ({ page }) => {
      const server = serverFor("trino");
      server.environments[0]!.target_catalog = "analytics_warehouse_production_southeast_asia";
      server.environments[0]!.target_schema = "marts_finance_consolidated_reporting_daily";
      await openTab(page, server, "environments", "light", width);
      const table = page.getByTestId("environments-table");
      await expect(table).toBeVisible({ timeout: 60_000 });
      await page.screenshot({ path: `${SHOTS}/environments-long-target-${width}.png` });
      const scroller = table.locator("xpath=ancestor::*[@data-slot='table-container']");
      expect(await scroller.evaluate((e) => e.scrollWidth - e.clientWidth), "the table does not push sideways").toBeLessThanOrEqual(0);
      const actions = await box(page.getByRole("button", { name: "Who can deploy to prod" }).locator("xpath=ancestor::td"));
      expect((await box(page.getByRole("columnheader", { name: "State" }))).right, "State ends before the actions").toBeLessThanOrEqual(actions.x + 1);
    });
  }

  test("environments: a short Target does not break by one letter next to a long one, 1280px", async ({ page }) => {
    const server = serverFor("trino");
    server.environments[0]!.target_catalog = "analytics_warehouse_production_southeast_asia";
    server.environments[0]!.target_schema = "marts_finance_consolidated_reporting_daily";
    await openTab(page, server, "environments", "light", 1280);
    const table = page.getByTestId("environments-table");
    await expect(table).toBeVisible({ timeout: 60_000 });
    const row = table.getByRole("row", { name: /staging/ });
    const short = row.locator("td").nth(1).getByText("analytics.staging", { exact: true });
    await expect(short).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/environments-short-target-1280.png` });
    expect(await lines(short), "the short Target stays on one line").toBe(1);
  });

  for (const theme of THEMES) for (const width of [390, 768, 1280]) {
    test(`environment form: the last hint is above the buttons, the error points the right way, ${width}px ${theme}`, async ({ page }) => {
      const server = serverFor("trino");
      server.workspaceSecrets = ["warehouse-password"];
      await openTab(page, server, "environments", theme, width);
      await page.getByRole("button", { name: "Edit prod", exact: true }).click({ timeout: 60_000 });
      const dialog = page.getByRole("dialog");
      await dialog.getByRole("button", { name: "Secret", exact: true }).click();
      await dialog.getByLabel("Secret variable 1 name").fill("PG_PASSWORD");
      await dialog.getByRole("combobox", { name: "Secret 1" }).click();
      await page.getByRole("option", { name: "stale-secret" }).click();
      const body = dialog.locator("[data-slot=dialog-body]");
      const toEnd = () => body.evaluate((e) => { e.scrollTop = e.scrollHeight; });
      await toEnd();
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${SHOTS}/env-form-${width}-${theme}.png` });
      const footer = dialog.locator("[data-slot=dialog-footer]");
      const hint = dialog.getByText("Jobs run as this engine principal");
      expect((await box(hint)).bottom, "the last hint ends above the buttons").toBeLessThanOrEqual((await box(footer)).y);
      expect(await body.evaluate((e) => e.scrollWidth - e.clientWidth), "the form does not scroll sideways").toBe(0);

      await dialog.getByRole("button", { name: "Save", exact: true }).click();
      const alert = dialog.getByRole("alert");
      await expect(alert).toContainText("Some secrets could not be found.");
      await toEnd();
      await page.screenshot({ path: `${SHOTS}/env-form-error-${width}-${theme}.png` });
      const marked = await box(dialog.getByTestId("secret-row-error"));
      const says = await alert.textContent();
      expect(says, "names where the marked line is").toContain(marked.y < (await box(alert)).y ? "above" : "below");
      expect((await box(alert)).bottom).toBeLessThanOrEqual((await box(footer)).y);
    });
  }

  for (const theme of THEMES) {
    test(`environment form: in a window tall enough for it, nothing hides behind the buttons, ${theme}`, async ({ page }) => {
      await openTab(page, serverFor("trino"), "environments", theme, 1280);
      await page.setViewportSize({ width: 1280, height: 1600 });
      await page.getByRole("button", { name: "Edit prod", exact: true }).click({ timeout: 60_000 });
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${SHOTS}/env-form-tall-${theme}.png` });
      const hint = await box(dialog.getByText("Jobs run as this engine principal"));
      expect(hint.bottom, "the last hint ends above the buttons").toBeLessThanOrEqual((await box(dialog.locator("[data-slot=dialog-footer]"))).y);
      expect(await dialog.locator("[data-slot=dialog-body]").evaluate((e) => e.scrollHeight - e.clientHeight)).toBe(0);
    });
  }

  for (const theme of THEMES) for (const width of [390, 768, 1280]) {
    test(`jobs: the last run's status reads as on the Runs tab, ${width}px ${theme}`, async ({ page }) => {
      const server = serverFor("trino");
      const job = (id: string, name: string, status: string) => ({
        id, project_id: PROJECT, environment_id: "env1", name, steps: ["build"], schedule: null, enabled: true, api_trigger: false,
        next_run_at: null, last_run: { id: `run-${id}`, status, finished_at: "2026-12-01T00:00:00Z" },
      });
      server.jobs.push(job("j1", "nightly", "success"), job("j2", "hourly", "timed_out"));
      await openTab(page, server, "jobs", theme, width);
      const row = (name: string) => page.getByRole("row", { name: new RegExp(name) });
      await expect(row("nightly")).toBeVisible({ timeout: 60_000 });
      await page.screenshot({ path: `${SHOTS}/jobs-${width}-${theme}.png` });
      await expect(row("nightly").getByText("Success", { exact: true })).toHaveCount(1);
      await expect(row("hourly").getByText("Timed out", { exact: true })).toHaveCount(1);
    });
  }
});
