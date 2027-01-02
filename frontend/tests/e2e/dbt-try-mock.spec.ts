import { test, expect, type Locator, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { aTry, DAG_FILE, DAG_SOURCE, FakeTry, options, passedCheck } from "../../src/components/dbt/studio/try/__tests__/fakeTry";
import type { DbtDagCheck, DbtTry, DbtTryTask } from "../../src/api/generated/model";
import { assertNoAxeViolations } from "./axe";

/**
 * Trying a DAG, the DAG check of a pull request and the last try, in a real browser against an IN-MEMORY MOCK of the
 * API (these routes do not answer yet). It proves layout, keyboard and axe; it proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1. Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-try-shots).
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-try-shots";
const PERMS = ["dbt:read", "dbt:develop", "dbt:environment:read", "dbt:cr:read", "dbt:ci:run"];
const LONG = "daily_sales_" + "x".repeat(238);

/** Seconds from now, so "2 minutes ago" and the elapsed times match the picture. */
const ago = (s: number) => new Date(Date.now() - s * 1000).toISOString();

const task = (task_id: string, state: DbtTryTask["state"], startedAgo?: number, seconds?: number): DbtTryTask => ({
  task_id,
  state,
  started_at: startedAgo === undefined ? null : ago(startedAgo),
  finished_at: startedAgo === undefined || seconds === undefined ? null : ago(startedAgo - seconds),
});

const running = (long = false): DbtTry =>
  aTry({
    created_at: ago(125),
    dag_id: long ? LONG : "daily_sales",
    lines: [
      { line: "checking", state: "done", started_at: ago(125), finished_at: ago(114), done: 0, total: 0 },
      { line: "loading", state: "done", started_at: ago(114), finished_at: ago(100), done: 0, total: 0 },
      { line: "running", state: "running", started_at: ago(100), done: 3, total: 6 },
      { line: "returning", state: "pending", done: 0, total: 0 },
    ],
    tasks: [
      task("wait_for_orders", "success", 100, 6),
      task(long ? LONG : "stg_orders.run", "success", 94, 21),
      task("stg_customers.run", "success", 94, 18),
      task("fct_sales.run", "running", 71),
      task("fct_sales.test", "not_started"),
      task("send_report", "not_started"),
    ],
  });

const check = (long = false): DbtDagCheck => {
  const base = passedCheck();
  const names = ["wait_for_orders", "stg_orders.run", "stg_customers.run", "fct_sales.run", "fct_sales.test", "send_report"];
  return {
    ...base,
    dags: [
      {
        ...base.dags[0]!,
        dag_id: long ? LONG : "daily_sales",
        file: DAG_FILE,
        owner: long ? LONG : "Linh Tran",
        tasks: names.map((task_id, i) => ({ task_id, operator: i === 5 ? "EmailOperator" : "DbtRunLocalOperator", kind: i === 0 ? "sensor" : i === 5 ? "mail" : "dbt" })),
      },
    ],
  };
};

function seed(setup: (fake: FakeTry) => void = () => {}) {
  const inner = new FakeDbtServer({ permissions: PERMS, branch: "feat/daily-sales", extraFiles: { [DAG_FILE]: DAG_SOURCE } });
  inner.seedChangeRequests();
  inner.ciRuns[0]!.checks.splice(3, 0, { name: "dags-load", status: "passed", started_at: "2026-12-08T07:36:00Z", finished_at: "2026-12-08T07:36:11Z", summary: "1 DAG file, no errors", log_url: null, counts: null, dag_check_id: "chk-1" });
  const fake = new FakeTry(inner);
  fake.checks = [check()];
  fake.options = options({ scheduled_jobs: 2 });
  setup(fake);
  return fake;
}

async function open(page: Page, fake: FakeTry, path: string, width: number) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (url.pathname === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (url.pathname === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (url.pathname === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: fake.inner.permissions }]);
    }
    if (url.pathname === `/api/ws/${WS}/databases`) return json(fake.inner.connections);
    if (url.pathname.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = fake.handle(req.method(), url.pathname + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

const noSideScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
const fits = (box: Locator) => box.evaluate((e) => e.scrollWidth <= e.clientWidth + 1);

/** The tree opens its top level on its own, a moment after the files arrive: click the folder only if it stays closed. */
async function openDagFile(page: Page) {
  const tree = page.getByRole("tree", { name: "Project files" });
  const folder = tree.getByRole("treeitem").filter({ has: page.getByText("dags", { exact: true }) }).first();
  const open = await expect
    .poll(() => folder.getAttribute("aria-expanded"), { timeout: 1500 })
    .toBe("true")
    .then(() => true, () => false);
  if (!open) await tree.getByText("dags", { exact: true }).click();
  await tree.getByText("daily_sales.py", { exact: true }).click();
}

const studio = `${PROJECT}/studio`;

test.describe("trying a DAG on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1");
  test.use({ deviceScaleFactor: 2 });
  test.setTimeout(45_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const width of [1440, 390]) {
    test(`3a the dialog, ${width}px: fits and passes axe`, async ({ page }) => {
      await open(page, seed(), studio, width);
      await openDagFile(page);
      await page.getByRole("button", { name: "Try on staging…" }).click();
      const dialog = page.getByRole("dialog");
      await expect(dialog.getByRole("button", { name: "Start the try" })).toBeEnabled();
      expect(await fits(dialog)).toBe(true);
      await page.waitForTimeout(300);
      await assertNoAxeViolations(page, `dialog ${width}`, '[role="dialog"]');
      if (width === 1440) await page.screenshot({ path: `${SHOTS}/3a-try-dialog.png` });
    });

    test(`3b the Try run tab, ${width}px: fits and passes axe`, async ({ page }) => {
      await open(page, seed((f) => (f.tries = [running()])), studio, width);
      await openDagFile(page);
      await page.getByRole("tab", { name: "Try run" }).click();
      const panel = page.getByRole("tabpanel", { name: "Try run" });
      await expect(panel.getByRole("heading", { name: "Trying a41c9e2 on staging" })).toBeVisible();
      if (width === 1440) {
        // The console starts small: pull it up, as a person would to follow a run.
        const handle = page.getByRole("separator").last();
        await handle.focus();
        for (let i = 0; i < 4; i++) await page.keyboard.press("ArrowUp");
      }
      expect(await noSideScroll(page)).toBe(true);
      expect(await fits(panel)).toBe(true);
      await assertNoAxeViolations(page, `try run ${width}`, '[data-testid="dbt-console"]');
      if (width === 1440) await page.screenshot({ path: `${SHOTS}/3b-try-run.png` });
    });

    test(`4 the DAG check of a pull request, ${width}px: fits and passes axe`, async ({ page }) => {
      await open(page, seed((f) => (f.tries = [aTry({ state: "done", outcome: "passed", created_at: ago(7200) })])), "changes/p1/12?tab=checks", width);
      await page.getByRole("button", { name: "DAGs load" }).click();
      await expect(page.getByRole("group", { name: "daily_sales" })).toBeVisible();
      await expect(page.getByTestId("last-try")).toContainText("passed");
      expect(await noSideScroll(page)).toBe(true);
      await page.waitForTimeout(300);
      await assertNoAxeViolations(page, `pull request ${width}`, "main");
      if (width === 1440) {
        // The app shell scrolls inside itself: grow the window so the picture has the whole page.
        const hidden = await page.evaluate(() => Math.max(0, ...[...document.querySelectorAll("*")].filter((e) => /auto|scroll/.test(getComputedStyle(e).overflowY)).map((e) => e.scrollHeight - e.clientHeight)));
        await page.setViewportSize({ width, height: 900 + hidden });
        await page.screenshot({ path: `${SHOTS}/4-pull-request.png`, fullPage: true });
      }
    });
  }

  test("names of 250 characters at 390px do not widen the dialog, the tab or the check", async ({ page }) => {
    const fake = seed((f) => {
      f.checks = [check(true)];
      f.tries = [running(true)];
    });
    await open(page, fake, studio, 390);
    await openDagFile(page);
    await page.getByRole("tab", { name: "Try run" }).click();
    const panel = page.getByRole("tabpanel", { name: "Try run" });
    await expect(panel.getByRole("cell", { name: LONG })).toBeVisible();
    expect(await fits(panel)).toBe(true);
    expect(await noSideScroll(page)).toBe(true);
    await page.getByRole("button", { name: "Try on staging…" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByRole("button", { name: "Start the try" })).toBeEnabled();
    expect(await fits(dialog)).toBe(true);
    await page.goto(`/explore/${WS}/dbt/changes/p1/12?tab=checks`);
    await page.getByRole("button", { name: "DAGs load" }).click();
    await expect(page.getByRole("group", { name: LONG })).toBeVisible();
    expect(await noSideScroll(page)).toBe(true);
  });
});
