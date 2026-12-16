import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { FakeDbtServer, WS } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { RUNS_NOW } from "../../src/components/dbt/__tests__/fakeWorkspaceRuns";
import { legacyWorkflowsBase } from "../../src/lib/legacyWorkflowsRoutes";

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

const TRASHED = [{ ...flow("ops", "old-job", "disabled"), deleted_at: "2026-10-20T00:00:00Z", latest_version: 2 }];
const EXEC = "5e5e5e5e-0000-4000-8000-0000000000aa";
const EXECUTION = (state: string) => ({
  id: EXEC,
  flow_id: "id-sales-daily-load",
  namespace: "sales",
  flow_key: "daily-load",
  state,
  history: ["CREATED", "RUNNING", state],
  inputs: {},
  seq: 1,
  execution_trigger: null,
  effective_labels: [],
  attempt_number: 1,
  origin_offset_ms: 0,
  replayed_from_execution_id: null,
  parent_execution_id: null,
  trigger_execution_id: null,
  loop_index: null,
  loop_value: null,
  created_at: "2026-10-10T09:59:00.000001Z",
  started_at: "2026-10-10T10:00:00.000001Z",
  ended_at: state === "RUNNING" ? null : "2026-10-10T10:01:05.000001Z",
  updated_at: "2026-10-10T10:01:05.000001Z",
  source: "id: daily-load\nnamespace: sales\ntasks:\n  - id: extract\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n",
  runs: [],
  can_manage: true,
  worker_enabled: true,
  paused_by_hand: false,
  idle: state !== "RUNNING",
});

const FLOW_ID = "0a7c1d2e-0000-4000-8000-000000000001";
const FLOW_DETAIL = {
  id: FLOW_ID,
  folder_id: null,
  namespace: "sales",
  flow_id: "daily-load",
  source: "id: daily-load\nnamespace: sales\ntasks:\n  - id: extract\n    type: io.kestra.plugin.core.log.Log\n    message: Extracting\n",
  plan: {},
  state: "live",
  live_version_id: "v-1",
  created_by: null,
  created_by_name: "Alice Nguyen",
  latest_version: 1,
  created_at: "2026-10-01T00:00:00.000001Z",
  updated_at: "2026-10-10T09:47:08.618779Z",
  validation: { errors: [], warnings: [] },
  can_manage: true,
  worker_enabled: true,
};

async function mockApi(page: Page, server: FakeDbtServer, flows = FLOWS, executionState = "FAILED") {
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
    if (path === `/api/ws/${WS}/workflows/flows`) return json(url.searchParams.get("trashed") ? TRASHED : flows);
    if (path === `/api/ws/${WS}/workflows/flows/${FLOW_ID}`) return json(FLOW_DETAIL);
    if (path === `/api/ws/${WS}/workflows/flows/${FLOW_ID}/versions`) return json([]);
    if (path === `/api/ws/${WS}/workflows/flows/${FLOW_ID}/triggers`) return json({ triggers: [], banners: [] });
    if (path === `/api/ws/${WS}/workflows/schema`) return json({});
    if (path === `/api/ws/${WS}/workflows/executions/${EXEC}`) return json(EXECUTION(executionState));
    if (path === `/api/ws/${WS}/workflows/executions`) return json({ rows: [], total: 0, limit: 50, offset: 0 });
    if (path === `/api/ws/${WS}/workflows/executions/${EXEC}/graph`) {
      return json({ graph: { nodes: [{ uid: "start:flow", node: "start" }, { uid: "end:flow", node: "end" }], edges: [], clusters: [] }, states: {} });
    }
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
const ENGINE = legacyWorkflowsBase(WS);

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

  test("an ended execution: write actions are disabled with the read-only reason; the Trash cannot restore", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await go(page, `${ENGINE}/executions/${EXEC}/overview`);
    for (const name of ["Restart", "Replay", "Edit labels", "Delete"]) {
      await expect(page.getByRole("button", { name })).toBeDisabled();
    }
    await expect(page.getByText("Legacy workflows are read-only. Build new jobs as pipelines.").first()).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/legacy-execution-light-1440.png` });

    await go(page, `${ENGINE}/flows?view=trash`);
    const restore = page.getByRole("button", { name: "Restore ops.old-job" });
    await expect(restore).toBeDisabled();
    await expect(restore).toHaveAttribute("title", "Legacy workflows are read-only. Build new jobs as pipelines.");
    await expect(restore).toHaveAccessibleDescription("Legacy workflows are read-only. Build new jobs as pipelines.");
    await expect(restore).toHaveAttribute("aria-describedby", /.+/);
    await expect(page.getByRole("button", { name: "Delete ops.old-job permanently" })).toBeDisabled();
    await page.screenshot({ path: `${SHOTS}/legacy-trash-light-1440.png` });
  });

  test("a running execution keeps Kill, and the write actions stay closed", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }), FLOWS, "RUNNING");
    await go(page, `${ENGINE}/executions/${EXEC}/overview`);
    await expect(page.getByRole("button", { name: "Kill" })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Pause" })).toBeDisabled();
  });

  test("a flow's page is the read-only source: no Save, Run or Delete, tab Source", async ({ page }) => {
    await mockApi(page, new FakeDbtServer({ permissions: PERMS }));
    await go(page, `${ENGINE}/flows/${FLOW_ID}/edit`, "light", 1440, 1200);
    await expect(page.getByRole("tab", { name: "Source" })).toBeVisible();
    for (const name of ["Save", "Create version", "Run", "Delete"]) await expect(page.getByRole("button", { name, exact: true })).toHaveCount(0);
    await expect(page.getByText("Read only. Legacy workflows are no longer edited here")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/legacy-flow-source-light-1440.png` });
    await page.getByRole("tab", { name: "Revisions" }).click();
    await expect(page.getByText(/none are created/)).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/legacy-flow-revisions-light-1440.png` });
  });
});
