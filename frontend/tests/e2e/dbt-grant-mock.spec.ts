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
const DOCS_SITE = `<!doctype html><html><body style="font-family:system-ui;margin:0"><div style="background:#00796b;color:#fff;padding:12px 16px;font-weight:600">dbt Docs · shop</div><div style="display:flex"><div style="width:220px;border-right:1px solid #ddd;padding:12px"><b>Project</b><ul><li>staging</li><li>marts<ul><li>orders</li></ul></li></ul></div><div style="padding:16px"><h2>orders</h2><p>One row per order.</p></div></div></body></html>`;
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
    const SA = { id: "u-sa", email: "svc_dbt_acme_prod@service.egret.local", name: "svc_dbt_acme_prod", username: "svc_dbt_acme_prod", status: "active", serviceAccount: true, groups: [], roles: [], workspaces: [], standsFor: [], clearances: [] };
    if (path === "/api/control-plane/perm/people") {
      return json({ items: [{ kind: "user", key: "u-sa", label: "svc_dbt_acme_prod", detail: "service account", username: "svc_dbt_acme_prod", serviceAccount: true }], total: 1 });
    }
    if (path === "/api/control-plane/perm/people/users/u-sa") return json(SA);
    if (path === "/api/control-plane/principals") {
      const sa = url.searchParams.get("include_service_accounts") === "true";
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      const rows = [
        { kind: "user", name: "ana@example.com", label: "Ana Silva", username: "ana" },
        ...(sa ? [{ kind: "user", name: "svc_dbt_acme_prod@service.egret.local", label: "svc_dbt_acme_prod", username: "svc_dbt_acme_prod", service_account: true }] : []),
      ];
      return json(rows.filter((r) => `${r.label} ${r.username}`.toLowerCase().includes(q)));
    }
    if (path === "/api/control-plane/governance/catalogs") return json([{ id: "c1", name: "analytics" }]);
    if (path === `/api/ws/${WS}/dbt/projects/${PROJECT}/runs/run00001/artifacts/index.html`) {
      return route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: DOCS_SITE });
    }
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "application/json", body: r.text });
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
        await expect(link).toHaveAttribute("href", "/governance/people/users/by-name/svc_dbt_acme_prod?grant=build");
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
    await expect(page.getByText("Data access needs policy:update").locator("visible=true")).toBeVisible();
    await expect(page.getByRole("link", { name: /Grant access to/ })).toHaveCount(0);
  });

  for (const theme of ["light", "dark"] as const) {
    for (const vp of [
      { name: "1440", width: 1440, height: 900 },
      { name: "768", width: 768, height: 1024 },
    ]) {
      test(`Grant access opens on dbt / Build, ${theme} at ${vp.name}`, async ({ page }) => {
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await mockApi(page, new FakeDbtServer({ permissions: WS_PERMS }), ["policy:read", "policy:update"]);
        await page.goto("/governance/people/users/by-name/svc_dbt_acme_prod?grant=build");
        const dialog = page.getByRole("dialog");
        await expect(dialog.getByRole("checkbox", { name: "Create" })).toBeChecked();
        await expect(dialog.getByRole("checkbox", { name: "Build" })).toBeChecked();
        await expect(dialog.getByText("svc_dbt_acme_prod")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/grant-build-${theme}-${vp.name}.png` });
      });

      test(`the picker offers the service account, ${theme} at ${vp.name}`, async ({ page }) => {
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        await mockApi(page, new FakeDbtServer({ permissions: WS_PERMS }), ["policy:read", "policy:update"]);
        await page.goto("/governance/people/users/by-name/svc_dbt_acme_prod?grant=build");
        const dialog = page.getByRole("dialog");
        await dialog.getByRole("combobox", { name: "Include user search" }).fill("svc_dbt");
        await expect(page.getByRole("option", { name: /svc_dbt_acme_prod/ })).toBeVisible();
        await expect(page.getByRole("option", { name: /svc_dbt_acme_prod/ }).getByText("Service account")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/picker-service-account-${theme}-${vp.name}.png` });
      });

      test(`the docs site in a sandboxed frame, ${theme} at ${vp.name}`, async ({ page }) => {
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
        const server = new FakeDbtServer({ permissions: [...WS_PERMS, "dbt:run:read"] });
        server.artifactBodies = {
          "manifest.json": { nodes: { "model.shop.orders": { unique_id: "model.shop.orders", name: "orders", resource_type: "model", path: "orders.sql", description: "One row per order", columns: {} } }, sources: {}, macros: {} },
          "catalog.json": { nodes: {}, sources: {} },
        };
        server.runs.push({
          id: "run00001", job_id: "job1", environment_id: "env1", status: "success", git_sha: "0123456789abcdef0123456789abcdef01234567",
          triggered_by: { kind: "schedule", user: null }, queued_at: "2026-12-06T07:00:00Z", started_at: "2026-12-06T07:00:05Z",
          finished_at: "2026-12-06T07:03:10Z", error: null, overlap_skipped: false, steps: [],
          artifacts: [{ name: "manifest.json", size: 9 }, { name: "catalog.json", size: 9 }, { name: "index.html", size: 9 }],
        });
        await mockApi(page, server, []);
        await page.goto(`/explore/${WS}/dbt/${PROJECT}/runs/run00001/docs`);
        await page.getByRole("button", { name: "dbt docs site" }).click();
        const frame = page.locator('iframe[title="dbt docs site"]');
        await expect(frame).toHaveAttribute("sandbox", "allow-scripts");
        await expect(page.frameLocator('iframe[title="dbt docs site"]').getByText("dbt Docs · shop")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/docs-site-frame-${theme}-${vp.name}.png` });
      });
    }
  }
});
