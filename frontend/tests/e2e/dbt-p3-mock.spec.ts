import { test, expect } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { CAT_ORDERS } from "../../src/components/dbt/__tests__/fakeCatalog";
import { go, mockApi, noHScroll } from "./dbtMock";
import { OBS_NOW } from "../../src/components/dbt/__tests__/fakeObservability";
import { WS } from "../../src/components/dbt/__tests__/fakeDbtServer";

/**
 * Inbox `freshness_late`, the data diff of a change request and the dbt alert dialog, in a real browser against the
 * IN-MEMORY MOCK of the API (`FakeDbtServer`; the real routes are 501 stubs for now). Proves layout and flows; proves
 * nothing about the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? `${process.env.HOME}/tmp-p45/shots`;
const PERMS = ["dbt:read", "dbt:run:read", "dbt:environment:read", "dbt:cr:read", "dbt:ci:preview", "dbt:job:run", "alert:manage"];

test.describe("dbt P4.5 part 3 on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.seedObservability();
    server.seedChangeRequests();
    server.seedFreshnessLate();
    server.seedDataDiff("rich");
    return server;
  }

  test("the inbox lists a late source", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "home");
    await expect(page.getByRole("link", { name: "raw.shop.orders is 7 h late" })).toBeVisible();
    await expect(page.getByText("Late (error)")).toBeVisible();
    expect(await noHScroll(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/inbox-freshness-late.png` });
  });

  for (const [theme, width] of [["light", 1440], ["dark", 768]] as const) {
    test(`the data diff in the checks: ${theme} ${width}px`, async ({ page }) => {
      await mockApi(page, fresh());
      await go(page, "changes/p1/12?tab=checks", theme, width);
      await page.getByTestId("ci-check-data-diff").getByRole("button", { name: /Data diff/ }).click();
      await expect(page.getByTestId("data-diff-summary")).toContainText("6 compared, 2 changed, 1 skipped against r1");
      await expect(page.getByTestId("data-diff-model-stg_orders").getByText("masked")).toBeVisible();
      expect(await noHScroll(page)).toBe(true);
      await page.setViewportSize({ width, height: 1400 });
      await page.locator('section[aria-labelledby="cr-checks"]').screenshot({ path: `${SHOTS}/cr-data-diff-${theme}-${width}.png` });
    });
  }

  test("the plan says what the data diff found", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "changes/p1/12?tab=plan");
    await expect(page.getByTestId("plan-data-diff")).toHaveText("Data diff: 2 models changed, 1 with removed rows");
    await page.getByTestId("plan-data-diff").scrollIntoViewIfNeeded();
    await page.getByRole("tabpanel").screenshot({ path: `${SHOTS}/cr-plan-data-diff.png` });
  });

  test("Preview rows opens the preview on that model", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, "changes/p1/12?tab=checks");
    await page.getByTestId("ci-check-data-diff").getByRole("button", { name: /Data diff/ }).click();
    await page.getByTestId("data-diff-model-stg_orders").getByRole("button", { name: "Preview rows" }).click();
    await expect(page).toHaveURL(/tab=preview/);
    await expect(page.getByTestId("cr-preview")).toBeVisible();
  });

  test("Alert me creates a dbt alert from a model", async ({ page }) => {
    const server = fresh();
    await mockApi(page, server);
    await go(page, `catalog/p1/${encodeURIComponent(CAT_ORDERS)}`);
    await page.getByRole("button", { name: /Alert me about/ }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Send to").fill("data-team@example.com");
    await expect(dialog.getByText("New dbt alert")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/alert-dbt-dialog.png` });
    await dialog.getByRole("button", { name: "Create alert" }).click();
    await expect(page.getByRole("button", { name: "View in Alerts & Reports" })).toBeVisible();
    expect(server.schedules).toHaveLength(1);
    expect(server.schedules[0].type).toBe("dbt_alert");
  });

  test("the alert dialog fits at 390px", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, `catalog/p1/${encodeURIComponent(CAT_ORDERS)}`, "dark", 390);
    await page.getByRole("button", { name: /Alert me about/ }).click();
    await expect(page.getByRole("dialog")).toBeVisible();
    expect(await noHScroll(page)).toBe(true);
  });
});

test.describe("dbt alert in Alerts & Reports on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(60_000);

  for (const theme of ["light", "dark"] as const) {
    test(`the list shows the dbt alert and the editor edits its condition: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS });
      server.seedObservability();
      server.schedules.push({
        id: "sch1", type: "dbt_alert", name: "Orders: build time above normal", description: "", active: true,
        crontab: "*/15 * * * *", timezone: "UTC", next_run_at: "2026-12-10T13:15:00Z", last_state: "success",
        last_eval_at: "2026-12-10T13:00:00Z", owners: [{ user_id: "u1", email: "alice@example.com" }],
        updated_at: "2026-12-10T12:00:00Z", can_manage: true,
        dbt_condition: { kind: "build_time_above", scope: { kind: "project", value: null }, project_id: "p1", environment_id: null, threshold_pct: 50, send_resolved: true },
        validator_type: "operator", validator_config: { op: ">", threshold: 0 },
        recipients: [{ kind: "email", address: "data-team@example.com" }], targets: [],
      });
      await mockApi(page, server);
      await page.route((u) => u.pathname === `/api/ws/${WS}/folders/alerts`, (route) =>
        route.fulfill({ status: 200, contentType: "application/json", body: "[]" }));
      await page.route((u) => u.pathname === `/api/ws/${WS}/alerts/sch1`, (route) => {
        const s = server.schedules[0];
        return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(s) });
      });
      await page.clock.install({ time: new Date(OBS_NOW) });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
      await page.goto(`/explore/${WS}/alerts`);
      await expect(page.getByText("Orders: build time above normal")).toBeVisible({ timeout: 45_000 });
      await page.screenshot({ path: `${SHOTS}/alerts-list-dbt-${theme}.png` });
      await page.goto(`/explore/${WS}/alerts/sch1`);
      await page.getByRole("tab", { name: "Condition" }).click();
      await expect(page.getByTestId("dbt-condition")).toBeVisible({ timeout: 30_000 });
      await expect(page.getByText("dbt alert", { exact: true })).toBeVisible();
      await page.setViewportSize({ width: 1440, height: 1000 });
      await page.screenshot({ path: `${SHOTS}/alert-dbt-editor-${theme}.png`, clip: { x: 224, y: 80, width: 1216, height: 800 } });
    });
  }
});
