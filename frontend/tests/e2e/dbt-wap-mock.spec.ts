import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { answerRollout } from "./dbtRolloutFront";

/**
 * dbt safe publish (WAP) in a real browser, against the IN-MEMORY MOCK of the API
 * (`FakeDbtServer`; the real routes are 501 stubs for now). Proves layout and the toggle -> 409 -> adopt flow;
 * proves nothing about the real backend. Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-wap-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-wap-shots";
const PERMS = ["dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read", "dbt:deploy", "dbt:policy:manage", "dbt:read", "dbt:manage", "dbt:develop", "dbt:cr:read", "dbt:cr:create", "dbt:ci:run", "dbt:ci:preview"];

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
      if (await answerRollout(route, server)) return;
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: path.endsWith("/log") ? "text/plain" : "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

const prod = (over: Record<string, unknown> = {}) => ({
  id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null,
  target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc" },
  job_count: 0, state: null, release_id: "rel1",
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
  ...over,
});
const rel = (n: number, over: Record<string, unknown> = {}) => ({
  id: `rel${n}`, number: n, label: `r${n}`, sha: String(n).repeat(40).slice(0, 40), created_at: "2026-12-05T08:00:00Z", created_by: null,
  dbt_version: "1.9.4", change_requests: [], running_in: [], source: "ci", ...over,
});

test.describe("dbt safe publish on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  function fresh(permissions = PERMS) {
    const server = new FakeDbtServer({ permissions });
    server.seedChangeRequests();
    server.environments.push(prod());
    server.releases.push(rel(2), rel(1, { running_in: [{ environment_id: "env1", name: "prod" }] }));
    return server;
  }
  const deployCalls = (s: FakeDbtServer) => s.calls.filter((c) => c.method === "POST" && c.path.endsWith("/environments/env1/deployments"));

  async function startDeploy(page: Page) {
    await page.getByRole("button", { name: /Deploy release/ }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("combobox", { name: "Environment" }).click();
    await page.getByRole("option", { name: "prod" }).click();
    await dialog.getByRole("combobox", { name: "Release" }).click();
    await page.getByRole("option", { name: /r2/ }).click();
    await dialog.getByRole("button", { name: "Deploy" }).click();
    return dialog;
  }

  test("toggle on, deploy hits 409, adopt confirms and resends", async ({ page }) => {
    const server = fresh();
    await mockApi(page, server);
    await go(page, `${PROJECT}?tab=environments`);
    await expect(page.getByTestId("wap-state-prod")).toHaveText("Off");
    await page.getByRole("switch", { name: /Safe publish .* for prod/ }).click();
    await expect(page.getByText("On, not adopted yet")).toBeVisible();
    await go(page, "deploy");
    const dialog = await startDeploy(page);
    await expect(dialog.getByText(/Switch prod to safe publish/)).toBeVisible();
    await expect(dialog.getByTestId("adopt-consequences")).toContainText("table does not exist");
    expect(deployCalls(server)).toHaveLength(1);
    await dialog.getByRole("button", { name: "Move the tables and deploy" }).click();
    await expect(page.getByText("Timeline")).toBeVisible();
    expect(deployCalls(server)).toHaveLength(2);
    expect(deployCalls(server)[1].body).toMatchObject({ confirm_adopt: true });
  });

  const dep = (over: Record<string, unknown>) => ({
    id: "dep1", environment_id: "env1", release_id: "rel2", from_release_id: "rel1", kind: "promote", status: "active", note: null,
    required_approvals: 0, updated_at: "2026-12-06T07:00:00Z", ...over,
  });
  const wapInfo = { schema_suffix: "__r2", schemas: ["marts__r2"], models_rebuilt: 3, models_reused: 1 };
  const tl = (extra: Record<string, unknown>) => ({ requested_at: "2026-12-06T07:00:00Z", approvals: [], ...extra });
  const STEPS = ["granting", "writing", "auditing", "publishing", "gc"];
  const stepStates = (page: Page) => Promise.all(STEPS.map((p) => page.getByTestId(`phase-${p}`).getAttribute("data-state")));
  function withDeployment(over: Record<string, unknown>) {
    const server = fresh();
    server.environments[0] = prod({ wap: { enabled: true, adopted: true } });
    server.deployments.push(dep(over));
    return server;
  }
  const OK = { status: "active", phase: "gc", wap: wapInfo, timeline: tl({ phases: [{ kind: "audit_passed", at: "2026-12-06T07:01:00Z" }, { kind: "gc_done", at: "2026-12-06T07:02:00Z" }] }) };
  const RED = {
    status: "failed", failed_phase: "auditing", wap: wapInfo,
    timeline: tl({ error: "audit_failed", phases: [{ kind: "audit_failed", at: "2026-12-06T07:01:00Z", detail: "unique_orders_id: 3 rows failed" }] }),
  };

  test("the pipeline engine switch saves with PATCH and reads back; no permission, no switch", async ({ page }) => {
    const server = fresh([...PERMS, "dbt:environment:manage"]);
    await mockApi(page, server);
    await go(page, `${PROJECT}?tab=environments`);
    const sw = page.getByRole("switch", { name: /Run scheduled pipelines step by step in prod/ });
    await expect(sw).toHaveAttribute("aria-checked", "false");
    await sw.click();
    await expect(page.getByText(/will run on Egret's pipeline engine within a few minutes/)).toBeVisible();
    await expect(sw).toHaveAttribute("aria-checked", "true");
    const patches = server.calls.filter((c) => c.method === "PATCH" && c.path.endsWith("/environments/env1"));
    expect(patches).toHaveLength(1);
    expect(patches[0].body).toEqual({ engine_runtime: true });
    await page.waitForTimeout(600);
    await page.screenshot({ path: `${SHOTS}/engine-runtime-switch.png` });
    const ro = fresh(PERMS);
    ro.environments[0] = { ...ro.environments[0], engine_runtime: true };
    await page.unroute(() => true).catch(() => undefined);
    await mockApi(page, ro);
    await go(page, `${PROJECT}?tab=environments`);
    await expect(page.getByTestId("engine-runtime-prod")).toContainText("Scheduled pipelines run on Egret's pipeline engine");
    await expect(page.getByRole("switch", { name: /step by step/ })).toHaveCount(0);
  });

  test("a deployment that went through shows all five steps done", async ({ page }) => {
    await mockApi(page, withDeployment(OK));
    await go(page, `deploy/${PROJECT}/deployments/dep1`);
    await expect(page.getByTestId("phase-stepper")).toBeVisible();
    expect(await stepStates(page)).toEqual(["done", "done", "done", "done", "done"]);
    await expect(page.getByTestId("phase-failed")).toHaveCount(0);
  });

  test("a failed audit is red at auditing and says readers still see the previous release", async ({ page }) => {
    await mockApi(page, withDeployment(RED));
    await go(page, `deploy/${PROJECT}/deployments/dep1`);
    expect(await stepStates(page)).toEqual(["done", "done", "failed", "pending", "pending"]);
    await expect(page.getByTestId("phase-failed")).toContainText("Audit failed: tests did not pass, readers still see the previous release.");
    await expect(page.getByTestId("phase-failed")).toContainText("unique_orders_id: 3 rows failed");
  });

  test("without dbt:policy:manage the state shows but there is no switch", async ({ page }) => {
    const server = fresh(PERMS.filter((p) => p !== "dbt:policy:manage"));
    await mockApi(page, server);
    await go(page, `${PROJECT}?tab=environments`);
    await expect(page.getByTestId("wap-state-prod")).toBeVisible();
    await expect(page.getByRole("switch")).toHaveCount(0);
  });

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 768]] as const) {
    test(`screenshots ${theme} ${width}`, async ({ page }) => {
      const server = fresh();
      server.environments[0] = prod({ wap: { enabled: true, adopted: false } });
      await mockApi(page, server);
      const tag = `${theme}-${width}`;
      await go(page, `${PROJECT}?tab=environments`, theme, width);
      await expect(page.getByTestId("wap-state-prod")).toHaveText("On, not adopted yet");
      // At 768 the table scrolls sideways; bring the new column into the frame before the shot.
      await page.getByRole("switch", { name: /Safe publish/ }).scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${SHOTS}/wap-toggle-${tag}.png` });
      await go(page, "deploy", theme, width);
      await startDeploy(page);
      await expect(page.getByTestId("adopt-consequences")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/wap-adopt-${tag}.png` });
      for (const [name, over] of [["ok", OK], ["audit-failed", RED]] as const) {
        const s2 = withDeployment(over);
        await mockApi(page, s2);
        await go(page, `deploy/${PROJECT}/deployments/dep1`, theme, width);
        await expect(page.getByTestId("phase-stepper")).toBeVisible();
        await page.screenshot({ path: `${SHOTS}/wap-steps-${name}-${tag}.png` });
      }
      await go(page, "changes/p1/12?tab=preview", theme, width);
      await expect(page.getByLabel("Rows")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/preview-rows-${tag}.png` });
    });
  }
});
