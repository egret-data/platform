import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { loginLocalAdmin } from "./helpers";

/**
 * dbt P4.5 Health and Catalog against the REAL backend (egret serve + Postgres, PR-B endpoints).
 * Opt-in: EGRET_E2E_DBT_REAL=1, Vite on :5173 proxying /api to :8080, a seeded project
 * (EGRET_E2E_DBT_PROJECT) with run history in `dbt.run_models` / `dbt.node_state` and a release
 * manifest. Reports every failed /api response and console error. Shots go to EGRET_E2E_SHOTS.
 */
const ENABLED = process.env.EGRET_E2E_DBT_REAL === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-health-catalog-real-shots";

function watch(page: Page) {
  const bad: string[] = [];
  const preLogin = (u: string) => u.endsWith("/api/auth/me");
  page.on("response", (r) => {
    if (r.url().includes("/api/") && r.status() >= 400 && !(r.status() === 401 && preLogin(r.url()))) bad.push(`${r.status()} ${r.request().method()} ${new URL(r.url()).pathname}${new URL(r.url()).search}`);
  });
  page.on("console", (m) => {
    if (m.type() === "error" && !m.text().includes("401")) bad.push(`console: ${m.text().slice(0, 200)}`);
  });
  return bad;
}

test.describe("dbt Health and Catalog on the real API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_REAL=1 (real backend, Vite on :5173)");
  test.setTimeout(120_000);
  mkdirSync(SHOTS, { recursive: true });

  test("Health, Catalog list and node page", async ({ page }) => {
    const bad = watch(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    await page.goto("/explore/default/dbt/health");
    await page.waitForLoadState("networkidle");
    await page.screenshot({ path: `${SHOTS}/health.png` });
    await page.goto("/explore/default/dbt/home");
    await page.waitForLoadState("networkidle");
    await page.screenshot({ path: `${SHOTS}/home.png` });
    await page.goto("/explore/default/dbt/catalog");
    await page.waitForLoadState("networkidle");
    await page.screenshot({ path: `${SHOTS}/catalog.png` });
    await page.goto(`/explore/default/dbt/catalog/${PID}/model.shop.orders`);
    await page.waitForLoadState("networkidle");
    for (const tab of ["Overview", "Runs", "Tests", "Freshness", "Cost", "Lineage"]) {
      const t = page.getByRole("tab", { name: tab });
      if (await t.count()) {
        await t.first().click();
        await page.waitForTimeout(2500);
        console.log("TAB", tab, JSON.stringify((await page.getByRole("tabpanel").innerText()).slice(0, 400)));
        await page.screenshot({ path: `${SHOTS}/node-${tab.toLowerCase()}.png` });
      }
    }
    console.log("REPORT", JSON.stringify(bad, null, 1));
    expect(bad).toEqual([]);
  });

  test("freshness policy dialog while the snippet route is still 501", async ({ page }) => {
    const bad = watch(page);
    await loginLocalAdmin(page);
    await page.goto(`/explore/default/dbt/catalog/${PID}/model.shop.orders?tab=freshness`);
    await page.getByRole("tab", { name: "Freshness" }).click();
    await page.getByRole("button", { name: "Add freshness policy" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Show the YAML" }).first().click();
    await page.waitForTimeout(1500);
    console.log("DIALOG", JSON.stringify((await page.getByRole("dialog").innerText()).slice(-300)));
    await page.screenshot({ path: `${SHOTS}/freshness-dialog-501.png` });
    console.log("REPORT2", JSON.stringify(bad));
  });
});
