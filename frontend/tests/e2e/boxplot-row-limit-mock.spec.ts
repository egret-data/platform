import { test, expect, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * KI-048 in a real browser, against an in-memory mock of the chart API: a saved box plot whose result is
 * as long as its Row limit says so in plain words; one that comes back shorter says nothing.
 * Proves the UI, not the backend. Opt-in: EGRET_E2E_BOXPLOT_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 * Screenshots go to EGRET_E2E_SHOTS, never into the repo.
 */
const ENABLED = process.env.EGRET_E2E_BOXPLOT_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/ki048-shots";
const WS = "acme";
const MODES = ["Air", "Rail", "Road", "Sea"];

async function mockApi(page: Page, rowLimit: number, returned: number) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (path === "/api/auth/me") return json({ user_id: "u1", email: "alice@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["charts", "datasets"], permissions: ["chart:read", "chart:manage", "dataset:read"] }]);
    }
    const col = (name: string, type: string, i: number) => ({
      column_name: name, data_type: type, type_generic: type === "varchar" ? "string" : "number", is_temporal: false, ordinal: i,
      expression: null, verbose_name: "", description: "", is_calculated: false, groupby: true, filterable: true, format: "", semantic_type: "",
    });
    const dataset = {
      id: "d1", name: "Order lines", description: "", database_id: "db1", kind: "physical", catalog: null, schema: "sales", table: "order_lines",
      sql: null, updated_at: "2026-12-01T09:00:00Z", columns: [col("ship_mode", "varchar", 0), col("line_price", "double", 1)], metrics: [],
      certified: false, certified_by: "", certification_details: "", deleted_at: null,
    };
    if (path === `/api/ws/${WS}/datasets/d1`) return json(dataset);
    if (path === `/api/ws/${WS}/datasets`) return json([{ ...dataset, columns: undefined }]);
    if (path === `/api/ws/${WS}/charts/c1`) {
      return json({
        id: "c1", dataset_id: "d1", name: "Line price spread by ship mode", description: "", viz_type: "boxplot",
        params: {
          spec: { metrics: [], dimensions: [], columns: ["ship_mode", "line_price"], filters: [], orderby: [], row_limit: rowLimit, rollup_groups: [] },
          boxplot: { category: "ship_mode", value: "line_price" },
        },
        created_by: null, folder_id: null, updated_at: "2026-12-01T09:00:00Z", deleted_at: null, bookmarked: false,
      });
    }
    if (path === `/api/ws/${WS}/charts/run` && req.method() === "POST") {
      const rows = Array.from({ length: returned }, (_, i) => [MODES[i % MODES.length], 10 + ((i * 7919) % 190) + (i % MODES.length) * 25]);
      return json({ columns: [{ name: "ship_mode", type: "varchar" }, { name: "line_price", type: "double" }], rows, max_rows: 10000 });
    }
    return json([]);
  });
}

test.describe("Box plot Row limit notice (KI-048), mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_BOXPLOT_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(240_000);
  mkdirSync(SHOTS, { recursive: true });

  test("a result as long as the Row limit warns; a shorter one does not", async ({ page }) => {
    await mockApi(page, 5000, 5000);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((t) => localStorage.setItem("egret-theme", t), "light");
    await page.goto(`/explore/${WS}/charts/c1`);
    const notice = page.locator("[data-boxplot-row-limit-notice]");
    await expect(notice).toBeVisible({ timeout: 200_000 });
    await expect(notice).toContainText("first 5,000 rows only");
    await expect(notice).toContainText("Raise the Row limit or filter");
    await expect(page.locator("[data-chart-card] svg, [data-chart-card] canvas").first()).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/boxplot-row-limit-warning.png` });
  });

  test("no notice when the query returned fewer rows than the Row limit", async ({ page }) => {
    await mockApi(page, 5000, 800);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((t) => localStorage.setItem("egret-theme", t), "light");
    await page.goto(`/explore/${WS}/charts/c1`);
    await expect(page.locator("[data-chart-card] svg, [data-chart-card] canvas").first()).toBeVisible({ timeout: 200_000 });
    await expect(page.locator("[data-boxplot-row-limit-notice]")).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/boxplot-under-row-limit.png` });
  });
});
