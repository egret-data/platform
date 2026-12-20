import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * Explore B9/B10 (KI-381 detail, KI-382/383/384/385/388) against an IN-MEMORY mock of the API.
 * Proves the rendered layout in a real browser (FE-TEST-2) at 390/768/1440 and captures the
 * screenshots the docs use. Opt-in: EGRET_E2E_EXPLORE_MOCK=1 with Vite on :5173.
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_EXPLORE_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/explore-b9b10-shots";
const WS = "eng";

const EDITOR_PERMS = ["dataset:read", "query:run", "chart:manage", "dataset:manage"];
const VIEWER_PERMS = ["dataset:read"];

const DATASET_COLUMNS = ["region", "orderstatus", "totalprice", "orderdate", "clerk"].map((column_name, i) => ({
  column_name, data_type: i === 3 ? "timestamp" : i === 2 ? "double" : "varchar",
  type_generic: i === 2 ? "numeric" : i === 3 ? "temporal" : "string",
  is_temporal: i === 3, ordinal: i, expression: null, verbose_name: "", description: "",
  is_calculated: false, groupby: true, filterable: true, format: "", semantic_type: "",
}));

const DATASET_DETAIL = {
  id: "ds1",
  name: "Orders with customers",
  description: "Order lines joined to customer records for revenue reporting.",
  database_id: "db1", kind: "physical", catalog: "memory", schema: "default", table: "orders",
  sql: null, updated_at: "2026-12-19T10:00:00Z", columns: DATASET_COLUMNS,
  metrics: [{
    id: "m1", metric_name: "total_revenue", expression: "SUM(totalprice)", data_type: "double",
    type_generic: "numeric", verbose_name: "Total revenue", description: "", ordinal: 0,
    format: "", certified: false, certified_by: "", certification_details: "",
  }],
  certified: false, certified_by: "", certification_details: "", deleted_at: null,
};

const DATASET_SUMMARY = {
  id: "ds1", name: "Orders with customers", description: DATASET_DETAIL.description,
  database_id: "db1", kind: "physical", catalog: "memory", schema: "default", table: "orders",
  column_count: 5, folder_id: null, updated_at: "2026-12-19T10:00:00Z", deleted_at: null,
  bookmarked: false, certified: false,
};

const CHART = {
  id: "c1", dataset_id: "ds1", name: "Revenue by region",
  description: "Quarterly revenue split by region.",
  viz_type: "bar",
  params: {
    version: 2,
    spec: {
      metrics: ["total_revenue"], dimensions: ["region"], columns: [], filters: [], orderby: [],
      row_limit: 1000, rollup_groups: [],
    },
    settings: { "cartesian.xAxis": "region", "cartesian.yMetrics": ["total_revenue"] },
  },
  created_by: null, folder_id: null, updated_at: "2026-12-19T10:00:00Z", deleted_at: null, bookmarked: false,
};

type MockState = { perms: string[]; catalogs403: boolean; query403: boolean };

