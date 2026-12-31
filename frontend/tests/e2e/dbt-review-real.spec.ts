import { test, expect, type Page, type Browser } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdirSync } from "node:fs";
import { loginLocalAdmin } from "./helpers";

/**
 * dbt P4.3 review UI against the REAL backend (egret serve + Postgres). Opt-in: EGRET_E2E_DBT_REAL=1,
 * Vite on :5173 proxying /api to :8080, a seeded project (EGRET_E2E_DBT_PROJECT) whose git host points at a local
 * stub of the GitHub REST API. Real: gate, reviews, merge, 409, override, policy, files, diff, permissions.
 * Not real: the git host (stub) and CI runs (rows inserted by SQL, there is no CI runner here).
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_REAL === "1";
const PID = process.env.EGRET_E2E_DBT_PROJECT ?? "";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-review-real-shots";
const PG = process.env.EGRET_E2E_PG_CONTAINER ?? "egret-dev-postgres-1";

const sql = (q: string) => execFileSync("docker", ["exec", PG, "psql", "-U", "egret", "-d", "egret", "-At", "-c", q]).toString().trim();

async function api(page: Page, method: string, path: string, data?: unknown) {
  const cookies = await page.context().cookies();
  const csrf = cookies.find((c) => c.name === "egret_csrf")?.value ?? "";
  const res = await page.request.fetch(`/api/ws/default/dbt/projects/${PID}${path}`, {
    method, data, headers: { "X-Egret-CSRF": csrf, "Content-Type": "application/json" },
  });
  return { status: res.status(), body: await res.json().catch(() => null) };
}

/** A new open change request plus a CI run on its head with every built-in check green. */
async function newCr(page: Page, title: string, ci: "passed" | "none" = "passed") {
  const r = await api(page, "POST", "/change-requests", { branch: `feat/${Date.now()}`, title });
  expect(r.status, JSON.stringify(r.body)).toBe(201);
  const n = r.body.number as number;
  if (ci === "passed") {
    const run = sql(
      `INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) SELECT project_id, id, head_sha, 'push', 'passed', 'ci_x' FROM dbt.change_requests WHERE project_id='${PID}' AND number=${n} RETURNING id`,
    ).split("\n")[0];
    for (const c of ["parse", "lint", "slim-build", "tests"]) sql(`INSERT INTO dbt.ci_checks (run_id, name, status) VALUES ('${run}', '${c}', 'passed')`);
    // A baseline release and a manifest on the head, so the change is classed (minor: one model's checksum moved) and
    // the gate asks for the policy's one approval instead of the two it asks of an `unknown` change.
    const m = (sum: string) => `convert_to('{"nodes":{"model.shop.orders_daily":{"resource_type":"model","name":"orders_daily","unique_id":"model.shop.orders_daily","checksum":{"name":"sha256","checksum":"${sum}"},"config":{"materialized":"table"},"columns":{}}},"sources":{}}','UTF8')`;
    const rel = sql(`SELECT id FROM dbt.releases WHERE project_id='${PID}' ORDER BY number DESC LIMIT 1`);
    sql(`INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ('${PID}', '${rel}', ${m("a")}) ON CONFLICT (release_id) DO NOTHING`);
    sql(`UPDATE dbt.ci_runs SET baseline_release_id='${rel}' WHERE id='${run}'`);
    sql(`INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ('${run}', 'manifest.json', ${m("b")})`);
  }
  return n;
}

async function asReviewer(browser: Browser) {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  process.env.EGRET_E2E_EMAIL = "reviewer@egret.local";
  process.env.EGRET_E2E_PASSWORD = "Reviewer12345!";
  await page.goto("/login");
  await page.getByPlaceholder("Email").fill("reviewer@egret.local");
  await page.getByPlaceholder("Password").fill("Reviewer12345!");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.waitForURL(/\/explore\/[^/]+\//, { timeout: 20_000 });
  return page;
}

/** The CI run for the change fails on `tests`, run and check both. */
function failTests(n: number) {
  const runs = `SELECT r.id FROM dbt.ci_runs r JOIN dbt.change_requests c ON c.id=r.cr_id WHERE c.project_id='${PID}' AND c.number=${n}`;
  sql(`UPDATE dbt.ci_checks SET status='failed' WHERE name='tests' AND run_id IN (${runs})`);
  sql(`UPDATE dbt.ci_runs SET status='failed' WHERE id IN (${runs})`);
}

const shot = (page: Page, name: string) => page.screenshot({ path: `${SHOTS}/${name}.png`, fullPage: true });
const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);

