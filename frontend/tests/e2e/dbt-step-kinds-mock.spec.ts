import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";
import { engineRunDto } from "../../src/components/dbt/__tests__/fakePipelineRuns";

/**
 * The step kinds of R1.5 (sql, http, wait, script) in a real browser. The pipeline editor in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`;
 * the real routes are 501 stubs for now). Proves layout and the rerun flow; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-step-kinds-shots";
const PERMS = ["dbt:read", "dbt:develop"];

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
    if (path === "/api/control-plane/storage") {
      const r = server.handle(req.method(), path + url.search);
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 1500) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
const EDIT = `${PROJECT}/pipelines/daily_sales/edit`;
const BROKEN = "name: daily_sales\nsteps:\n  - id: count\n    type: sql.query\n    params:\n      connection: warehouse\n      sql: select count(*) from raw.orders\n  - id: ping\n    type: http.request\n    params:\n      method: GET\n      url: https://example.com/ready\n      timeout_s: 9000\n";

test.describe("dbt pipeline step kinds on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`type picker and a SQL step: ${theme} ${width}px`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: PERMS });
        server.pipelines.engineKinds = true;
        await mockApi(page, server);
        await go(page, EDIT, theme, width, width < 1000 ? 1900 : 1500);
        await page.getByRole("combobox", { name: "Add step" }).click();
        await expect(page.getByRole("option", { name: /SQL query/ })).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/step-picker-${theme}-${width}.png` });
        await page.getByRole("option", { name: /SQL query/ }).click();
        await expect(page.getByLabel(/Time limit/)).toHaveValue("300");
        await page.getByRole("textbox", { name: "Connection", exact: true }).fill("warehouse");
        await page.getByRole("textbox", { name: "Catalog", exact: true }).fill("analytics");
        await page.getByLabel("SQL", { exact: true }).fill("select count(*) from raw.orders");
        await page.getByLabel(/Time limit/).fill("5000");
        await expect(page.getByTestId("timeout_s-error")).toHaveText("At most 3600 seconds (1 h).");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/step-sql-limit-${theme}-${width}.png`, fullPage: true });
        await page.getByLabel(/Time limit/).fill("900");
        await expect(page.getByTestId("timeout_s-hint")).toContainText("at most 3600");
        await expect(page.getByTestId("validation")).toHaveText("Valid");
        await page.screenshot({ path: `${SHOTS}/step-sql-${theme}-${width}.png`, fullPage: true });
      });

      test(`a server that cannot run the kinds yet: ${theme} ${width}px`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: PERMS });
        server.pipelines.setYaml(BROKEN);
        await mockApi(page, server);
        await go(page, EDIT, theme, width, width < 1000 ? 1900 : 1500);
        await expect(page.getByTestId("timeout_s-error")).toHaveText("Set a time limit in seconds.");
        await expect(page.getByTestId("type-error")).toContainText("cannot run on this server yet");
        await expect(page.getByTestId("problems")).not.toContainText("`");
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/step-problems-${theme}-${width}.png`, fullPage: true });
        await page.getByRole("combobox", { name: "Add step" }).click();
        await expect(page.getByRole("option", { name: /SQL query/ })).toHaveAttribute("aria-disabled", "true");
        await expect(page.getByRole("option", { name: /SQL query/ })).toContainText("Not available on this server yet");
        await page.screenshot({ path: `${SHOTS}/step-picker-off-${theme}-${width}.png` });
      });

      test(`run detail with kinds and attempts: ${theme} ${width}px`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:run:read"] });
        server.wsRuns.seed();
        server.seedPipelineRuns();
        server.runs.unshift(engineRunDto() as never);
        await mockApi(page, server);
        await go(page, `runs/${PROJECT}/r-engine`, theme, width);
        await expect(page.getByTestId("step-attempts")).toHaveText("Attempt 3");
        await expect(page.getByTestId("step-kind")).toHaveCount(3);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/run-kinds-${theme}-${width}.png`, fullPage: true });
      });
    }
  }

  for (const theme of ["light", "dark"] as const) {
    test(`wait.object form and soft_fail checkbox: ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: PERMS });
      server.pipelines.engineKinds = true;
      server.storageConnections = ["raw-landing", "lake"];
      await mockApi(page, server);
      await go(page, EDIT, theme, 1440, 1500);
      await page.getByRole("combobox", { name: "Add step" }).click();
      await page.getByRole("option", { name: /Wait for a file/ }).click();
      await expect(page.getByLabel(/Time limit/)).toHaveValue("3600");
      await page.getByLabel("Storage location").click();
      await page.getByRole("option", { name: "raw-landing" }).click();
      await page.getByLabel(/Object key or prefix/).fill("orders/{{ ds }}/_SUCCESS");
      const soft = page.getByRole("checkbox", { name: "Skip the rest if this times out" });
      await expect(soft).toBeVisible();
      await soft.click();
      await expect(soft).toHaveAttribute("aria-checked", "true");
      expect(await noHScroll(page)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/wait-object-${theme}.png`, fullPage: true });
    });
  }
});