async function mockApi(page: Page, state: MockState) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method();
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "editor@egret.local", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ oidc_enabled: false });
    if (path === "/api/me/workspaces") {
      return json([{
        id: "w1", slug: WS, name: "Egret", status: "active", created_at: "2026-01-01T00:00:00Z",
        features: ["charts", "datasets", "sql_lab"], permissions: state.perms,
      }]);
    }
    if (method === "GET" && path === `/api/ws/${WS}/databases`) {
      return json([{ id: "db1", name: "trino-demo", engine: "trino" }]);
    }
    if (method === "GET" && path.startsWith(`/api/ws/${WS}/folders/`)) return json([]);
    if (method === "GET" && path === `/api/ws/${WS}/alerts`) return json([]);
    if (method === "GET" && path === `/api/ws/${WS}/datasets`) return json([DATASET_SUMMARY]);
    if (method === "GET" && path === `/api/ws/${WS}/datasets/ds1`) return json(DATASET_DETAIL);
    if (method === "GET" && path === `/api/ws/${WS}/datasets/ds1/usage`) return json({ charts: [], dashboards: [] });
    if (method === "GET" && path === `/api/ws/${WS}/charts`) return json([CHART]);
    if (method === "GET" && path === `/api/ws/${WS}/charts/c1`) return json(CHART);
    if (method === "POST" && path === `/api/ws/${WS}/charts/run`) {
      return json({
        columns: [{ name: "region", type: "varchar" }, { name: "total_revenue", type: "double" }],
        rows: [["North", 128450.5], ["South", 96420.25], ["West", 74210.75], ["East", 53110.0]],
      });
    }
    if (method === "GET" && path === `/api/ws/${WS}/datasets/ds1/data`) {
      return json({
        columns: [{ name: "region", type: "varchar" }, { name: "total_revenue", type: "double" }],
        rows: [["North", 128450.5], ["South", 96420.25]],
      });
    }
    if (method === "GET" && path === `/api/ws/${WS}/sqllab/queries`) return json([]);
    if (method === "GET" && path.startsWith(`/api/ws/${WS}/sqllab/databases/`) && path.endsWith("/catalogs")) {
      if (state.catalogs403) return json({ error: "forbidden" }, 403);
      return json(["tpch"]);
    }
    if (method === "GET" && path === `/api/ws/${WS}/queries`) return json([]);
    if (method === "POST" && path === `/api/ws/${WS}/queries`) {
      if (state.query403) return json({ error: "forbidden" }, 403);
      return json({ id: "q1", status: "finished" }, 202);
    }
    if (method === "GET" && path === `/api/ws/${WS}/queries/q1`) {
      return json({
        id: "q1", database_id: "db1", status: "finished",
        columns: [{ name: "orderkey", type: "bigint" }, { name: "custkey", type: "bigint" },
          { name: "orderstatus", type: "varchar" }, { name: "totalprice", type: "double" },
          { name: "orderdate", type: "date" }, { name: "clerk", type: "varchar" }],
        preview: null, row_count: 10000, truncated: true, error: null,
      });
    }
    if (method === "GET" && path === `/api/ws/${WS}/queries/q1/results`) {
      const rows = Array.from({ length: 24 }, (_, i) => [i + 1, 100 + i, i % 2 ? "O" : "F", 1234.5 + i, "2026-12-01", "Clerk#001"]);
      return json({
        columns: [{ name: "orderkey", type: "bigint" }, { name: "custkey", type: "bigint" },
          { name: "orderstatus", type: "varchar" }, { name: "totalprice", type: "double" },
          { name: "orderdate", type: "date" }, { name: "clerk", type: "varchar" }],
        rows, page: 0, page_size: 1000, row_count: 10000, truncated: true,
      });
    }
    return json({ error: `not mocked: ${method} ${path}` }, 404);
  });
}

const sqlTabs = (autoRun: boolean) => JSON.stringify([{
  id: "t1", title: "Orders", sql: "SELECT * FROM tpch.sf1.orders", dbId: "db1", limit: 10000, autoRun,
}]);

async function go(page: Page, path: string, opts: { theme?: "light" | "dark"; width: number; height: number; sqlTabs?: boolean; sqlAutoRun?: boolean }) {
  await page.setViewportSize({ width: opts.width, height: opts.height });
  await page.addInitScript(({ theme, tabs }) => {
    localStorage.setItem("egret-theme", theme);
    if (tabs) {
      localStorage.setItem("sqllab:tabs:eng", tabs);
      localStorage.setItem("sqllab:active:eng", "t1");
    }
  }, { theme: opts.theme ?? "light", tabs: opts.sqlTabs ? sqlTabs(opts.sqlAutoRun ?? true) : "" });
  await page.goto(`/explore/${WS}/${path}`);
}

const noDocOverflow = (page: Page) =>
  page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);

