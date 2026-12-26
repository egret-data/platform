import { test, expect, type Page, type Route } from "@playwright/test";

/**
 * Issue #1316 (frontend/e2e), on an in-memory mock of the Sheets API, so it runs on Firefox and Chromium alike:
 *  1. the pivot value menu's "Summarize by" radios apply with Space and with Enter (ArrowUp only picks; the key applies);
 *  2. data-tab Refresh: a pivot whose drill answers 410 `viz_source_changed` shows the alert, and Refresh opens the
 *     source tab again (a new session) and re-runs the pivot on it. Before this only vitest covered that.
 * Opt-in: EGRET_E2E_SHEETS_S3_KEYS_MOCK=1 with Vite on EGRET_E2E_BASE_URL.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S3_KEYS_MOCK === "1";
const WS = "acme";
const WB = "wb1";
const SHEETS = `/api/v1/ws/${WS}/sheets`;
const AS_OF = "2026-12-23T07:45:00Z";

const COLUMNS = [
  { id: "region", title: "Region", type: "s", key: false },
  { id: "amount", title: "Amount", type: "n", key: false },
].map((c) => ({ ...c, masked: false, calc: false, formula: null, error: null }));

const DOC = {
  schema: 1, active_tab: "p1",
  tabs: [
    { key: "t1", name: "Orders", kind: "data", source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } },
    {
      key: "p1", name: "Revenue by region", kind: "pivot",
      viz: {
        source: { tab: "t1" }, viz_type: "pivot_table", filters: [],
        params: { version: 2, spec: { dimensions: ["region"], metrics: ["sum:amount"], rollup_groups: [["region"]] }, settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:amount"] } },
      },
    },
  ],
};

interface State { opens: number; runs: { session: string; metrics: string[] }[]; drills: number; unmocked: string[] }

async function mockApi(page: Page, st: State) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route: Route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    const method = req.method();
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: JSON.stringify(body) });
    const body = () => { try { return req.postDataJSON(); } catch { return undefined; } };

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z", features: ["sheets", "dashboards", "charts", "datasets"],
        permissions: ["sheet:read", "sheet:write", "sheet:manage", "dashboard:read", "chart:read", "dataset:read", "query:run"] }]);
    }
    if (path === `${SHEETS}/settings`) return json({ max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, viz_max_rows: 10000 });
    if (path === `${SHEETS}/${WB}` && method === "GET") {
      return json({ id: WB, name: "Revenue", folder_id: null, created_by: "u1", created_at: "2026-12-01T08:00:00Z", updated_at: AS_OF, version: 3, deleted_at: null, doc: DOC }, 200, { etag: '"3"' });
    }
    if (path === `${SHEETS}/functions`) return json([]); // the formula catalogue: not under test
    if (path === `${SHEETS}/${WB}/versions`) return json({ items: [] });
    if (path === `${SHEETS}/${WB}/comments`) return json({ code: "not_implemented" }, 501); // no comments on this server
    if (path === `${SHEETS}/${WB}/refresh`) return json({ mode: "on_open", schedule: null, enabled: true, owner_id: "u1", point_at: null, next_run_at: null, status: null, can_edit_schedule: true });
    if (path === `${SHEETS}/${WB}/dashboards`) return json({ items: [] });
    if (method === "POST" && path === `${SHEETS}/${WB}/tabs/t1/open`) {
      st.opens += 1;
      return json({ kind: "data", session: `sess-${st.opens}`, columns: COLUMNS, data_as_of: AS_OF, pinned: true });
    }
    if (method === "POST" && path === `${SHEETS}/${WB}/tabs/p1/viz/run`) {
      const b = body() as { session?: string; draft: { params: { spec: { metrics: string[] } } } | null };
      const metrics = b.draft?.params.spec.metrics ?? ["sum:amount"];
      st.runs.push({ session: b.session ?? "", metrics });
      return json({
        columns: [{ name: "region", type: "varchar" }, ...metrics.map((m) => ({ name: m, type: "double" })), { name: "__grp_0", type: "integer" }],
        rows: [["EMEA", ...metrics.map(() => 100), 0], ["AMER", ...metrics.map(() => 50), 0], [null, ...metrics.map(() => 150), 1]],
        truncated: false, warnings: [], masked_fields: [], data_as_of: AS_OF,
      });
    }
    if (method === "POST" && path === `${SHEETS}/${WB}/tabs/p1/viz/drill`) {
      st.drills += 1;
      return json({ error: "The data changed.", code: "viz_source_changed" }, 410);
    }
    // the live view and the comments (S5): a server without them answers 501, and the screen stays quiet
    if (method === "GET" && ["stream", "edit", "comments"].some((r) => path === `${SHEETS}/${WB}/${r}`)) return json({ error: "The live view is not built.", code: "not_built" }, 501);
    // an autosave of the edited pivot is accepted and ignored: this spec reads the runs, not the document
    if (path === `${SHEETS}/${WB}` && method === "PUT") return json({ id: WB, name: "Revenue", version: 4, doc: DOC }, 200, { etag: '"4"' });
    st.unmocked.push(`${method} ${path}`);
    return json([]);
  });
}

test.describe("Sheets S3 value-menu keys and data-tab Refresh, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S3_KEYS_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(180_000);
  test.use({ actionTimeout: 15_000 });

  async function open(page: Page) {
    const st: State = { opens: 0, runs: [], drills: 0, unmocked: [] };
    await mockApi(page, st);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${WB}`);
    await expect(page.getByTestId("pivot-result")).toBeVisible({ timeout: 120_000 });
    return st;
  }

  for (const key of ["Space", "Enter"] as const) {
    test(`value menu: ArrowUp picks an aggregate and ${key} applies it`, async ({ page }) => {
      const st = await open(page);
      const before = st.runs.length;
      await page.getByRole("button", { name: /^Options for Sum of Amount/ }).focus();
      await page.keyboard.press("Enter");
      const sum = page.getByRole("radio", { name: "Sum" });
      await expect(sum).toBeVisible();
      await sum.focus();
      await expect(sum).toBeFocused();
      await page.keyboard.press("ArrowUp");
      // picking alone applies nothing: no run yet
      expect(st.runs.length).toBe(before);
      await page.keyboard.press(key === "Space" ? " " : "Enter");
      await expect.poll(() => st.runs.length).toBeGreaterThan(before);
      expect(st.runs.at(-1)!.metrics.some((m) => m.startsWith("count_distinct:") || m.startsWith("max:") || m.startsWith("min:") || m.startsWith("avg:"))).toBe(true);
      await expect(page.getByRole("button", { name: /^Options for (?!Sum of Amount)\w.* of Amount/ })).toBeVisible();
      expect(st.unmocked).toEqual([]);
    });
  }

  test("data-tab Refresh: a 410 on drill shows the alert, Refresh opens the source again and re-runs the pivot on the new session", async ({ page }) => {
    const st = await open(page);
    const opened = st.opens; // the source is opened once or twice on load, depending on what mounts first
    expect(opened).toBeGreaterThan(0);
    const result = page.getByTestId("pivot-result");
    await result.getByText("100", { exact: true }).first().dblclick();
    const alert = page.getByRole("alert").filter({ hasText: "The data changed since this pivot was calculated." });
    await expect(alert).toBeVisible();
    expect(st.drills).toBe(1);
    const runsBefore = st.runs.length;
    await alert.getByRole("button", { name: "Refresh" }).click();
    await expect.poll(() => st.opens).toBe(opened + 1);
    await expect.poll(() => st.runs.at(-1)?.session).toBe(`sess-${opened + 1}`);
    expect(st.runs.length).toBeGreaterThan(runsBefore);
    await expect(alert).toBeHidden();
    expect(st.unmocked).toEqual([]);
  });
});
