import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { go, mockApi, noHScroll } from "./dbtMock";

/**
 * Health in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`; the real routes are 501
 * stubs for now). Proves layout and the main flows; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. The clock is pinned to the mock's "now".
 * Screenshots go to EGRET_E2E_SHOTS (default under the home folder), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? `${process.env.HOME}/tmp-p45/shots`;
const PERMS = ["dbt:read", "dbt:run:read", "dbt:environment:read", "dbt:cr:read", "dbt:job:run"];

/** The freshness table and the toast in one frame: a tall window keeps the toast below the table, so it hides no button. */
async function shootToast(page: Page, name: string) {
  await page.setViewportSize({ width: 1440, height: 1250 });
  await page.waitForTimeout(700);
  await page.screenshot({ path: `${SHOTS}/${name}.png`, clip: { x: 224, y: 620, width: 1216, height: 630 } });
}

test.describe("dbt Health on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.seedObservability();
    return server;
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`the morning check: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, "health", theme, width);
        await expect(page.getByTestId("health-card-tests-value")).toHaveText("5 failing");
        await expect(page.getByTestId("failure-test.shop.unique_orders_id")).toBeVisible();
        await expect(page.getByTestId("fresh-source.shop.raw.orders")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.setViewportSize({ width, height: 2000 });
        await page.screenshot({ path: `${SHOTS}/health-${theme}-${width}.png` });
      });
    }
  }

  test("a pipeline whose latest run failed says why in Partitions, with a link to the run", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "health");
    const msg = page.getByTestId("region-partitions").getByTestId("last-run-failed");
    await expect(msg).toContainText("Latest run failed");
    await expect(msg).toContainText("Connection refused by warehouse");
    await expect(msg.getByRole("link", { name: "Open the run" })).toHaveAttribute("href", /\/runs\/[^/]+\/run-nl-1$/);
    await page.getByTestId("region-partitions").scrollIntoViewIfNeeded();
    await page.getByTestId("region-partitions").screenshot({ path: `${SHOTS}/health-partitions-failed.png` });
  });

  test("Check now turns a late source fresh", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "health");
    await page.getByRole("button", { name: "Check raw.orders now" }).click();
    await expect(page.getByTestId("fresh-source.shop.raw.orders").getByText("Fresh")).toBeVisible();
    await expect(page.getByText("Checking raw.orders. The run shows in Runs.")).toBeVisible();
    await shootToast(page, "health-check-now-done");
  });

  test("Check now on a server without a job executor says so in plain words", async ({ page }) => {
    const server = fresh();
    server.failAlways.set("POST /environments/env-prod/freshness/check", { status: 503, body: { error: "no job executor is configured on this server", code: "dbt_not_configured" } });
    await mockApi(page, server);
    await go(page, "health");
    await page.getByRole("button", { name: "Check raw.orders now" }).click();
    await expect(page.getByText(/dbt Studio is not switched on for this server/)).toBeVisible();
    await shootToast(page, "health-check-now-unavailable");
  });

  test("Check now on a source without a freshness rule says there is nothing to check", async ({ page }) => {
    const server = fresh();
    // A source with no policy: the fake server answers 409 freshness_not_configured for it on its own.
    server.obs.freshness.push({ unique_id: "source.shop.raw.refunds", name: "raw.refunds", resource_type: "source", status: "unknown", policy: null, last_loaded_at: null, lag_s: null, checked_at: null, check_run_id: null, error: null });
    await mockApi(page, server);
    await go(page, "health");
    await expect(page.getByTestId("fresh-source.shop.raw.refunds").getByText("No policy")).toBeVisible();
    await page.getByRole("button", { name: "Check raw.refunds now" }).click();
    await expect(page.getByText("This source has no freshness rule, so there is nothing to check.")).toBeVisible();
    await shootToast(page, "health-check-now-no-rule");
  });

  test("a clean day is one line, not an empty page", async ({ page }) => {
    const server = fresh();
    server.obs.noRuns = true;
    await mockApi(page, server);
    await go(page, "health");
    await expect(page.getByTestId("nothing-failed")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/health-clean.png` });
  });

  test("an environment with no release says so", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "health?env=env-stg");
    await expect(page.getByText("No release in staging yet")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/health-no-release.png` });
  });

  test("a server that answers 501 leaves the page standing", async ({ page }) => {
    const server = fresh();
    server.obs.healthReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
    server.obs.summaryReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
    await mockApi(page, server);
    await go(page, "health");
    await expect(page.getByText("Health is not available on this server yet.").first()).toBeVisible();
  });

  test("Home shows three health cards beside the pipeline cards, above My work", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "home");
    await expect(page.getByTestId("health-card-freshness-value")).toHaveText("2 late");
    await expect(page.getByTestId("health-card-pipelines")).toHaveCount(0);
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.screenshot({ path: `${SHOTS}/home-health-strip.png` });
  });
});
