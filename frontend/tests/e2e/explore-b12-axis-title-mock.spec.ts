import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * Explore B12 (KI-387): a long column name and a unicode metric title on a bar chart in a real
 * browser, against an IN-MEMORY mock of the API. Opt-in: EGRET_E2E_B12_AXIS_MOCK=1 with Vite on
 * :5173. Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_B12_AXIS_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/explore-b12-shots";
const WS = "eng";
const LONG_COL = "a_very_long_column_name_without_spaces_that_will_overflow_every_table_header_and_card_edge".padEnd(102, "x");
const METRIC = "Tổng doanh thu đơn hàng tiếng việt có dấu (VND)";

const COLUMNS = [
  { name: LONG_COL, type: "varchar" },
  { name: METRIC, type: "double" },
];

const col = (name: string, type: string, i: number) => ({
  column_name: name, data_type: type, type_generic: type === "varchar" ? "string" : "numeric",
  is_temporal: false, ordinal: i, expression: null, verbose_name: "", description: "",
  is_calculated: false, groupby: true, filterable: true, format: "", semantic_type: "",
});

const DATASET = {
  id: "ds1", name: "QA unicode long columns", description: "", database_id: "db1",
  kind: "physical", catalog: "memory", schema: "default", table: "qa_unicode",
  sql: null, updated_at: "2026-12-20T10:00:00Z",
  columns: [col(LONG_COL, "varchar", 0), col(METRIC, "double", 1)], metrics: [],
  certified: false, certified_by: "", certification_details: "", deleted_at: null,
};

const CHART = {
  id: "c1", dataset_id: "ds1", name: "QA unicode long columns bar", description: "",
  viz_type: "bar",
  params: {
    version: 2,
    spec: {
      metrics: [METRIC], dimensions: [LONG_COL], columns: [], filters: [], orderby: [],
      row_limit: 1000, rollup_groups: [],
    },
    settings: { "cartesian.xAxis": LONG_COL, "cartesian.yMetrics": [METRIC] },
  },
  created_by: null, folder_id: null, updated_at: "2026-12-20T10:00:00Z", deleted_at: null, bookmarked: false,
};

const ROWS = [
  ["A very long cell value for the overflow check in the table card and preview grid", 1400000],
  ["Another value for the third row", 120000],
  ["Short value", 240000],
];

async function mockApi(page: Page) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const method = req.method();
    const json = (body: unknown, status = 200) =>
      route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "editor@egret.local", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ oidc_enabled: false });
    if (path === "/api/me/workspaces") {
      return json([{
        id: "w1", slug: WS, name: "Egret", status: "active", created_at: "2026-01-01T00:00:00Z",
        features: ["charts", "datasets"],
        permissions: ["dataset:read", "chart:read", "chart:manage", "dataset:manage", "query:run"],
      }]);
    }
    if (method === "GET" && path === `/api/ws/${WS}/databases`) return json([{ id: "db1", name: "trino-demo", engine: "trino" }]);
    if (method === "GET" && path.startsWith(`/api/ws/${WS}/folders/`)) return json([]);
    if (method === "GET" && path === `/api/ws/${WS}/datasets`) return json([{ ...DATASET, columns: undefined }]);
    if (method === "GET" && path === `/api/ws/${WS}/datasets/ds1`) return json(DATASET);
    if (method === "GET" && path === `/api/ws/${WS}/datasets/ds1/usage`) return json({ charts: [], dashboards: [] });
    if (method === "GET" && path === `/api/ws/${WS}/charts`) return json([CHART]);
    if (method === "GET" && path === `/api/ws/${WS}/charts/c1`) return json(CHART);
    if (method === "POST" && path === `/api/ws/${WS}/charts/run`) {
      return json({ columns: COLUMNS, rows: ROWS, max_rows: 10000 });
    }
    return json({ error: `not mocked: ${method} ${path}` }, 404);
  });
}

test.describe("Explore B12 axis titles (KI-387), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_B12_AXIS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(240_000);
  mkdirSync(SHOTS, { recursive: true });

  test("long column name and unicode metric truncate with an ellipsis, full names in the tooltip", async ({ page }) => {
    await mockApi(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(() => localStorage.setItem("egret-theme", "light"));
    await page.goto(`/explore/${WS}/charts/c1`);

    const chart = page.locator("[data-chart-card]").first();
    await expect(chart).toBeVisible({ timeout: 200_000 });
    await expect(page.locator("[data-chart-card] svg")).toBeVisible({ timeout: 200_000 });

    // Both drawn axis titles were cut: the ellipsis is in the SVG text, not overflowing the card.
    const texts = await chart.locator("svg text").allTextContents();
    const truncated = texts.filter((t) => t.endsWith("…"));
    expect(truncated.length).toBeGreaterThanOrEqual(2);
    expect(truncated.some((t) => LONG_COL.startsWith(t.slice(0, -1)))).toBe(true);
    expect(truncated.some((t) => METRIC.startsWith(t.slice(0, -1)))).toBe(true);

    // The drawn (truncated) titles sit inside the SVG box — nothing clips at the card edges.
    const overflow = await chart.locator("svg text").evaluateAll((els) => {
      const svg = els[0]?.ownerSVGElement;
      if (!svg) return [];
      const box = svg.getBoundingClientRect();
      return els.filter((el) => {
        if (!el.textContent || !el.textContent.endsWith("…")) return false;
        const b = el.getBoundingClientRect();
        return b.left < box.left - 0.5 || b.right > box.right + 0.5
          || b.top < box.top - 0.5 || b.bottom > box.bottom + 0.5;
      }).map((el) => el.textContent);
    });
    expect(overflow).toEqual([]);

    await page.screenshot({ path: `${SHOTS}/axis-title-unicode-1440-light.png` });

    // Hovering the rightmost bar surfaces the tooltip with the full axis titles.
    const bars = chart.locator("svg path[fill]:not([fill='none'])");
    const barBox = await bars.last().boundingBox();
    expect(barBox).not.toBeNull();
    await page.mouse.move(barBox!.x + barBox!.width / 2, barBox!.y + barBox!.height / 2);
    await expect(page.locator("body")).toContainText(`X axis: ${LONG_COL}`);
    await expect(page.locator("body")).toContainText(`Y axis: ${METRIC}`);
    await page.screenshot({ path: `${SHOTS}/axis-title-unicode-tooltip-1440-light.png` });
  });
});
