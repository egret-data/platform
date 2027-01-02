import { test, expect, type Page } from "@playwright/test";

import type { AirflowGrid } from "../../src/routes/pipelines/airflow/airflowRunTypes";
import { fakeAirflow, type FakeAirflow } from "../../src/routes/pipelines/airflow/__tests__/fakeAirflowRuns";
import { assertNoAxeViolations } from "./axe";

/**
 * The pipeline run pages (list, one pipeline with its grid) in a real browser, against the same in-memory fake
 * the unit tests use: light and dark, 390 px, by keyboard, and a large grid. Proves the UI, not the backend.
 * Opt-in: EGRET_E2E_AIRFLOW_MOCK=1. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_AIRFLOW_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS;
const HARNESS = "/tests/e2e/harness/airflow-runs.html";
const LIST = "/pipelines/ws";
const pipeline = (dag: string, extra = "") =>
  `/pipelines/ws/airflow/env-prod/pipeline?dag=${encodeURIComponent(dag)}${extra}`;

test.skip(!ENABLED, "set EGRET_E2E_AIRFLOW_MOCK=1");

async function mock(page: Page, theme: "light" | "dark" = "light"): Promise<FakeAirflow> {
  const fake = fakeAirflow(new Date());
  await page.addInitScript((t) => window.localStorage.setItem("egret-theme", t), theme);
  await page.route(
    (url) => url.pathname.startsWith("/api/"),
    async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });
      if (url.pathname === "/api/me/workspaces") {
        return json([{ id: "ws-1", slug: "ws", name: "ws", permissions: ["dbt:read", "dbt:run:read", "pipeline:manage"] }]);
      }
      const reply = fake.handle(request.method(), url.pathname + url.search, request.postData());
      return json(reply.body, reply.status);
    },
  );
  return fake;
}

const open = (page: Page, at: string) => page.goto(`${HARNESS}#${at}`);
const noSidewaysScroll = (page: Page) =>
  expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);

for (const theme of ["light", "dark"] as const) {
  test(`the list and the grid pass axe, ${theme}`, async ({ page }) => {
    await mock(page, theme);
    await open(page, LIST);
    await expect(page.getByRole("link", { name: "daily_sales", exact: true })).toBeVisible();
    await assertNoAxeViolations(page, `list ${theme}`);
    await open(page, pipeline("daily_sales"));
    await expect(page.getByRole("grid", { name: "Runs of daily_sales" })).toBeVisible();
    await assertNoAxeViolations(page, `grid ${theme}`);
  });
}

test("at 390 px neither page scrolls sideways", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const fake = await mock(page);
  await open(page, LIST);
  await expect(page.getByRole("link", { name: "daily_sales", exact: true })).toBeVisible();
  await noSidewaysScroll(page);
  await assertNoAxeViolations(page, "list at 390");

  const long = `a/b.%2e-é-${"x".repeat(239)}`;
  fake.db.pipelines[0] = fake.pipeline(long, {}, [0]);
  await page.reload();
  await page.getByRole("link", { name: long, exact: true }).click();
  await expect(page.getByRole("heading", { name: long })).toBeVisible();
  await expect(page.getByRole("grid")).toBeVisible();
  await noSidewaysScroll(page);
  expect(fake.calls.filter((c) => c.path.endsWith("/grid")).map((c) => c.query.get("dag_id"))).toContain(long);
  await assertNoAxeViolations(page, "grid at 390");
});

test("by keyboard: a pipeline from the list, a run and a task in its grid", async ({ page }) => {
  await mock(page);
  await open(page, LIST);
  const link = page.getByRole("link", { name: "daily_sales", exact: true });
  await link.focus();
  await page.keyboard.press("Enter");
  const grid = page.getByRole("grid", { name: "Runs of daily_sales" });
  await expect(grid).toBeVisible();

  // One tab stop in the grid; the arrows walk it.
  await expect(grid.locator("[tabindex='0']")).toHaveCount(1);
  await grid.locator("[tabindex='0']").focus();
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("Space");
  await expect(page).toHaveURL(/run=daily_sales-1(&|$)/);
  // The second row is a group: Enter closes it. The row above it is a task: Enter opens that task of that run.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(grid.getByRole("rowheader", { name: /stg_orders\.run/ })).toHaveCount(0);
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Enter");
  // The task page is not part of these screens yet.
  await expect(page.getByRole("heading", { name: "This page doesn't exist." })).toBeVisible();
  await expect(page).toHaveURL(/runs\/daily_sales-1\/task\?task=wait_for_orders/);
});

test("1,000 tasks by 50 runs draw in under a second", async ({ page }) => {
  const fake = await mock(page);
  const small = fake.grid("daily_sales");
  const tasks = Array.from({ length: 1000 }, (_, i) => ({
    ...fake.tasks[1], task_id: `task_${i}`, display_name: `task_${i}`, groups: [],
  }));
  const big: AirflowGrid = {
    ...small,
    tasks,
    runs: Array.from({ length: 50 }, (_, i) => ({
      run: fake.summary("daily_sales", `big-${i}`, "success", 49 - i, 900 + (i % 7) * 60),
      failure: null, states: "s".repeat(1000), copies: {}, may_stop: { allowed: false, refusal: null },
    })),
  };
  fake.db.grids.daily_sales = big;
  await open(page, pipeline("daily_sales", "&tab=overview&runs=50"));
  await expect(page.getByRole("region", { name: "Last failure" })).toBeVisible();

  const took = await page.evaluate(
    () =>
      new Promise<number>((resolve) => {
        const start = performance.now();
        new MutationObserver((_, observer) => {
          if (!document.querySelector("table[role=grid] tbody th")) return;
          observer.disconnect();
          requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - start)));
        }).observe(document.body, { childList: true, subtree: true });
        const tab = [...document.querySelectorAll<HTMLElement>("[role=tab]")].find((t) => t.textContent === "Runs")!;
        tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 }));
      }),
  );
  console.log(`1,000 x 50 grid drawn in ${Math.round(took)} ms`);
  expect(took).toBeLessThan(1000);

  // The last task is reached by scrolling: rows are drawn as they come into view.
  await page.mouse.wheel(0, 100_000);
  await expect(page.getByRole("rowheader", { name: "task_999" })).toBeVisible();
});

test("pictures", async ({ browser }) => {
  test.skip(!SHOTS, "set EGRET_E2E_SHOTS to a folder");
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 });
  const page = await context.newPage();
  const fake = await mock(page);
  await open(page, LIST);
  await expect(page.getByRole("link", { name: "daily_sales", exact: true })).toBeVisible();
  await page.screenshot({ path: `${SHOTS}/list.png`, fullPage: true });

  fake.db.sourceState = "stopped";
  await page.reload();
  await expect(page.getByRole("status").first()).toBeVisible();
  await page.screenshot({ path: `${SHOTS}/list-stopped.png`, fullPage: true });

  fake.db.sourceState = "current";
  await open(page, pipeline("daily_sales"));
  await expect(page.getByRole("region", { name: "Chosen run" })).toBeVisible();
  await page.screenshot({ path: `${SHOTS}/grid-failed-run.png`, fullPage: true });
  await context.close();
});
