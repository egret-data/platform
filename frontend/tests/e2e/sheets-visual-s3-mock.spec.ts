import { test, expect, type Page, type Route } from "@playwright/test";
import { mkdirSync } from "node:fs";

/**
 * R5 Sheets S3 (pivot, chart, Save to dashboard, dashboard tile) in a real browser on an in-memory mock of the
 * Sheets and Dashboards APIs. It proves how the screens LOOK and that the keyboard paths work; the numbers come from
 * a deterministic sample table computed in this file, not from an engine (the real-stack proof is E1).
 * Opt-in: EGRET_E2E_SHEETS_S3_MOCK=1 with Vite on EGRET_E2E_BASE_URL. Screenshots go to EGRET_E2E_SHOTS, never the repo.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_S3_MOCK === "1";
const SHOTS = process.env.EGRET_E2E_SHOTS ?? "/tmp/sheets-s3-shots";
const WS = "acme";
const WB = "wb1";
const SHEETS = `/api/v1/ws/${WS}/sheets`;

// ---- sample data: 480 orders over 2026, four regions and one blank, deterministic ----
const REGIONS = ["EMEA", "AMER", "APAC", "LATAM", null] as const;
const ORDERS = (() => {
  let seed = 7;
  const next = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  return Array.from({ length: 480 }, (_, i) => {
    const month = 1 + (i % 12);
    const day = 1 + Math.floor(next() * 27);
    return {
      order_id: 1000 + i,
      region: REGIONS[Math.floor(next() * 5 * 0.999)],
      status: next() < 0.8 ? "paid" : "refunded",
      order_date: `2026-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`,
      amount: Math.round((50 + next() * 450) * 100) / 100,
    };
  });
})();
type Order = (typeof ORDERS)[number];
const COLUMNS = [
  { id: "order_id", title: "Order ID", type: "n", key: true },
  { id: "region", title: "Region", type: "s", key: false },
  { id: "status", title: "Status", type: "s", key: false },
  { id: "order_date", title: "Order date", type: "d", key: false },
  { id: "amount", title: "Amount", type: "n", key: false },
].map((c) => ({ ...c, masked: false, calc: false, formula: null, error: null }));

// ---- a miniature of the engine: GROUPING SETS over the request's spec ----
type Spec = {
  metrics?: string[]; dimensions?: string[]; temporal_units?: Record<string, string>; rollup_groups?: string[][];
};
function bucket(v: string, unit?: string): string {
  if (!unit || unit === "day") return v;
  if (unit === "month") return `${v.slice(0, 7)}-01`;
  if (unit === "year") return `${v.slice(0, 4)}-01-01`;
  if (unit === "quarter") return `${v.slice(0, 4)}-${String(Math.floor((Number(v.slice(5, 7)) - 1) / 3) * 3 + 1).padStart(2, "0")}-01`;
  return v;
}
function agg(metric: string, rows: Order[]): number {
  const [fn, col] = [metric.slice(0, metric.indexOf(":")), metric.slice(metric.indexOf(":") + 1)];
  const vals = col === "*" ? rows.map(() => 1) : rows.map((r) => Number((r as Record<string, unknown>)[col]));
  if (fn === "count") return rows.length;
  if (fn === "count_distinct") return new Set(rows.map((r) => (r as Record<string, unknown>)[col])).size;
  if (vals.length === 0) return 0;
  if (fn === "sum") return Math.round(vals.reduce((a, b) => a + b, 0) * 100) / 100;
  if (fn === "avg") return Math.round((vals.reduce((a, b) => a + b, 0) / vals.length) * 100) / 100;
  return fn === "min" ? Math.min(...vals) : Math.max(...vals);
}
function runViz(draft: { source: Record<string, unknown>; viz_type: string; params: { spec?: Spec }; filters?: { column: string; op: string; values?: string[] }[] }) {
  const spec = draft.params.spec ?? {};
  let rows = ORDERS;
  for (const f of draft.filters ?? []) {
    if (f.op === "eq") rows = rows.filter((r) => String((r as Record<string, unknown>)[f.column]) === f.values?.[0]);
  }
  const dims = spec.dimensions ?? [];
  const metrics = spec.metrics ?? [];
  const units = spec.temporal_units ?? {};
  const keyOf = (r: Order, d: string) => {
    const v = (r as Record<string, unknown>)[d];
    return v === null ? null : d === "order_date" ? bucket(String(v), units[d]) : (v as string | number);
  };
  const isPivot = draft.viz_type === "pivot_table";
  const groups = spec.rollup_groups ?? [];
  // Grouping sets: every dim, then each rollup group dropped on its own and together (rows only, columns only, grand).
  const sets: boolean[][] = [dims.map(() => true)];
  if (isPivot && groups.length > 0) {
    const masks = groups.length === 2 ? [[true, false], [false, true], [false, false]] : [[false]];
    for (const m of masks) {
      sets.push(dims.map((d) => groups.some((g, gi) => g.includes(d) && m[gi]) || !groups.some((g) => g.includes(d))));
    }
  }
  const out: unknown[][] = [];
  for (const keep of sets) {
    const bucketed = new Map<string, Order[]>();
    for (const r of rows) {
      const k = JSON.stringify(dims.map((d, i) => (keep[i] ? keyOf(r, d) : "∅")));
      (bucketed.get(k) ?? bucketed.set(k, []).get(k)!).push(r);
    }
    for (const [k, rs] of bucketed) {
      const key = JSON.parse(k) as unknown[];
      const row: unknown[] = dims.map((_, i) => (keep[i] ? key[i] : null));
      for (const m of metrics) row.push(agg(m, rs));
      if (isPivot) dims.forEach((_, i) => row.push(keep[i] ? 0 : 1));
      out.push(row);
    }
  }
  const sortKey = (v: unknown) => (v === null ? "\uffff" : String(v));
  if (!isPivot) out.sort((a, b) => sortKey(a[0]).localeCompare(sortKey(b[0])));
  const columns = [
    ...dims.map((d) => ({ name: d, type: d === "order_date" ? "date" : "varchar" })),
    ...metrics.map((m) => ({ name: m, type: "double" })),
    ...(isPivot ? dims.map((_, i) => ({ name: `__grp_${i}`, type: "integer" })) : []),
  ];
  return { columns, rows: out, truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T07:45:00Z" };
}

// ---- mock server state ----
interface Doc { schema: number; active_tab: string; tabs: Record<string, unknown>[] }
function newState() {
  const doc: Doc = {
    schema: 1, active_tab: "t1",
    tabs: [
      { key: "t1", name: "Orders", kind: "data", source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } },
      { key: "s1", name: "Plan", kind: "sheet", content: "c1" },
    ],
  };
  return {
    rev: 3, version: 3, name: "Revenue 2026", doc,
    runs: [] as unknown[], unmocked: [] as string[], cards: [] as unknown[],
  };
}
type State = ReturnType<typeof newState>;

const PLAN_CELLS = [
  ["Month", "Plan", "Actual"], ["Jan", 40000, 41250], ["Feb", 42000, 40100], ["Mar", 45000, 47900], ["Apr", 47000, 46200], ["May", 50000, 52800], ["Jun", 52000, 51100],
].flatMap((row, r) => row.map((v, c) => ({
  r, c, i: String(v), f: null, s: 0, v: typeof v === "number" ? { t: "n", v: String(v) } : { t: "s", v },
})));

async function mockApi(page: Page, st: State) {
  await page.route((u) => u.pathname.startsWith("/api/"), async (route: Route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method();
    const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
      route.fulfill({ status, contentType: "application/json", headers, body: JSON.stringify(body) });
    const body = () => { try { return req.postDataJSON(); } catch { return undefined; } };
    const wbBody = () => ({
      id: WB, name: st.name, folder_id: null, created_by: "u1", created_at: "2026-12-01T08:00:00Z",
      updated_at: "2026-12-23T08:00:00Z", version: st.version, deleted_at: null, doc: st.doc,
    });

    if (path === "/api/auth/me") return json({ user_id: "u1", email: "ada@example.com", platform_roles: [], permissions: [] });
    if (path === "/api/auth/config") return json({ local_login: true, oidc: false });
    if (path === "/api/me/workspaces") {
      return json([{ id: "w1", slug: WS, name: "Acme", status: "active", created_at: "2026-01-01T00:00:00Z",
        features: ["sheets", "dashboards", "charts", "datasets"],
        permissions: ["sheet:read", "sheet:write", "sheet:manage", "dashboard:read", "dashboard:manage", "chart:read", "dataset:read", "query:run"] }]);
    }
    if (path === `${SHEETS}/settings`) return json({ max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, viz_max_rows: 10000 });
    if (path === `${SHEETS}/${WB}` && method === "GET") return json(wbBody(), 200, { etag: `"${st.rev}"` });
    if (path === `${SHEETS}/${WB}` && method === "PUT") {
      const b = body() as { name?: string; doc: Doc };
      st.doc = b.doc; if (b.name) st.name = b.name; st.rev += 1; st.version += 1;
      return json(wbBody(), 200, { etag: `"${st.rev}"` });
    }
    if (path === `${SHEETS}/${WB}/versions`) return json({ items: [] });
    if (path === `${SHEETS}/${WB}/dashboards`) {
      return json({ items: st.cards.length > 0 ? [{ dashboard_id: "d1", name: "Sales overview", tab_keys: [(st.cards[0] as { tab: string }).tab] }] : [] });
    }
    const tab = path.startsWith(`${SHEETS}/${WB}/tabs/`) ? path.slice(`${SHEETS}/${WB}/tabs/`.length).split("/") : null;
    if (tab && method === "POST") {
      const [key, op] = tab;
      const found = st.doc.tabs.find((t) => t.key === key);
      if (op === "open") {
        if (found?.kind === "sheet") {
          return json({ kind: "sheet", session: `ss-${key}`, columns: [], data_as_of: "2026-12-23T07:45:00Z", pinned: false,
            sheet: { rows: 100, cols: 26, cells: PLAN_CELLS, styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] } });
        }
        return json({ kind: "data", session: `s-${key}-${st.runs.length}`, columns: COLUMNS, data_as_of: "2026-12-23T07:45:00Z", pinned: true });
      }
      if (op === "window") {
        const r = body() as { offset: number; limit: number };
        const rows = ORDERS.slice(r.offset, r.offset + r.limit).map((o) => [
          { t: "n", v: String(o.order_id) }, o.region === null ? { t: "null" } : { t: "s", v: o.region }, { t: "s", v: o.status },
          { t: "d", v: o.order_date }, { t: "n", v: o.amount.toFixed(2) },
        ]);
        return json({ offset: r.offset, rows, total: ORDERS.length, total_exact: true, session: null, data_as_of: "2026-12-23T07:45:00Z" });
      }
    }
    if (method === "POST" && path.startsWith(`${SHEETS}/${WB}/tabs/`) && path.endsWith("/viz/run")) {
      const b = body() as { draft: Parameters<typeof runViz>[0] | null };
      const key = path.split("/").slice(-3, -2)[0];
      const saved = (st.doc.tabs.find((t) => t.key === key) as { viz?: Parameters<typeof runViz>[0] } | undefined)?.viz;
      const viz = b.draft ?? saved!;
      st.runs.push(viz);
      const source = viz.source as { range?: unknown };
      if (source.range) {
        const spec = (viz as unknown as { params: { spec?: { dimensions?: string[]; metrics?: string[] } } }).params.spec ?? {};
        const dims = spec.dimensions ?? [];
        const metrics = spec.metrics ?? [];
        if (dims.length === 0 && metrics.length === 0) {
          // An empty spec: the range's own columns, which is what the editor lists as fields.
          return json({
            columns: [{ name: "Month", type: "varchar" }, { name: "Plan", type: "double" }, { name: "Actual", type: "double" }],
            rows: [], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T07:45:00Z",
          });
        }
        const months = PLAN_CELLS.filter((c) => c.r > 0 && c.c === 0);
        const cell = (r: number, c: number) => Number(PLAN_CELLS.find((x) => x.r === r && x.c === c)!.v.v);
        const colOf = (m: string) => (m.endsWith(":Actual") ? 2 : 1);
        return json({
          columns: [...dims.map((d) => ({ name: d, type: "varchar" })), ...metrics.map((m) => ({ name: m, type: "double" }))],
          rows: months.map((c) => [...dims.map(() => c.v.v), ...metrics.map((m) => cell(c.r, colOf(m)))]),
          truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-23T07:45:00Z",
        });
      }
      return json(runViz(viz));
    }
    if (method === "POST" && path.endsWith("/viz/drill")) {
      return json({ tab: { key: "drill1", name: "Orders (drill)", kind: "data", source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" } } });
    }
    // dashboards
    if (path === `/api/ws/${WS}/dashboards` && method === "GET") {
      return json([
        { id: "d1", name: "Sales overview", description: "", created_by: "u1", folder_id: null, card_count: 3, updated_at: "2026-12-20T00:00:00Z", bookmarked: false, certified: false, can_manage: true },
        { id: "d2", name: "Finance weekly", description: "", created_by: "u2", folder_id: null, card_count: 5, updated_at: "2026-12-18T00:00:00Z", bookmarked: false, certified: true, can_manage: true },
        { id: "d3", name: "Board pack (read only)", description: "", created_by: "u3", folder_id: null, card_count: 9, updated_at: "2026-12-10T00:00:00Z", bookmarked: false, certified: false, can_manage: false },
      ]);
    }
    if (path === `/api/ws/${WS}/dashboards/d1/cards/sheet-chart` && method === "POST") {
      const b = body() as { tab_key: string };
      st.cards.push({ tab: b.tab_key });
      return json({ id: "k9", chart_id: null, card_type: "sheet_chart", grid_col: 0, grid_row: 8, size_x: 6, size_y: 5, options: { workbook_id: WB, tab_key: b.tab_key }, tab_id: null }, 201);
    }
    const dash = {
      id: "d1", name: "Sales overview", description: "", created_by: "u1", created_by_name: "Ada Lovelace", created_at: "2026-12-01T00:00:00Z",
      updated_by: null, updated_by_name: null, updated_at: "2026-12-23T00:00:00Z", width: "full", can_manage: true, parameters: [], tabs: [],
      cards: [{ id: "k9", chart_id: null, card_type: "sheet_chart", grid_col: 0, grid_row: 0, size_x: 7, size_y: 6, options: { workbook_id: WB, tab_key: (st.doc.tabs.find((t) => t.kind === "chart")?.key as string) ?? "c1" }, tab_id: null }],
    };
    if (path === `/api/ws/${WS}/dashboards/d1` && method === "GET") return json(dash);
    if (path === `/api/ws/${WS}/dashboards/d1/cards/k9/data` && method === "POST") {
      const chartTab = (st.doc.tabs.find((t) => t.kind === "chart") ?? st.doc.tabs.find((t) => t.key === "c1")) as { name: string; viz: Parameters<typeof runViz>[0] };
      const r = runViz(chartTab.viz);
      return json({ ...r, sheet_chart: { workbook_id: WB, workbook_name: st.name, tab_name: chartTab.name, viz_type: chartTab.viz.viz_type, params: chartTab.viz.params } });
    }
    st.unmocked.push(`${method} ${path}`);
    return json([]);
  });
}

async function theme(page: Page, t: "light" | "dark") {
  await page.addInitScript((v) => localStorage.setItem("egret-theme", v), t);
}

test.describe("Sheets S3 visuals, mock API", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_S3_MOCK=1 (mock API, Vite dev server)");
  test.setTimeout(300_000);
  test.use({ actionTimeout: 15_000 });
  mkdirSync(SHOTS, { recursive: true });

  for (const mode of ["light", "dark"] as const) {
    for (const zoom of [1, 1.25] as const) {
      test(`${mode} ${zoom * 100}%`, async ({ browser }) => {
        const tag = `${mode}-${zoom * 100}`;
        const context = await browser.newContext({ viewport: { width: Math.round(1440 / zoom), height: Math.round(1150 / zoom) }, deviceScaleFactor: zoom });
        const page = await context.newPage();
        const st = newState();
        await mockApi(page, st);
        await theme(page, mode);
        await page.goto(`/explore/${WS}/sheets/${WB}`);
        await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 120_000 });

        // 1. A pivot from the toolbar: Region in Columns, Order date (by month) in Rows, Amount as a share of the total.
        await page.getByRole("menuitem", { name: "Insert" }).click();
        await page.getByRole("menuitem", { name: "Pivot table" }).click();
        await expect(page.getByTestId("pivot-pane")).toBeVisible();
        const addTo = async (field: string, zone: string) => {
          await page.getByRole("button", { name: `Field menu for ${field}` }).click();
          await page.getByRole("menuitem", { name: `Add to ${zone}` }).click();
        };
        await addTo("Order date", "Rows");
        await addTo("Region", "Columns");
        await addTo("Amount", "Values");
        await expect(page.getByTestId("pivot-result")).toBeVisible();
        await page.getByRole("button", { name: /Options for Sum of Amount/ }).click();
        await page.screenshot({ path: `${SHOTS}/pivot-value-menu-${tag}.png` });
        await page.getByRole("combobox", { name: /Show .* as/ }).click();
        await page.screenshot({ path: `${SHOTS}/pivot-value-menu-open-${tag}.png` });
        await page.getByRole("option", { name: "% of grand total" }).click();
        await page.keyboard.press("Escape");
        await page.keyboard.press("Escape");
        await expect(page.getByTestId("pivot-result")).toContainText("%");
        // No header cell is cut off ("Tota", "Sum of Amoun"): each th shows its whole text.
        const clipped = await page.getByTestId("pivot-result").locator("th").evaluateAll(ths =>
          ths.filter(t => t.scrollWidth > t.clientWidth + 1).map(t => `${t.textContent}: ${t.scrollWidth}>${t.clientWidth}`));
        expect(clipped).toEqual([]);
        // At 1440 px a six-column pivot fits its box: the last column ("Total") is not left half-hidden behind a scroll.
        if (zoom === 1) {
          // The editor sits in the side panel and takes 320 px of the width: close it so the result has the whole box,
          // then bring it back for the steps below.
          await page.getByRole("complementary", { name: "Pivot table" }).getByRole("button", { name: "Close panel" }).click();
          const overflow = await page.getByTestId("pivot-result").evaluate(el =>
            [el, ...el.querySelectorAll("div")].filter(d => d.scrollWidth > d.clientWidth + 1).map(d => `${d.scrollWidth}>${d.clientWidth}`));
          expect(overflow).toEqual([]);
          await page.getByRole("menuitem", { name: "View" }).click();
          await page.getByRole("menuitemcheckbox", { name: "Pivot or chart editor" }).click();
        }
        await page.screenshot({ path: `${SHOTS}/pivot-${tag}.png` });

        // 2. The Totals popover.
        await page.getByRole("button", { name: "Totals" }).click();
        await page.screenshot({ path: `${SHOTS}/pivot-totals-${tag}.png` });
        await page.keyboard.press("Escape");

        // 3. A drag in progress: Status from the field list towards Columns.
        const handle = page.getByRole("button", { name: /Drag Status/ }).first();
        const target = page.getByText("Drop a field here", { exact: false }).first();
        if (await handle.count()) {
          const hb = await handle.boundingBox();
          const tb = await target.boundingBox();
          if (hb && tb) {
            await page.mouse.move(hb.x + hb.width / 2, hb.y + hb.height / 2);
            await page.mouse.down();
            await page.mouse.move(hb.x + 30, hb.y + 10, { steps: 5 });
            await page.mouse.move(tb.x + 20, tb.y + 5, { steps: 10 });
            await page.screenshot({ path: `${SHOTS}/pivot-drag-${tag}.png` });
            await page.mouse.up();
          }
        }

        // 4. A chart on the pivot.
        await page.getByRole("menuitem", { name: "Insert" }).click();
        await page.getByRole("menuitem", { name: "Chart" }).click();
        await page.getByRole("combobox").filter({ hasText: "Pick a dimension" }).first().click();
        await page.getByRole("option").first().click();
        await page.getByText("Add y-axis…").click();
        await page.getByText("Sum of Amount", { exact: true }).click();
        await page.keyboard.press("Escape");
        // Wait for the run to finish (the pane shows a skeleton while it runs, or "Waiting for the workbook to save…" until the tab is saved).
        await expect(page.getByTestId("chart-preview")).toHaveAttribute("data-running", "false", { timeout: 30_000 });
        await expect(page.getByText("Waiting for the workbook to save…")).toHaveCount(0);
        await page.waitForTimeout(1000);
        await page.screenshot({ path: `${SHOTS}/chart-pivot-${tag}.png` });

        // 5. Save to dashboard.
        await page.getByRole("button", { name: "Save to dashboard" }).click();
        await page.waitForTimeout(500);
        await page.screenshot({ path: `${SHOTS}/save-to-dashboard-${tag}.png` });
        await page.keyboard.press("Escape");

        // 6. A range chart on the Plan sheet.
        await page.getByRole("tab", { name: "Plan" }).click();
        await page.waitForTimeout(800);
        await page.screenshot({ path: `${SHOTS}/plan-sheet-${tag}.png` });
        // Focus the grid on any cell, walk to A1 and extend to C7 with the keyboard (no pixel maths, so it holds at any zoom).
        await page.mouse.click(700, 500);
        await page.keyboard.press("Control+Home");
        for (let i = 0; i < 6; i++) await page.keyboard.press("Shift+ArrowDown");
        for (let i = 0; i < 2; i++) await page.keyboard.press("Shift+ArrowRight");
        await page.getByRole("menuitem", { name: "Insert" }).click();
        await page.getByRole("menuitem", { name: "Chart" }).click();
        await page.waitForTimeout(800);
        await page.getByRole("combobox").filter({ hasText: "Pick a dimension" }).first().click();
        await page.getByRole("option", { name: "Month" }).click();
        await page.getByText("Add y-axis…").click();
        await page.getByText("Sum of Plan", { exact: true }).click();
        await page.keyboard.press("Escape");
        await page.getByText("Add y-axis…").click();
        await page.getByPlaceholder(/^Filter .* fields/).fill("Sum of Actual");
        await page.getByText("Sum of Actual", { exact: true }).click();
        await page.keyboard.press("Escape");
        await page.waitForTimeout(1200);
        await page.screenshot({ path: `${SHOTS}/chart-range-${tag}.png` });

        // 7. The dashboard tile.
        await page.goto(`/explore/${WS}/dashboards/d1`);
        await page.waitForTimeout(2500);
        await page.screenshot({ path: `${SHOTS}/dashboard-tile-${tag}.png` });
        await context.close();
      });
    }
  }

  // Small screens: 768 px is usable, 390 px is for viewing. The page itself must never scroll sideways.
  for (const width of [768, 390] as const) {
    test(`light ${width}px`, async ({ browser }) => {
      const context = await browser.newContext({ viewport: { width, height: width === 768 ? 1024 : 844 }, deviceScaleFactor: 1 });
      const page = await context.newPage();
      const st = newState();
      await mockApi(page, st);
      await theme(page, "light");
      const noSideScroll = async (what: string) =>
        expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth), `${what} at ${width}px scrolls the page sideways`).toBeLessThanOrEqual(1);
      await page.goto(`/explore/${WS}/sheets/${WB}`);
      await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 120_000 });

      await page.getByRole("menuitem", { name: "Insert" }).click();
      await page.getByRole("menuitem", { name: "Pivot table" }).click();
      await expect(page.getByTestId("pivot-pane")).toBeVisible();
      const addTo = async (field: string, zone: string) => {
        await page.getByRole("button", { name: `Field menu for ${field}` }).click();
        await page.getByRole("menuitem", { name: `Add to ${zone}` }).click();
      };
      await addTo("Order date", "Rows");
      await addTo("Region", "Columns");
      await addTo("Amount", "Values");
      await expect(page.getByTestId("pivot-result")).toBeVisible();
      await page.waitForTimeout(500);
      await noSideScroll("the pivot pane");
      await page.screenshot({ path: `${SHOTS}/pivot-light-${width}.png` });
      await page.getByTestId("pivot-result").scrollIntoViewIfNeeded();
      await page.screenshot({ path: `${SHOTS}/pivot-result-light-${width}.png` });

      await page.getByRole("menuitem", { name: "Insert" }).click();
      await page.getByRole("menuitem", { name: "Chart" }).click();
      await page.getByRole("combobox").filter({ hasText: "Pick a dimension" }).first().click();
      await page.getByRole("option").first().click();
      await page.getByText("Add y-axis…").click();
      await page.getByText("Sum of Amount", { exact: true }).click();
      await page.keyboard.press("Escape");
      await page.waitForTimeout(1500);
      await noSideScroll("the chart tab");
      await page.screenshot({ path: `${SHOTS}/chart-light-${width}.png` });

      await page.goto(`/explore/${WS}/dashboards/d1`);
      await page.waitForTimeout(2500);
      await noSideScroll("the dashboard tile");
      await page.screenshot({ path: `${SHOTS}/dashboard-tile-light-${width}.png` });
      await context.close();
    });
  }

  // The chart's card keeps a least height: on a short window it scrolls inside the workbook area and never lies over the tabs.
  test("at 1280 x 720 the chart scrolls in its area and the tabs under it can be clicked", async ({ browser }) => {
    const context = await browser.newContext({ viewport: { width: 1280, height: 720 }, deviceScaleFactor: 1 });
    const page = await context.newPage();
    await mockApi(page, newState());
    await theme(page, "light");
    await page.goto(`/explore/${WS}/sheets/${WB}`);
    await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 120_000 });
    await page.getByRole("menuitem", { name: "Insert" }).click();
    await page.getByRole("menuitem", { name: "Chart" }).click();
    await page.getByRole("combobox").filter({ hasText: "Pick a dimension" }).first().click();
    await page.getByRole("option").first().click();
    await page.getByText("Add y-axis…").click();
    await page.getByText("Sum of Amount", { exact: true }).click();
    await page.keyboard.press("Escape");
    const card = page.locator("[data-chart-card]");
    await expect(card).toBeVisible({ timeout: 30_000 });
    // What is under the pointer in the middle of each tab is that tab.
    const covered = await page.getByRole("tab").evaluateAll(tabs =>
      tabs.filter(t => {
        const b = t.getBoundingClientRect();
        const hit = document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2);
        return hit === null || !(t.contains(hit) || hit.contains(t));
      }).map(t => t.textContent),
    );
    expect(covered, "no tab is under the chart").toEqual([]);
    // The rest of the chart is reached by scrolling the area.
    const area = (await page.locator('[data-name="workbook-grid-area"]').boundingBox())!;
    await card.evaluate(el => el.scrollIntoView({ block: "end" }));
    const end = (await card.boundingBox())!;
    expect(end.y + end.height, "the chart's lower edge comes into the area").toBeLessThanOrEqual(area.y + area.height + 1);
    await page.getByRole("tab", { name: "Plan" }).click({ timeout: 5_000 });
    await expect(page.locator('[data-name="sheet-tab-grid"]')).toBeVisible();
    await context.close();
  });

  // G1 follow-up: at 768 px and below the editor is a bottom sheet under the result, never a column that covers it,
  // and a double-click on the result header brings it back after Close.
  for (const width of [768, 390] as const) {
    test(`editor is a bottom sheet at ${width}px and reopens from the result header`, async ({ browser }) => {
      const context = await browser.newContext({ viewport: { width, height: width === 768 ? 1024 : 844 }, deviceScaleFactor: 1 });
      const page = await context.newPage();
      await mockApi(page, newState());
      await theme(page, "light");
      await page.goto(`/explore/${WS}/sheets/${WB}`);
      await expect(page.getByRole("textbox", { name: "Workbook name" })).toBeVisible({ timeout: 120_000 });

      const box = async (loc: ReturnType<Page["locator"]>) => {
        const b = await loc.boundingBox();
        if (b === null) throw new Error("no box");
        return b;
      };
      /** The part of `target` that shows above the panel: the result must keep real room, not a sliver. */
      const visibleAbove = async (panel: ReturnType<Page["locator"]>, target: ReturnType<Page["locator"]>) => {
        const p = await box(panel);
        const t = await box(target);
        return Math.min(t.y + t.height, p.y) - Math.max(t.y, 0);
      };

      await page.getByRole("menuitem", { name: "Insert" }).click();
      await page.getByRole("menuitem", { name: "Pivot table" }).click();
      await expect(page.getByTestId("pivot-pane")).toBeVisible();
      const addTo = async (field: string, zone: string) => {
        await page.getByRole("button", { name: `Field menu for ${field}` }).click();
        await page.getByRole("menuitem", { name: `Add to ${zone}` }).click();
      };
      await addTo("Order date", "Rows");
      await addTo("Region", "Columns");
      await addTo("Amount", "Values");
      await expect(page.getByTestId("pivot-result")).toBeVisible();
      await page.waitForTimeout(500);

      const panel = page.getByRole("complementary", { name: "Pivot table" });
      const sheet = await box(panel);
      expect(Math.round(sheet.width), "the panel spans the viewport").toBeGreaterThanOrEqual(width - 2);
      expect(Math.round(sheet.y + sheet.height), "and sits on the bottom edge").toBe(page.viewportSize()!.height);
      expect(sheet.height, "the panel takes at most 45% of the viewport").toBeLessThanOrEqual(Math.round((page.viewportSize()!.height) * 0.45) + 1);
      expect(await visibleAbove(panel, page.getByTestId("viz-result-header")), "the result header stays above the sheet").toBeGreaterThan(20);
      expect(await visibleAbove(panel, page.getByTestId("pivot-result")), "the pivot result keeps room above the sheet").toBeGreaterThan(100);
      await expect(panel.getByRole("separator", { name: "Resize panel" })).toBeHidden();
      // The tab bar under the grid can be scrolled clear of the sheet: the page keeps room for it.
      const bottomBar = page.locator('[data-name="bottom-bar"]');
      // The page scrolls in the app shell's main area, not the window: scroll every scrollable ancestor of the bar to its end.
      await bottomBar.evaluate(el => {
        for (let n: HTMLElement | null = el; n !== null; n = n.parentElement) {
          if (n.scrollHeight > n.clientHeight && /auto|scroll/.test(getComputedStyle(n).overflowY)) n.scrollTop = n.scrollHeight;
        }
      });
      await page.waitForTimeout(300);
      const bar = await box(bottomBar);
      expect(Math.round(bar.y + bar.height), "the sheet does not hide the tab bar once scrolled").toBeLessThanOrEqual(Math.round((await box(panel)).y) + 1);
      await page.screenshot({ path: `${SHOTS}/pivot-editor-sheet-${width}.png` });

      // Close, then bring it back by double-clicking the result header.
      await panel.getByRole("button", { name: "Close panel" }).click();
      await expect(panel).toHaveCount(0);
      await page.getByTestId("viz-result-header").dblclick();
      await expect(panel).toBeVisible();
      await expect(page.getByRole("button", { name: "Edit pivot table" })).toHaveCount(0);
      // ... and with the Edit button, which also works on a touch screen.
      await panel.getByRole("button", { name: "Close panel" }).click();
      await page.getByRole("button", { name: "Edit pivot table" }).click();
      await expect(panel).toBeVisible();

      await page.getByRole("menuitem", { name: "Insert" }).click();
      await page.getByRole("menuitem", { name: "Chart" }).click();
      const chartPanel = page.getByRole("complementary", { name: "Chart" });
      await expect(chartPanel).toBeVisible();
      expect(Math.round((await box(chartPanel)).width), "the chart editor spans the viewport").toBeGreaterThanOrEqual(width - 2);
      expect(await visibleAbove(chartPanel, page.getByTestId("viz-result-header")), "the chart header stays above the sheet").toBeGreaterThan(20);
      expect(await visibleAbove(chartPanel, page.getByTestId("chart-pane").locator("section")), "the chart keeps room above the sheet").toBeGreaterThan(100);
      await page.screenshot({ path: `${SHOTS}/chart-editor-sheet-${width}.png` });
      await context.close();
    });
  }
});
