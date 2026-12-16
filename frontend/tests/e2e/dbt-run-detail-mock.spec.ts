import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";
import { skippedRunDto, waitObjectErrorRunDto } from "../../src/components/dbt/__tests__/fakePipelineRuns";

/**
 * The pipeline run detail in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the rerun flow; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-run-detail-shots";
const PERMS = ["dbt:read", "dbt:run:read", "dbt:cr:read", "pipeline:manage", "dbt:job:run"];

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
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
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

test.describe("dbt pipeline run detail on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh() {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.wsRuns.seed();
    server.seedPipelineRuns();
    return server;
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`failed run and waiting run: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, fresh());
        await go(page, `runs/${PROJECT}/r-failed`, theme, width);
        await expect(page.getByTestId("run-failed")).toBeVisible();
        await expect(page.getByTestId("run-model-fct_revenue")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/run-failed-${theme}-${width}.png`, fullPage: true });
        // The page scrolls inside the layout, so the models table is shot on its own.
        const models = page.getByRole("region", { name: "Models" });
        await models.evaluate((el) => el.scrollIntoView({ block: "start" }));
        const box = (await models.boundingBox())!;
        const vh = page.viewportSize()!.height;
        // From just above the Models heading to the bottom of the window, so no log line is cut at the top edge.
        await page.screenshot({ path: `${SHOTS}/run-models-${theme}-${width}.png`, clip: { x: 0, y: Math.max(0, box.y - 24), width, height: Math.min(vh - Math.max(0, box.y - 24), 900) } });
        await page.goto(`/explore/${WS}/dbt/runs/${PROJECT}/r-waiting`);
        await expect(page.getByTestId("run-waiting")).toBeVisible();
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/run-waiting-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    test(`skipped run: ${theme}`, async ({ page }) => {
      const server = fresh();
      server.runs.unshift(skippedRunDto() as never);
      await mockApi(page, server);
      await go(page, `runs/${PROJECT}/r-skipped`, theme);
      await expect(page.getByTestId("steps-skipped")).toHaveText("2 steps skipped");
      const steps = page.getByRole("region", { name: "Steps" });
      await expect(steps.getByText("Skipped").first()).toBeVisible();
      expect(await noHScroll(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/run-skipped-${theme}.png`, fullPage: true });
    });
  }

  for (const theme of ["light", "dark"] as const) {
    test(`wait.object error: ${theme}`, async ({ page }) => {
      const server = fresh();
      server.runs.unshift(waitObjectErrorRunDto("location_not_permitted") as never);
      await mockApi(page, server);
      await go(page, `runs/${PROJECT}/r-wait-error`, theme);
      await expect(page.getByTestId("run-error-code").first()).toHaveText("location_not_permitted");
      await expect(page.getByRole("link", { name: "Storage permissions for wait.object" }).first()).toBeVisible();
      expect(await noHScroll(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/run-wait-object-error-${theme}.png`, fullPage: true });
    });
  }

  test("rerun from the failed model opens the new run", async ({ page }) => {
    await mockApi(page, fresh());
    await go(page, `runs/${PROJECT}/r-failed`);
    await page.getByRole("button", { name: "Rerun from failed model" }).click();
    await expect(page).toHaveURL(/\/r-failed-again$/);
    await expect(page.getByText(/Rerun of/)).toBeVisible();
  });
});
