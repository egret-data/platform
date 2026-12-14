import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";

/**
 * Legacy workflows (R1.5 PR8) in a real browser, against the IN-MEMORY MOCK of the API: the Pipelines
 * sidebar's secondary "Legacy workflows" entry, the Settings → Pipelines group, and the read-only flow list
 * (no New flow, a banner pointing to Pipelines). The workflow routes are a tiny hand-written stub (flow list
 * only): proves layout and navigation, nothing about the real engine. The authoring flows of the real stack
 * (`workflows-*.spec.ts`) are a different thing.
 * Opt-in: EGRET_E2E_DBT_MOCK=1 with Vite on :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_DBT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/legacy-workflows-shots";
const BASE_PERMS = ["dbt:read", "dbt:run:read", "dbt:manage", "pipeline:manage", "dbt:job:run", "workflow:read"];
const PERMS = [...BASE_PERMS, "workflow:manage", "workspace:manage_members"];

const ALICE = "11111111-1111-1111-1111-111111111111";
const flow = (namespace: string, flow_id: string, state: string) => ({
  id: `id-${namespace}-${flow_id}`,
  namespace,
  flow_id,
  state,
  created_by: ALICE,
  created_by_name: "Alice Nguyen",
  created_at: "2026-10-01T00:00:00Z",
  updated_at: "2026-10-02T00:00:00Z",
});
const FLOWS = [flow("sales", "daily-load", "live"), flow("sales", "refresh-cache", "live"), flow("ops", "nightly-cleanup", "disabled")];

async function mockApi(page: Page, server: FakeDbtServer, flows = FLOWS) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dbt", "sql_lab", "workflows"], permissions: server.permissions }]);
    }
    if (path === `/api/ws/${WS}/workflows/flows`) return json(flows);
    if (path.startsWith(`/api/ws/${WS}/workflows/`)) return json([]);
    if (path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "StarRocks dev", kind: "starrocks" }]);
    if (path.startsWith(`/api/ws/${WS}/dbt/`)) {
      const raw = req.postData();
      const r = server.handle(req.method(), path + url.search, raw ? JSON.parse(raw) : undefined);
      if (r.text !== undefined) return route.fulfill({ status: r.status, contentType: "text/event-stream", body: r.text });
      return r.body === undefined ? route.fulfill({ status: r.status }) : json(r.body, r.status);
    }
    return json({ error: "not mocked" }, 404);
  });
}

async function go(page: Page, path: string, theme: "light" | "dark" = "light", width = 1440, height = 900) {
  await page.clock.install({ time: new Date(RUNS_NOW) });
  await page.setViewportSize({ width, height });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(path);
}
const noHScroll = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
const ENGINE = `/explore/${WS}/settings/advanced/workflow-engine`;

test.describe("legacy workflows on the mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_DBT_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(60_000);
  mkdirSync(SHOTS, { recursive: true });

  for (const theme of ["light", "dark"] as const) {
    for (const width of [1440, 768]) {
      test(`sidebar entry → read-only flow list: ${theme} ${width}px`, async ({ page }) => {
        await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
        await go(page, `/pipelines/${WS}`, theme, width);
        const sidebar = page.getByTestId("app-sidebar");
        // Pipelines stays the main entry; Legacy workflows is a separate, last group.
        await expect(sidebar.getByRole("link", { name: "Pipelines", exact: true })).toHaveAttribute("href", `/pipelines/${WS}`);
        const legacy = sidebar.getByRole("link", { name: "Legacy workflows" });
        await expect(legacy).toHaveAttribute("href", `/pipelines/${WS}/legacy-workflows`);
        if (width >= 1024) await page.screenshot({ path: `${SHOTS}/legacy-sidebar-${theme}-${width}.png` });

        await legacy.click();
        await expect(page).toHaveURL(new RegExp(`${ENGINE}/flows$`));
        await expect(page.getByTestId("workflow-engine-banner")).toContainText("Legacy workflows are read-only");
        await expect(page.getByTestId("workflow-engine-banner").getByRole("link", { name: "Open Pipelines" })).toHaveAttribute("href", `/pipelines/${WS}`);
        await expect(page.getByRole("link", { name: "daily-load" })).toBeVisible();
        await expect(page.getByRole("link", { name: "New flow" })).toHaveCount(0);
        expect(await noHScroll(page)).toBe(true);
        await page.screenshot({ path: `${SHOTS}/legacy-flows-${theme}-${width}.png` });
      });
    }
  }

  test("an old create link lands on the list, and an empty workspace says to build pipelines", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }), []);
    await go(page, `${ENGINE}/flows/new`);
    await expect(page).toHaveURL(new RegExp(`${ENGINE}/flows$`));
    await expect(page.getByText("No legacy flows")).toBeVisible();
    await expect(page.getByRole("link", { name: "New flow" })).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/legacy-flows-empty-light-1440.png` });
  });

  test("Workspace settings lists it under Pipelines, next to Concurrency pools", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await go(page, `/explore/${WS}/settings/pools`);
    await expect(page.getByRole("link", { name: "Legacy workflows" }).first()).toHaveAttribute("href", ENGINE);
    await expect(page.getByRole("link", { name: "Concurrency pools" }).first()).toBeVisible();
    await expect(page.getByRole("link", { name: "Workflow engine" })).toHaveCount(0);
    await expect(page.getByText("Advanced", { exact: true })).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/legacy-settings-nav-light-1440.png` });
  });

  test("without workflow:manage there is no entry and the page is refused", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: BASE_PERMS }));
    await go(page, `/pipelines/${WS}`);
    await expect(page.getByTestId("app-sidebar").getByRole("link", { name: "Pipelines", exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: "Legacy workflows" })).toHaveCount(0);
    await page.goto(`${ENGINE}/flows`);
    await expect(page.getByText(/workflow:manage/)).toBeVisible();
  });
});