test.describe("dbt review UI on the real backend", () => {
  test.skip(!ENABLED || !PID, "opt-in: EGRET_E2E_DBT_REAL=1 and EGRET_E2E_DBT_PROJECT=<project id>");
  test.setTimeout(180_000);
  mkdirSync(SHOTS, { recursive: true });

  test("gate unmet, review, merge refused with 409, override with a reason", async ({ page, browser }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    const n = await newCr(page, "feat: orders_daily with customer email");
    await page.goto(`/explore/default/dbt/changes/${PID}/${n}`);
    const bar = page.getByTestId("gate-bar");
    await expect(bar.getByTestId("req-approvals")).toContainText("Not met");
    await shot(page, "01-gate-unmet");

    // Self approval is refused by the policy: the author's own review does not count.
    const reviewer = await asReviewer(browser);
    await reviewer.setViewportSize({ width: 1440, height: 900 });
    await reviewer.goto(`/explore/default/dbt/changes/${PID}/${n}`);
    // The server reads the changed files the first time somebody opens Files; owner rules wait for that.
    await reviewer.getByRole("tab", { name: "Files changed" }).click();
    await expect(reviewer.getByTestId("file-models/marts/orders_daily.sql")).toBeVisible();
    await reviewer.getByRole("tab", { name: "Conversation" }).click();
    await reviewer.getByRole("textbox", { name: "Comment" }).fill("Does the email column need masking?");
    await reviewer.keyboard.press("Control+Enter");
    await expect(reviewer.getByTestId("cr-timeline")).toContainText("Does the email column need masking?");
    // A comment changes nothing for the gate.
    await expect(reviewer.getByTestId("gate-bar").getByTestId("req-approvals")).toContainText("Not met");
    await reviewer.getByTestId("review-form").getByRole("button", { name: "Approve" }).click();
    await expect(reviewer.getByTestId("gate-bar").getByTestId("gate-headline")).toHaveText("Ready to merge");
    await shot(reviewer, "02-reviews-approved-reviewer-view");

    await page.reload();
    await expect(page.getByTestId("gate-headline")).toHaveText("Ready to merge");
    await page.getByRole("tab", { name: "Conversation" }).click();
    await shot(page, "03-reviews-author-view");

    // A check turns red after the page loaded: Merge still looks available, the server says 409.
    failTests(n);
    await page.getByTestId("merge-open").click();
    await shot(page, "04-merge-dialog");
    await page.getByTestId("merge-confirm").click();
    await expect(page.getByTestId("merge-refused")).toBeVisible();
    await shot(page, "05-merge-409");

    // The author may not override their own change: no override offer is shown to them.
    await expect(page.getByTestId("override-start")).toHaveCount(0);
    await shot(page, "06-no-override-for-author");
    expect(await noSideScroll(page)).toBe(true);
    await reviewer.close();
  });

  test("override by someone else, then merged", async ({ page, browser }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    const n = await newCr(page, "fix: hotfix with red check");
    failTests(n);
    const reviewer = await asReviewer(browser);
    await reviewer.setViewportSize({ width: 1440, height: 900 });
    await reviewer.goto(`/explore/default/dbt/changes/${PID}/${n}`);
    // The server reads the changed files the first time somebody opens Files; owner rules wait for that.
    await reviewer.getByRole("tab", { name: "Files changed" }).click();
    await expect(reviewer.getByTestId("file-models/marts/orders_daily.sql")).toBeVisible();
    await reviewer.getByRole("tab", { name: "Conversation" }).click();
    await reviewer.getByTestId("review-form").getByRole("button", { name: "Approve" }).click();
    await expect(reviewer.getByTestId("cr-timeline")).toContainText("approved these changes");
    await expect(reviewer.getByTestId("gate-headline")).not.toContainText("review it");
    await expect(reviewer.getByTestId("gate-headline")).not.toHaveText("Ready to merge");
    await shot(reviewer, "07-red-check-blocked");
    await reviewer.getByTestId("merge-open").click();
    const why = reviewer.getByLabel("Why is this safe to merge?");
    await why.fill("too short");
    await expect(reviewer.getByTestId("merge-confirm")).toBeDisabled();
    await why.fill("CI runner is down, verified by hand");
    await shot(reviewer, "08-override-filled");
    await reviewer.getByTestId("merge-confirm").click();
    await expect(reviewer.getByTestId("gate-headline")).toHaveText("Merged");
    await shot(reviewer, "09-merged");
    await reviewer.close();
  });

  test("files, diff and policy", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await loginLocalAdmin(page);
    const n = await newCr(page, "feat: files and diff");
    await page.goto(`/explore/default/dbt/changes/${PID}/${n}`);
    await page.getByRole("tab", { name: "Commits" }).click();
    await expect(page.getByRole("list", { name: "Commits" }).getByRole("listitem").first()).toBeVisible();
    await page.getByRole("tab", { name: "Files changed" }).click();
    const row = page.getByTestId("file-models/marts/orders_daily.sql");
    await expect(row).toBeVisible();
    await shot(page, "10-files");
    await row.getByRole("button").click();
    await expect(row).toContainText("customer_email");
    await shot(page, "11-diff");
    await page.goto(`/explore/default/dbt/${PID}?tab=policy`);
    await expect(page.getByTestId("policy-panel")).toBeVisible();
    await shot(page, "12-policy");
    expect(await noSideScroll(page)).toBe(true);
  });
});
