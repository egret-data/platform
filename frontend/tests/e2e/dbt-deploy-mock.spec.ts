import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, PROJECT, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { answerRollout } from "./dbtRolloutFront";

/**
 * The dbt Deploy pages in a real browser, against an IN-MEMORY MOCK of the API (the backend does not
 * exist yet): every `/api/**` request is answered by `FakeDbtServer`, the same fake the unit tests
 * use. It proves the layout, Monaco and the panes work together; it proves nothing about the real
 * backend. Opt-in, like the other specs here: EGRET_E2E_DBT_MOCK=1, with the Vite dev server up.
 * Screenshots go to EGRET_E2E_SHOTS (default /tmp/dbt-deploy-shots), never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/dbt-deploy-shots";

async function mockApi(page: Page, server: FakeDbtServer, platformPermissions: string[] = []) {
  // Only the API: Vite serves modules under /src/api/ too, which a "**/api/**" glob would swallow.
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
    if (path === `/api/ws/${WS}/databases`) return json(server.connections);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      if (await answerRollout(route, server)) return;
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}


const DEPLOYER = ["dbt:read", "dbt:environment:read", "dbt:release:read", "dbt:job:read", "dbt:run:read", "dbt:deploy"];
const ADA = { id: "aaaaaaaa-1111", display_name: "Ada Lovelace" };
const GRACE = { id: "bbbbbbbb-2222", display_name: "Grace Hopper" };

function seed(server: FakeDbtServer) {
  const minutes = (n: number) => new Date(Date.now() + n * 60_000 + 20_000).toISOString();
  server.environments.push({
    id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null,
    target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: { principal: "svc" },
    job_count: 0, state: null, release_id: "rel1",
    promotion_policy: { mode: "manual", source_env: null, required_approvals: 1, allow_self_approval: false, wait_minutes: 30, freeze_windows: [] },
  });
  for (const n of [2, 1]) {
    server.releases.push({ id: `rel${n}`, number: n, label: `r${n}`, sha: `${n}`.repeat(40), created_at: "2026-12-05T08:00:00Z", created_by: null, dbt_version: "1.9.4", change_requests: [], running_in: [], source: "ci" });
  }
  server.deployments.push(
    { id: "dep3", environment_id: "env1", release_id: "rel2", from_release_id: "rel1", kind: "promote", status: "approved", note: null, required_approvals: 1, updated_at: "2026-12-06T07:00:00Z", activates_at: minutes(23), requested_by: ADA, viewer_can: { approve: false, reject: false, cancel: true },
      timeline: { requested_at: "2026-12-06T07:00:00Z", requested_by: ADA.id, approvals: [{ user: GRACE.id, display_name: GRACE.display_name, decision: "approve", at: "2026-12-06T07:05:00Z" }] } },
    { id: "dep2", environment_id: "env1", release_id: "rel2", from_release_id: "rel1", kind: "promote", status: "cancelled", note: null, required_approvals: 1, updated_at: "2026-12-05T07:00:00Z", activates_at: null, requested_by: ADA, viewer_can: { approve: false, reject: false, cancel: false },
      timeline: { requested_at: "2026-12-05T06:00:00Z", requested_by: ADA.id, approvals: [], cancelled: { actor: GRACE, reason: "Cancelled by rollback to r1", at: "2026-12-05T07:00:00Z" } } },
  );
  server.inbox.push({ kind: "deployment_approval", title: "Deploy r2 to prod", status: "pending_approval", waiting_on: "you", updated_at: "2026-12-06T07:00:00Z", href: `/explore/${WS}/dbt/deploy/${PROJECT}/deployments/dep3` });
}

async function go(page: Page, path: string, theme: "light" | "dark", width = 1440) {
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/dbt/${path}`);
}

test.describe("dbt Deploy on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    test(`pages, ${theme}`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: DEPLOYER });
      seed(server);
      await mockApi(page, server);

      await go(page, "home", theme);
      await expect(page.getByText("Waiting for approval").first()).toBeVisible();
      await expect(page.getByText("pending_approval")).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/home-${theme}.png` });

      await go(page, "deploy", theme);
      await expect(page.getByText(/Activates at .* \(in 23 minutes\)/).first()).toBeVisible();
      await expect(page.getByRole("columnheader", { name: "Requested by" })).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/deploy-${theme}.png`, fullPage: true });

      await page.getByRole("button", { name: "Roll back prod" }).click();
      await expect(page.getByText(/1 waiting deployment will be cancelled and will not go\s+live/)).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/rollback-dialog-${theme}.png` });

      await go(page, `deploy/${PROJECT}/deployments/dep3`, theme);
      await expect(page.getByText(/Activates at .* \(in 23 minutes\)/).first()).toBeVisible();
      await expect(page.getByRole("button", { name: "Cancel deployment" })).toBeVisible();
      await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/deployment-detail-approved-${theme}.png`, fullPage: true });

      await go(page, `deploy/${PROJECT}/deployments/dep2`, theme);
      await expect(page.getByText(/Cancelled by Grace Hopper/).first()).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/deployment-detail-cancelled-${theme}.png`, fullPage: true });

      await go(page, "deploy", theme);
      await page.getByRole("button", { name: /Deploy release/ }).click();
      await expect(page.getByRole("dialog")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/create-release-${theme}.png` });
    });
  }

  test("Environments at 768px: Roll back is fully visible, nothing scrolls sideways", async ({ page }) => {
    const server = new FakeDbtServer({ permissions: DEPLOYER });
    seed(server);
    await mockApi(page, server);
    await go(page, "deploy", "light", 768);
    const roll = page.getByRole("button", { name: "Roll back prod" });
    await expect(roll).toBeVisible();
    const box = (await roll.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(768);
    // No ancestor of the button, nor the page, may be scrolled sideways to reveal it.
    const hidden = await roll.evaluate((el) => {
      for (let n: HTMLElement | null = el; n; n = n.parentElement) if (n.scrollWidth > n.clientWidth + 1 && getComputedStyle(n).overflowX !== "visible") return true;
      return document.documentElement.scrollWidth > window.innerWidth + 1;
    });
    expect(hidden).toBe(false);
    await page.screenshot({ path: `${SHOTS}/environments-768.png`, fullPage: true });
  });

  for (const [theme, width] of [["light", 1440], ["dark", 1440], ["light", 768]] as const) {
    test(`Environments tab ${theme} ${width}px: Runs as and Release columns, actions reachable`, async ({ page }) => {
      const server = new FakeDbtServer({ permissions: [...DEPLOYER, "dbt:environment:manage", "dbt:policy:manage"] });
      seed(server);
      await mockApi(page, server);
      await go(page, `${PROJECT}?tab=environments`, theme, width);
      // Wide: Runs as is a column. Narrow (under 1024px): it folds under the name, the Release column stays.
      if (width >= 1024) await expect(page.getByRole("columnheader", { name: "Runs as" })).toBeVisible();
      else await expect(page.getByTestId("env-details-prod")).toContainText("Runs as");
      await expect(page.getByRole("columnheader", { name: "Release" })).toBeVisible();
      const edit = page.getByRole("button", { name: "Edit prod", exact: true });
      await expect(edit).toBeVisible();
      const box = (await edit.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(width);
      await expect(page.getByRole("button", { name: "Who can deploy to prod" })).toBeVisible();
      // The page itself never scrolls sideways; the table scrolls inside its own frame.
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1)).toBe(true);
      await page.screenshot({ path: `${SHOTS}/environments-tab-${theme}-${width}.png`, fullPage: true });
    });
  }

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`Issues in a deployment, ${theme} ${width}px: both lists, no sideways scroll, passes axe`, async ({ page }) => {
        const server = new FakeDbtServer({ permissions: [...DEPLOYER, "dbt:plan:read"] });
        seed(server);
        const ref = (number: number, title: string, state = "open") => ({ number, key: `EG-${number}`, title, state, close_reason: state === "closed" ? "completed" : null, status: "todo" });
        server.deploymentIssues.dep3 = {
          status: 200,
          body: {
            state: "ready",
            same_release: false,
            brings: [ref(12, "Daily revenue by region", "closed"), ref(15, "Add the order channel to the orders mart", "closed"), ref(21, "Customers without a first order date are missing from the retention model after the last change of the join")],
            takes_back: [ref(9, "Round amounts to two decimals")],
            truncated: false,
          },
        };
        await mockApi(page, server);
        await go(page, `deploy/${PROJECT}/deployments/dep3`, theme, width);

        const section = page.getByRole("region", { name: "Issues in this deployment" });
        await expect(section.getByRole("list", { name: "Will deliver" }).getByRole("link")).toHaveCount(3);
        await expect(section.getByRole("list", { name: "Will take back" }).getByRole("link")).toHaveCount(1);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1)).toBe(true);
        expect(await section.evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
        await page.addScriptTag({ path: "node_modules/axe-core/axe.min.js" });
        type Axe = { run: (at: string) => Promise<{ violations: { id: string; nodes: { html: string }[] }[] }> };
        const found = await page.evaluate(async (id) => (await (window as unknown as { axe: Axe }).axe.run(`[aria-labelledby="${id}"]`)).violations.map((v) => `${v.id}: ${v.nodes[0]?.html.slice(0, 160)}`), await section.getAttribute("aria-labelledby"));
        expect(found).toEqual([]);
        await page.screenshot({ path: `${SHOTS}/deployment-issues-${theme}-${width}.png`, fullPage: true });
      });
    }
  }
});
