import type { Page } from "@playwright/test";

/** In-memory API for `charts-layout-mock.spec.ts`: one dashboard and one chart of each kind it measures. */
const WS = "acme";

const col = (column_name: string, type_generic: string, ordinal: number) => ({
  column_name, data_type: type_generic === "numeric" ? "double" : type_generic === "temporal" ? "timestamp" : "varchar",
  type_generic, is_temporal: type_generic === "temporal", ordinal, expression: null, verbose_name: "", description: "",
  is_calculated: false, groupby: true, filterable: true, format: "", semantic_type: "",
});
const metric = (metric_name: string, ordinal: number) => ({
  id: metric_name, metric_name, expression: `sum(${metric_name})`, data_type: "double", type_generic: "numeric",
  verbose_name: "", description: "", ordinal, format: "", certified: false, certified_by: "", certification_details: "",
});
const DATASET = {
  id: "ds1", name: "Orders", description: "", kind: "physical", database_id: "db1", catalog: "c", schema: "s", table: "orders", sql: null,
  created_by: null, updated_at: "2026-12-01T00:00:00Z", certified: false, certified_by: "", certification_details: "", deleted_at: null,
  columns: [col("orderdate", "temporal", 0), col("clerk", "string", 1), col("nation", "string", 2)],
  metrics: ["revenue", "avg_balance", "customers", "total_balance", "avg_discount"].map(metric),
};
const chart = (id: string, name: string, viz_type: string, spec: object, settings: object) => ({
  id, dataset_id: "ds1", name, description: "", viz_type,
  params: { version: 2, spec: { metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: 1000, rollup_groups: [], ...spec }, settings },
  created_by: null, updated_at: "2026-12-01T00:00:00Z", folder_id: null, deleted_at: null, bookmarked: false,
});
const CHARTS = [
  chart("row", "Top clerks", "row", { metrics: ["revenue"], dimensions: ["clerk"] }, { "cartesian.xAxis": "clerk", "cartesian.yMetrics": ["revenue"] }),
  chart("scatter", "Balance vs size", "scatter", { metrics: ["avg_balance", "customers", "total_balance"], dimensions: ["nation"] }, {
    "cartesian.xAxis": "nation", "cartesian.xMetric": "avg_balance", "cartesian.yMetrics": ["customers"], "cartesian.bubbleMetric": "total_balance",
  }),
  chart("gauge", "Average discount", "gauge", { metrics: ["avg_discount"], row_limit: 1 }, {
    "gauge.metric": "avg_discount",
    "gauge.segments": [{ min: 0, max: 0.03, color: "#ef4444", label: "Low" }, { min: 0.03, max: 0.07, color: "#f59e0b", label: "Target" }, { min: 0.07, max: 0.1, color: "#22c55e", label: "High" }],
  }),
  chart("scalar", "Total revenue", "scalar", { metrics: ["revenue"], row_limit: 1 }, {
    "scalar.metric": "revenue",
    "scalar.segments": [{ min: null, max: 2_000_000_000, color: "#ef4444", label: "Below plan" }, { min: 2_000_000_000, max: null, color: "#16a34a", label: "On plan" }],
  }),
];
const CLERKS = Array.from({ length: 10 }, (_, i) => [`Clerk#0000004${75 - i}`, 5_200_000 - i * 61_000]);
const RESULTS: Record<string, { columns: { name: string; type: string }[]; rows: unknown[][] }> = {
  row: { columns: [{ name: "clerk", type: "varchar" }, { name: "revenue", type: "double" }], rows: CLERKS },
  scatter: {
    columns: [{ name: "nation", type: "varchar" }, { name: "avg_balance", type: "double" }, { name: "customers", type: "bigint" }, { name: "total_balance", type: "double" }],
    rows: Array.from({ length: 12 }, (_, i) => [`Nation ${i}`, 3500 + i * 190, 36 + ((i * 7) % 38), 150_000 + i * 21_000]),
  },
  gauge: { columns: [{ name: "avg_discount", type: "double" }], rows: [[0.05]] },
  scalar: { columns: [{ name: "revenue", type: "double" }], rows: [[2_127_396_830]] },
};
const card = (id: string, chart_id: string, x: number, y: number, w: number, h: number) => ({
  id, chart_id, card_type: "chart", grid_col: x, grid_row: y, size_x: w, size_y: h, options: {}, tab_id: null,
});
const DASHBOARD = {
  id: "d1", name: "Sales performance", description: "", created_by: null, created_by_name: null, created_at: null,
  updated_by: null, updated_by_name: null, updated_at: "2026-12-01T00:00:00Z", width: "full", can_manage: true,
  parameters: [{ id: "p1", name: "Order date", slug: "order_date", type: "date", operator: "range", default: ["1995-01-01", "1996-12-31"] }],
  tabs: [], cards: [card("k1", "row", 0, 0, 6, 7), card("k2", "scatter", 6, 0, 12, 7)],
};

async function mockApi(page: Page, names?: string[]) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{
        id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z",
        features: ["dashboards", "charts", "datasets", "sql_lab", "alerts", "apps", "dbt", "data_api"],
        permissions: ["dashboard:read", "dashboard:manage", "chart:read", "chart:manage", "dataset:read", "query:run", "alert:read", "app:read", "dbt:read"],
      }]);
    }
    if (path === `/api/ws/${WS}/dashboards/d1`) return json(DASHBOARD);
    if (path === `/api/ws/${WS}/charts`) return json(CHARTS);
    if (path === `/api/ws/${WS}/datasets/ds1`) return json(DATASET);
    if (path === `/api/ws/${WS}/datasets`) return json([DATASET]);
    if (path === `/api/ws/${WS}/charts/run`) {
      const body = req.postData() ?? "";
      const hit = CHARTS.find((c) => (c.params.spec as { metrics: string[] }).metrics.every((m) => body.includes(`"${m}"`)) && (c.id !== "scalar" || !body.includes('"clerk"')));
      return json({ ...RESULTS[body.includes('"clerk"') ? "row" : (hit?.id ?? "row")], max_rows: 10000 });
    }
    const one = CHARTS.find((c) => path === `/api/ws/${WS}/charts/${c.id}`);
    if (one) return json(one);
    if (names !== undefined && /\/cards\/k1\/data$/.test(path)) return json({ ...RESULTS.row, rows: names.map((n, i) => [n, 5_200_000 - i * 900_000]) });
    const data = /\/cards\/(k\d)\/data$/.exec(path);
    if (data) return json(RESULTS[data[1] === "k1" ? "row" : "scatter"]);
    return json([]);
  });
}

/** `names`: the clerks of the row chart. */
export async function open(page: Page, path: string, theme: string, width: number, names?: string[]) {
  await mockApi(page, names);
  await page.setViewportSize({ width, height: 900 });
  await page.addInitScript((t) => localStorage.setItem("egret-theme", t), theme);
  await page.goto(`/explore/${WS}/${path}`);
}