const rect = async (locator: ReturnType<Page["locator"]>) => {
  const box = await locator.boundingBox();
  expect(box, "element has a box").not.toBeNull();
  return box!;
};

test.describe("Explore B9/B10 mock", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_EXPLORE_MOCK=1 (mock API, Vite dev server on :5173)");
  test.setTimeout(90_000);
  mkdirSync(SHOTS, { recursive: true });

  test("B10 layouts: dataset detail 390, datasets filter 390, chart editor 768, SQL Lab results 390, 1440 regression", async ({ page }) => {
    const state: MockState = { perms: EDITOR_PERMS, catalogs403: false, query403: false };
    await mockApi(page, state);

    // KI-382: dataset detail header at 390 px.
    await go(page, "datasets/ds1", { width: 390, height: 844 });
    await expect(page.getByRole("heading", { level: 1, name: "Orders with customers" })).toBeVisible();
    const dsTitle = await rect(page.getByRole("heading", { level: 1, name: "Orders with customers" }));
    expect(dsTitle.width).toBeGreaterThan(150);
    const createChart = await rect(page.getByRole("link", { name: /Create chart/ }));
    expect(createChart.x).toBeGreaterThanOrEqual(0);
    expect(createChart.x + createChart.width).toBeLessThanOrEqual(390);
    const intersects = (a: typeof dsTitle, b: typeof dsTitle) =>
      a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
    expect(intersects(dsTitle, createChart)).toBe(false);
    expect(await noDocOverflow(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/b10-dataset-detail-390-light.png` });

    // KI-388: datasets filter row at 390 px.
    await go(page, "datasets", { width: 390, height: 844 });
    const search = await rect(page.getByPlaceholder("Search datasets…"));
    expect(search.width).toBeGreaterThan(220);
    expect(await noDocOverflow(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/b10-datasets-390-light.png` });

    // KI-383: chart editor at 768 px — stacked, header actions in view, preview full width.
    await go(page, "charts/c1", { width: 768, height: 1024 });
    await expect(page.getByRole("textbox", { name: "Chart name" })).toHaveValue("Revenue by region");
    await expect(page.locator("[data-chart-card]")).toBeVisible();
    const panelWidth768 = await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find((b) => b.textContent?.includes("Change"));
      let el: HTMLElement | null = btn ?? null;
      while (el && !(el.className || "").includes("space-y-4")) el = el.parentElement;
      return el?.getBoundingClientRect().width ?? 0;
    });
    expect(panelWidth768).toBeGreaterThan(600);
    const update768 = await rect(page.getByRole("button", { name: "Update" }));
    const export768 = await rect(page.getByRole("button", { name: "Export chart" }));
    expect(update768.x + update768.width).toBeLessThanOrEqual(768);
    expect(export768.x + export768.width).toBeLessThanOrEqual(768);
    const card768 = await rect(page.locator("[data-chart-card]"));
    expect(card768.width).toBeGreaterThan(500);
    expect(await noDocOverflow(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/b10-chart-editor-768-light.png` });
    await page.locator("[data-chart-card]").scrollIntoViewIfNeeded();
    await page.screenshot({ path: `${SHOTS}/b10-chart-editor-768-preview-light.png` });
    await page.evaluate(() => localStorage.setItem("egret-theme", "dark"));
    await page.reload();
    await expect(page.getByRole("textbox", { name: "Chart name" })).toHaveValue("Revenue by region");
    await page.screenshot({ path: `${SHOTS}/b10-chart-editor-768-dark.png` });

    // KI-384: SQL Lab results toolbar at 390 px — Copy and Export reachable, badge legible.
    await go(page, "sql-lab", { width: 390, height: 844, sqlTabs: true });
    await expect(page.getByText("Results were limited to 10,000 rows.")).toBeVisible();
    await expect(page.getByRole("button", { name: /^Copy / })).toBeVisible();
    const copy390 = await rect(page.getByRole("button", { name: /^Copy / }));
    const exportBtn390 = await rect(page.getByRole("button", { name: /Export/ }));
    expect(copy390.x).toBeGreaterThanOrEqual(0);
    expect(copy390.x + copy390.width).toBeLessThanOrEqual(390);
    expect(exportBtn390.x + exportBtn390.width).toBeLessThanOrEqual(390);
    const badge390 = await rect(page.getByText("Results were limited to 10,000 rows."));
    expect(badge390.width).toBeGreaterThan(120);
    expect(badge390.height).toBeLessThan(60);
    expect(await noDocOverflow(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/b10-sqllab-390-light.png` });

    // No regression at 1440: chart editor stays two-column with a 400px panel.
    await go(page, "charts/c1", { width: 1440, height: 900 });
    await expect(page.getByRole("textbox", { name: "Chart name" })).toHaveValue("Revenue by region");
    await expect(page.locator("[data-chart-card]")).toBeVisible();
    const panelWidth1440 = await page.evaluate(() => {
      const btn = [...document.querySelectorAll("button")].find((b) => b.textContent?.includes("Change"));
      let el: HTMLElement | null = btn ?? null;
      while (el && !(el.className || "").includes("space-y-4")) el = el.parentElement;
      return el?.getBoundingClientRect().width ?? 0;
    });
    expect(panelWidth1440).toBeGreaterThanOrEqual(390);
    expect(panelWidth1440).toBeLessThanOrEqual(410);
    const card1440 = await rect(page.locator("[data-chart-card]"));
    expect(card1440.width).toBeGreaterThan(600);
    expect(await noDocOverflow(page)).toBe(true);
    await page.screenshot({ path: `${SHOTS}/b10-chart-editor-1440-light.png` });
  });

  test("B9/B10 viewer states: charts list, dataset detail, read-only chart editor and SQL Lab message", async ({ page }) => {
    const state: MockState = { perms: VIEWER_PERMS, catalogs403: true, query403: true };
    await mockApi(page, state);

    // KI-381: Charts list without + Chart for a Viewer.
    await go(page, "charts", { width: 1440, height: 900 });
    await expect(page.getByText("Revenue by region")).toBeVisible();
    await expect(page.getByRole("link", { name: "+ Chart" })).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/b9-viewer-charts-list-1440-light.png` });

    // KI-381: Dataset detail read-only for a Viewer.
    await go(page, "datasets/ds1", { width: 1440, height: 900 });
    await expect(page.getByRole("heading", { level: 1, name: "Orders with customers" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Edit" })).toHaveCount(0);
    await expect(page.getByText(/Read-only — you need the dataset:manage permission/)).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/b9-viewer-dataset-detail-1440-light.png` });

    // KI-381: Chart editor read-only view for a Viewer.
    await go(page, "charts/c1", { width: 1440, height: 900 });
    await expect(page.getByText(/Read-only — you need the chart:manage permission/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Update" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Export chart" })).toBeVisible();
    await expect(page.locator("[data-chart-card]")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/b9-viewer-chart-editor-1440-light.png` });

    // KI-385: SQL Lab Viewer sees the role-aware query:run message in Explorer and Results.
    await go(page, "sql-lab", { width: 1440, height: 900, sqlTabs: true, sqlAutoRun: false });
    const permissionText = "SQL Lab needs the query:run permission, which your workspace role does not have. Ask a workspace admin for the Editor role.";
    await expect(page.getByText(permissionText)).toHaveCount(1);
    await expect(page.getByText("Couldn’t load — no access or engine error.")).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/b9-viewer-sqllab-explorer-1440-light.png` });
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await expect(page.getByText("Query not started")).toBeVisible();
    await expect(page.getByText(permissionText)).toHaveCount(2);
    await expect(page.getByText("forbidden")).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/b9-viewer-sqllab-run-1440-light.png` });
  });
});
