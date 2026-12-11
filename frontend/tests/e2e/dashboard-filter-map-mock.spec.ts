import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * KI-062 in a real browser, on an in-memory mock of the dashboard API: while a filter is selected in
 * the editor, a single-number card and a gauge offer every column of their dataset, and a time-series
 * offers a column that is not one of its dimensions. Proves the UI, not the backend.
 * Opt-in: EGRET_E2E_FILTERMAP_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to
 * EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_FILTERMAP_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/ki062-shots";
const WS = "acme";
const DASH = "d1";

const col = (column_name: string, type_generic: string, ordinal: number) => ({
  column_name, data_type: type_generic === "numeric" ? "double" : type_generic === "temporal" ? "timestamp" : "varchar",
  type_generic, is_temporal: type_generic === "temporal", ordinal, expression: null, verbose_name: "", description: "",
  is_calculated: false, groupby: true, filterable: true, format: "", semantic_type: "",
});
const DATASET = {
  id: "ds1", name: "Orders", description: "", kind: "physical", created_by: null, updated_at: "2026-12-01T00:00:00Z",
  columns: [col("created_at", "temporal", 0), col("country", "string", 1), col("channel", "string", 2), col("amount", "numeric", 3)],
  metrics: [{ id: "m1", metric_name: "revenue", expression: "sum(amount)", data_type: "double", type_generic: "numeric", verbose_name: "", description: "", ordinal: 0, format: "", certified: false, certified_by: "", certification_details: "" }],
};
const spec = (o: object) => ({ metrics: [], dimensions: [], columns: [], filters: [], orderby: [], row_limit: 1000, rollup_groups: [], ...o });
const chart = (id: string, name: string, viz_type: string, s: object) => ({
  id, dataset_id: "ds1", name, description: "", viz_type, params: { version: 2, spec: spec(s), settings: {} },
  created_by: null, updated_at: "2026-12-01T00:00:00Z", folder_id: null,
});
const CHARTS = [
  chart("c1", "Revenue", "scalar", { metrics: ["revenue"] }),
  chart("c2", "Revenue vs target", "gauge", { metrics: ["revenue"] }),
  chart("c3", "Revenue by month", "line", { metrics: ["revenue"], dimensions: ["created_at"], temporal_units: { created_at: "month" } }),
];
const card = (id: string, chart_id: string, x: number, y: number, w: number, h: number) => ({
  id, chart_id, card_type: "chart", grid_col: x, grid_row: y, size_x: w, size_y: h, options: {}, tab_id: null,
});
const DASHBOARD = {
  id: DASH, name: "Sales performance", description: "", created_by: null, created_by_name: null, created_at: null,
  updated_by: null, updated_by_name: null, updated_at: "2026-12-01T00:00:00Z", width: "full", can_manage: true,
  parameters: [{ id: "p1", name: "Country", slug: "country", type: "category", operator: "is" }],
  tabs: [],
  cards: [card("k1", "c1", 0, 0, 6, 4), card("k2", "c2", 6, 0, 6, 4), card("k3", "c3", 0, 4, 12, 6)],
};

async function mockApi(page: Page, unmocked: string[]) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["dashboards", "charts", "datasets"], permissions: ["dashboard:read", "dashboard:manage", "chart:read", "dataset:read", "query:run"] }]);
    }
    if (path === `/api/ws/${WS}/dashboards/${DASH}`) return json(DASHBOARD);
    if (path === `/api/ws/${WS}/charts`) return json(CHARTS);
    if (path === `/api/ws/${WS}/datasets/ds1`) return json(DATASET);
    if (path === `/api/ws/${WS}/datasets`) return json([DATASET]);
    if (path.endsWith("/data") || path === `/api/ws/${WS}/charts/run`) {
      return json({ columns: [{ name: "revenue", type: "double" }], rows: [[3021243.38]] });
    }
    unmocked.push(`${req.method()} ${path}`);
    return json([]);
  });
}

test.describe("Dashboard filter mapping offers dataset columns (KI-062), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_FILTERMAP_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(240_000);
  mkdirSync(SHOTS, { recursive: true });

  test("KPI, gauge and time-series each list the dataset's columns for the selected filter", async ({ page }) => {
    const unmocked: string[] = [];
    await mockApi(page, unmocked);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((t) => localStorage.setItem("egret-theme", t), "light");
    await page.goto(`/explore/${WS}/dashboards/${DASH}`);
    await page.getByRole("button", { name: "Edit", exact: true }).click({ timeout: 200_000 });

    // Select the Country filter: its chip in the filter bar opens the filter's settings.
    await page.getByText("Country", { exact: true }).first().click();

    // No card says it has nothing to map.
    await expect(page.getByText("This card doesn't have any fields that can be mapped to this filter.")).toHaveCount(0);
    // Each of the three cards has a picker.
    await expect(page.getByText("Column to filter on")).toHaveCount(3);
    await page.screenshot({ path: `${SHOTS}/filter-map-all-cards.png` });

    // The KPI card has no dimensions; its picker lists the dataset's columns.
    const pickers = page.getByRole("combobox", { name: "column to filter on" });
    await pickers.first().click();
    for (const c of ["created_at", "country", "channel", "amount"]) {
      await expect(page.getByRole("option", { name: c })).toBeVisible();
    }
    await page.screenshot({ path: `${SHOTS}/filter-map-kpi-columns.png` });
    await page.getByRole("option", { name: "country" }).click();

    // The time-series groups by created_at only, yet offers country as well.
    await pickers.nth(2).click();
    await expect(page.getByRole("option", { name: "country" })).toBeVisible();
    await expect(page.getByRole("option", { name: "channel" })).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/filter-map-timeseries-columns.png` });
    console.log("unmocked:", unmocked.join(", "));
  });
});
