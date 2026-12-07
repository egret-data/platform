import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";

/**
 * Environments tab: the run-as service account and its Grant access link, on the in-memory mock API
 * (same opt-in as dbt-studio-mock: EGRET_E2E_DBT_MOCK=1, Vite on :5173). Screenshots go to
 * EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const WS_PERMS = ["dbt:read", "dbt:environment:read", "dbt:environment:manage", "dbt:environment:set_run_as", "dbt:job:read", "dbt:job:manage"];
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-grant-shots";

async function mockApi(page: Page, server: FakeDbtServer, platformPermissions: string[]) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") {
      return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: platformPermissions });
    }
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab"], permissions: server.permissions }]);
    }
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

test.describe("dbt environments: Grant access to the run-as account", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const vp of [
      { name: "1440", width: 1440, height: 900 },
      { name: "768", width: 768, height: 1024 },
    ]) {
      test(`link for who may write policy, ${theme} at ${vp.name}`, async ({ page }) => {
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        const server = new FakeDbtServer({ permissions: WS_PERMS });
        server.environments.push({
          id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production",
          git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {},
          run_as: { principal: "svc_dbt_acme_prod" }, job_count: 0, state: null, created_by: "u1",
          created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:00Z",
        });
        await mockApi(page, server, ["policy:read", "policy:update"]);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=environments`);
        const link = page.getByRole("link", { name: "Grant access to svc_dbt_acme_prod" });
        await expect(link).toBeVisible();
        await expect(link).toHaveAttribute("href", "/governance/people/users/by-name/svc_dbt_acme_prod?grant=1");
        await page.screenshot({ path: `${SHOTS}/environment-grant-link-${theme}-${vp.name}.png` });
      });
    }
  }

  test("no link without policy:update", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: WS_PERMS });
    server.environments.push({
      id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production",
      git_ref: null, target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {},
      run_as: { principal: "svc_dbt_acme_prod" }, job_count: 0, state: null, created_by: "u1",
      created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:00Z",
    });
    await mockApi(page, server, ["policy:read"]);
    await page.goto(`/explore/${WS}/dbt/${PROJECT}?tab=environments`);
    await expect(page.getByText("Data access needs policy:update")).toBeVisible();
    await expect(page.getByRole("link", { name: /Grant access to/ })).toHaveCount(0);
  });
});
