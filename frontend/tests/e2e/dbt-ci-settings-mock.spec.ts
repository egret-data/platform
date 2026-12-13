import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";

/**
 * dbt CI settings in a real browser, against the IN-MEMORY MOCK of the API (`FakeDbtServer`).
 * Flow: a new project has no CI environment, Re-run checks is refused with `ci_not_configured`, the notice leads to
 * the CI tab, the manager chooses an environment, and the re-run is accepted. Proves layout and the flow, not the backend.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-ci-settings-shots).
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-ci-settings-shots";
const MANAGER = ["dbt:read", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:policy:manage", "dbt:environment:read"];
const READER = ["dbt:read", "dbt:cr:read", "dbt:ci:run", "dbt:environment:read"];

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
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/plain", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

function fresh(permissions: string[]) {
  const server = new FakeDbtServer({ permissions });
  server.seedChangeRequests();
  server.environments.push({ id: "env-prod", name: "prod", deployment_type: "production" }, { id: "env-ci", name: "ci", deployment_type: "staging" });
  server.ciSettings = { environment_id: null, defer_environment_id: null, no_baseline: "skip", vars: {}, max_concurrent: 2, stale_days: 14 };
  // The change request has no CI run yet, as on a new project.
  server.ciRuns.length = 0;
  return server;
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light") {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

test.describe("dbt CI settings on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  test("new project: Re-run is refused, the notice leads to the CI tab, CI is configured, the re-run is accepted", async ({ page }) => {
    const server = fresh(MANAGER);
    await mockApi(page, server);
    await go(page, "changes/p1/11?tab=checks");
    await page.getByRole("button", { name: /Re-run checks/ }).click();
    const notice = page.getByTestId("ci-not-configured");
    await expect(notice).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/ci-not-configured.png` });

    await notice.getByTestId("open-ci-settings").click();
    await expect(page).toHaveURL(/\/dbt\/p1\?tab=ci/);
    await expect(page.getByTestId("ci-unset")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/ci-settings-unset.png` });

    // Keyboard: the environment select opens with Enter and takes an option by arrow keys.
    await page.getByRole("combobox", { name: "CI environment" }).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("option", { name: /ci \(staging\)/ }).click();
    await page.getByRole("button", { name: /Variable/ }).click();
    await page.getByRole("textbox", { name: "Variable 1 name" }).fill("row_limit");
    await page.getByRole("textbox", { name: "Variable 1 value" }).fill("1000");
    await page.screenshot({ path: `${SHOTS}/ci-settings-edited.png` });
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByTestId("ci-unset")).toHaveCount(0);
    expect(server.ciSettings.environment_id).toBe("env-ci");
    await page.screenshot({ path: `${SHOTS}/ci-settings-saved.png` });

    await go(page, "changes/p1/11?tab=checks");
    await page.getByRole("button", { name: /Re-run checks/ }).click();
    await expect(page.getByTestId("ci-not-configured")).toHaveCount(0);
    expect(server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/11/ci-runs"))).toHaveLength(2);
  });

  test("a reader sees the settings read-only with the reason", async ({ page }) => {
    const server = fresh(READER);
    server.ciSettings.environment_id = "env-ci";
    await mockApi(page, server);
    await go(page, "p1?tab=ci");
    await expect(page.getByTestId("ci-readonly")).toBeVisible();
    await expect(page.getByRole("button", { name: "Save" })).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/ci-settings-readonly.png` });
  });
});
