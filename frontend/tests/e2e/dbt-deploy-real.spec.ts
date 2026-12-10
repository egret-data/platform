import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { loginLocalAdmin } from "./helpers";

/**
 * dbt P4.3 Access screen and deploy gate against the REAL backend (egret serve + Postgres). Opt-in:
 * EGRET_E2E_DBT_REAL=1 and EGRET_E2E_DBT_PROJECT=<id>. Same harness as dbt-review-real.spec.ts: the git host is a
 * stub and releases are rows inserted by SQL. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_REAL === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-deploy-real-shots";

const shot = (page: Page, name: string) => page.screenshot({ path: `${SHOTS}/${name}.png`, fullPage: true });
const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

async function theme(page: Page, t: "light" | "dark") {
  await page.addInitScript((v) => localStorage.setItem("theme", v), t);
  await page.emulateMedia({ colorScheme: t });
}

async function envsTab(page: Page) {
  await page.goto(`/explore/default/dbt/${PID}?tab=environments`);
  await expect(page.getByRole("columnheader", { name: "Release" })).toBeVisible();
}

test.describe("dbt Access screen and deploy gate on the real backend", () => {
  test.skip(!ENABLED || !PID, "opt-in: EGRET_E2E_DBT_REAL=1 and EGRET_E2E_DBT_PROJECT=<project id>");
  test.setTimeout(180_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const [t, width] of [["light", 1440], ["dark", 1440], ["light", 768], ["dark", 768]] as const) {
    test(`access dialog and deploy gate, ${t} ${width}px`, async ({ page }) => {
      await theme(page, t);
      await page.setViewportSize({ width, height: 900 });
      await loginLocalAdmin(page);
      await envsTab(page);
      await shot(page, `environments-${t}-${width}`);
      // No sideways scroll, and the Access button is on screen without scrolling the table.
      expect(await noSideScroll(page)).toBe(true);
      await expect(page.getByRole("button", { name: /Who can deploy to prod/ })).toBeInViewport();

      await page.getByRole("button", { name: /Who can deploy to prod/ }).click();
      const dlg = page.getByRole("dialog");
      await expect(dlg).toBeVisible();
      await expect(dlg.getByTestId("access-empty").or(dlg.getByTestId("access-table"))).toBeVisible();
      await expect(dlg.getByTestId("access-people")).not.toContainText("Searching");
      await shot(page, `access-${t}-${width}`);
      // Find a person by name, not by id: the picker offers them and the row shows their name.
      await dlg.getByRole("combobox", { name: "Kind" }).click();
      await page.getByRole("option", { name: "User" }).click();
      await dlg.getByLabel("Find a person").fill("revie");
      await dlg.getByRole("button", { name: /Add Reviewer/ }).click();
      await expect(dlg.getByTestId("access-table")).toContainText("Reviewer");
      await shot(page, `access-person-${t}-${width}`);
      expect(await noSideScroll(page)).toBe(true);
      await page.keyboard.press("Escape");

      await page.goto("/explore/default/dbt/deploy");
      await page.getByRole("button", { name: /Deploy release/ }).click();
      const d = page.getByRole("dialog");
      await d.getByLabel("Environment").click();
      await page.getByRole("option", { name: /^prod/ }).click();
      await d.getByLabel("Release").click();
      await page.getByRole("option").first().click();
      await expect(d.getByTestId("deploy-gate")).toBeVisible();
      await expect(d.getByTestId("deploy-gate-headline")).toBeVisible();
      await shot(page, `deploy-gate-${t}-${width}`);
      const gateAgain = page.waitForResponse((r) => r.url().includes("/deploy-gate") && r.url().includes("backfill_from=2026-12-01") && r.url().includes("backfill_to=2026-12-05"));
      await d.getByLabel("Backfill from").fill("2026-12-01");
      await d.getByLabel("Backfill to").fill("2026-12-05");
      expect((await gateAgain).status()).toBe(200);
      await shot(page, `deploy-backfill-${t}-${width}`);
      expect(await noSideScroll(page)).toBe(true);
    });
  }
});
