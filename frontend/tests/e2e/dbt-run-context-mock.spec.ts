import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * R1.5 run context (G16) in a real browser against the IN-MEMORY MOCK of the API: the secret editor of an environment,
 * the variable help of a step and the partition variable. Proves layout; proves nothing about the real backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-run-context-shots";
const PERMS = ["dbt:read", "dbt:develop", "dbt:environment:read", "dbt:environment:manage"];

async function mockApi(page: Page, server: FakeDbtServer) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`) || path === "/api/control-plane/secrets") {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width: 1440, height: 1500 });
  await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
  await page.goto(`/explore/${WS}/dbt/${path}`);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

test.describe("dbt run context on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  test("an environment binds a secret by name and the missing one is marked on its line", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.workspaceSecrets = ["warehouse-password", "slack-webhook"];
    await mockApi(page, server);
    await go(page, `${PROJECT}?tab=environments`);
    await page.getByRole("button", { name: /Environment/ }).click();
    await page.getByLabel("Name", { exact: true }).fill("stage");
    await page.getByLabel("Target catalog").fill("analytics");
    await page.getByLabel("Target schema").fill("stage");
    await page.getByRole("button", { name: "Secret", exact: true }).click();
    await page.getByLabel("Secret variable 1 name").fill("WAREHOUSE_PASS");
    await page.getByRole("combobox", { name: "Secret 1" }).click();
    await page.getByRole("option", { name: "warehouse-password" }).click();
    await page.screenshot({ path: `${SHOTS}/env-secrets.png` });
    server.workspaceSecrets = [];
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page.getByTestId("secret-row-error")).toContainText("warehouse-password");
    expect(await noHScroll(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/env-secret-not-found.png` });
  });

  test("a step lists the variables its text fields can use, next to the partition variable", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: PERMS });
    server.pipelines.engineKinds = true;
    server.pipelines.setYaml("name: daily_sales\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2025-01-01\nsteps:\n  - id: ping\n    type: http.request\n    params:\n      method: GET\n      url: https://example.com/{{ ds\n      timeout_s: 30\n");
    await mockApi(page, server);
    await go(page, `${PROJECT}/pipelines/daily_sales/edit`);
    await page.getByTestId("template-help").locator("summary").click();
    await expect(page.getByTestId("template-help")).toContainText("{{ data_interval_start }}");
    await expect(page.getByTestId("url-error")).toContainText("template that is not closed");
    await expect(page.getByLabel("Triggers and partition")).toContainText("var('egret_partition')");
    expect(await noHScroll(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/step-template-help.png`, fullPage: true });
  });
});
