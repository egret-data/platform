import { test, expect, type Browser, type Page } from "@playwright/test";
import {
  Api, ADMIN, USERS, S3_ENABLED, WS, DATABASE, S3_TABLE, tableSource, pivotViz, chartViz, cents,
  sumRows, byDim, seed, totalsFor, loginAs, nextRun, goTo, type Json,
} from "./sheetsS3Real";

/**
 * S3 exits 2 and 3 against a REAL server and the demo Trino (plan E1). Opt-in: EGRET_E2E_SHEETS_S3=1 on a stack seeded
 * with `deploy/demo/sheets-e2e/seed-s3.sh`. The admin makes one workbook (data tab on the S3 table, a pivot region ×
 * month of sum(amount) filtered to status = paid, a line chart by month on that pivot, a bar chart by region on it),
 * shares it with two users whose row filters differ, and saves the line chart to a dashboard. Each user's grand total must equal the seed's direct SQL as that
 * user; after the seed adds rows, Refresh on the source tab redraws pivot and chart without a page reload, and the
 * dashboard tile shows each viewer their own total. Last: the seed's no-values check (nothing evaluated is stored).
 * The workbook is sent in format 1, as clients from before did; the server keeps it in format 2, so each tab is a sheet with one object.
 * Not serial on purpose: a red test must not skip the ones after it (run with --workers=1; each beforeAll makes its own
 * workbook and reads fresh totals). Re-run seed-s3.sh between runs: it removes seed-more-s3.sh's rows.
 */
test.describe("Sheets S3 exits (real stack)", () => {
  test.skip(!S3_ENABLED, "opt-in: EGRET_E2E_SHEETS_S3=1");
  test.setTimeout(240_000);

  const METRIC = "sum:amount";
  let admin: Api;
  let workbookId = "";
  let dashboardId = "";
  let cardId = "";
  let before: Json;

  const doc = (dbId: string) => ({
    schema: 1,
    active_tab: "tdata",
    tabs: [
      { key: "tdata", name: "Orders", kind: "data", source: tableSource(dbId, S3_TABLE), calculated: [] },
      {
        key: "tpivot", name: "Paid by region", kind: "pivot",
        viz: pivotViz("tdata", {
          rows: ["region"], cols: ["order_date"], metrics: [METRIC], units: { order_date: "month" },
          filters: [{ column: "status", op: "eq", values: ["paid"] }],
        }),
      },
      // a chart on the pivot that uses the pivot's date (inherits its month unit)
      { key: "tchart", name: "Paid total", kind: "chart", viz: chartViz({ pivot: "tpivot" }, "line", [METRIC], ["order_date"]) },
      // a chart on the pivot that does not use the pivot's date
      { key: "tbar", name: "Paid by region chart", kind: "chart", viz: chartViz({ pivot: "tpivot" }, "bar", [METRIC], ["region"]) },
    ],
  });

  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
    const dbId = await admin.databaseId(DATABASE);
    // Created with the data tab only, then the viz tabs in one PUT: the same path the editor's autosave takes.
    workbookId = await admin.createWorkbook("s3 exit", { schema: 1, active_tab: "tdata", tabs: [doc(dbId).tabs[0]] });
    const w = await admin.workbook(workbookId);
    const put = await admin.putDoc(workbookId, doc(dbId), w.etag);
    expect(put.status, JSON.stringify(put.body)).toBe(200);
    for (const u of [USERS.a, USERS.b]) await admin.share("sheet", workbookId, u.email);
    before = seed.totals();
  });
  test.afterAll(async () => {
    if (dashboardId) await admin.trashDashboard(dashboardId).catch(() => {});
    if (workbookId) await admin.trash(workbookId).catch(() => {});
    await admin.dispose();
  });

  async function asUser(browser: Browser, user: { email: string; password: string }) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await ctx.newPage();
    await loginAs(page, user);
    return { ctx, page };
  }

  /** Open a viz tab by its tab-strip button and return its next viz/run answer. */
  async function openVizTab(page: Page, name: string, key: string): Promise<Json> {
    const run = nextRun(page, key, 90_000);
    await page.getByRole("tab", { name, exact: true }).click();
    return run;
  }

  /** The pivot's grand total as this person's screen says it: the last cell of its last row. */
  async function pivotTotal(page: Page, user: { email: string; password: string }): Promise<string> {
    await page.getByRole("tab", { name: "Paid by region", exact: true }).click();
    const api = await Api.login(user.email, user);
    try {
      const host = (await api.workbook(workbookId)).doc.tabs.find((t: Json) => t.objects?.some((o: Json) => o.id === "tpivot")).key;
      let opened = (await api.open(workbookId, host)).body;
      if (opened.pivots_pending === true) {
        await api.call("POST", `/api/v1/ws/${WS}/sheets/${workbookId}/tabs/${host}/pivots/run`, { session: opened.session, pivots: [] });
        opened = (await api.open(workbookId, host)).body;
      }
      const cells = opened.sheet.cells as Json[];
      const [r, c] = [Math.max(...cells.map((x) => x.r)), Math.max(...cells.map((x) => x.c))];
      await goTo(page, `${String.fromCharCode(65 + c)}${r + 1}`);
    } finally {
      await api.dispose();
    }
    const said = page.locator('[data-name="active-cell-live"]');
    await expect(said).toContainText(/\d[\d,]*\.\d/, { timeout: 60_000 });
    return /-?\d[\d,]*\.\d+/.exec((await said.textContent())!)![0].replace(/,/g, "");
  }

  test("(1) two users, one shared pivot + chart: each grand total = direct SQL", async ({ browser }) => {
    const users = [USERS.a, USERS.b];
    const seen: string[] = [];
    const sessions = await Promise.all(users.map((u) => asUser(browser, u)));
    try {
      for (const [i, u] of users.entries()) {
        const { page } = sessions[i]!;
        const want = totalsFor(before, u.email).grand;
        await page.goto(`/explore/${WS}/sheets/${workbookId}`);
        await expect.poll(async () => cents(await pivotTotal(page, u)), { message: `${u.email} pivot grand total`, timeout: 60_000 }).toBe(cents(want));
        seen.push(want);

        const chart = await openVizTab(page, "Paid total", "tchart");
        expect(sumRows(chart, METRIC), `${u.email} chart total`).toBe(cents(want));
      }
      // the two viewers really see different rows
      expect(cents(seen[0]!)).not.toBe(cents(seen[1]!));
    } finally {
      await Promise.all(sessions.map((s) => s.ctx.close()));
    }
  });

  test("(1b) a chart on the pivot by region (not using the pivot's date): each region = direct SQL", async () => {
    for (const u of [USERS.a, USERS.b]) {
      const api = await Api.login(u.email, u);
      try {
        const opened = await api.open(workbookId, "tdata");
        expect(opened.status, JSON.stringify(opened.body)).toBe(200);
        const run = await api.vizRun(workbookId, "tbar", opened.body.session);
        expect(run.status, `${u.email}: ${JSON.stringify(run.body)}`).toBe(200);
        const want = Object.fromEntries(Object.entries(before.users[u.email].by_region as Record<string, string>).map(([k, v]) => [k, cents(v)]));
        expect(byDim(run.body, "region", METRIC), `${u.email} by region`).toEqual(want);
      } finally {
        await api.dispose();
      }
    }
  });

  test("(1d) the bar chart by region draws every region, the NULL one as a (blank) bar", async ({ browser }) => {
    // bug J: viz/run returned the NULL region but the bar builder dropped it, so one bar fewer was drawn
    for (const u of [USERS.b, ADMIN]) {
      const { ctx, page } = await asUser(browser, u);
      try {
        await page.goto(`/explore/${WS}/sheets/${workbookId}`);
        const run = await openVizTab(page, "Paid by region chart", "tbar");
        const regions = Object.keys(byDim(run, "region", METRIC));
        expect(regions, `${u.email}: the seed has a NULL region this viewer can read`).toContain("(blank)");
        // ECharts writes the chart's description (one entry per drawn bar) on its root as aria-label
        const drawn = page.locator('[data-object-id="tbar"]').getByRole("img", { name: /^Bar chart/ });
        await expect(drawn, `${u.email}: one bar per region`).toHaveAttribute("aria-label", new RegExp(`\\. ${regions.length} values:`), { timeout: 30_000 });
        await expect(drawn, `${u.email}: the NULL region is drawn as (blank)`).toHaveAttribute("aria-label", /[:,] \(blank\) /);
      } finally {
        await ctx.close();
      }
    }
  });

  test("(1c) more rows arrive: Refresh on the source tab shows the new totals in pivot and chart without a reload", async ({ browser }) => {
    const users = [USERS.a, USERS.b];
    const sessions = await Promise.all(users.map((u) => asUser(browser, u)));
    try {
      for (const [i, u] of users.entries()) {
        const { page } = sessions[i]!;
        await page.goto(`/explore/${WS}/sheets/${workbookId}`);
        await expect.poll(async () => cents(await pivotTotal(page, u)), { message: `${u.email} pivot before`, timeout: 60_000 }).toBe(cents(totalsFor(before, u.email).grand));
        await openVizTab(page, "Paid total", "tchart");
      }
      // more rows arrive; each user presses Refresh on the source tab; no page reload
      seed.more();
      const after = seed.totals();
      for (const [i, u] of users.entries()) {
        const { page } = sessions[i]!;
        const want = totalsFor(after, u.email).grand;
        expect(cents(want), `seed-more changed ${u.email}'s total`).not.toBe(cents(totalsFor(before, u.email).grand));
        let navigations = 0;
        page.on("framenavigated", (f) => { if (f === page.mainFrame()) navigations++; });

        await page.getByRole("tab", { name: "Orders", exact: true }).click();
        const refreshed = page.waitForResponse((r) => /\/tabs\/tdata\/(refresh|open)$/.test(new URL(r.url()).pathname) && r.status() === 200);
        // spec §8/§9: the data tab's Refresh opens a new session that every pivot and chart on it follows
        await page.getByRole("button", { name: /^Refresh/ }).click({ timeout: 15_000 });
        await refreshed;

        await expect.poll(async () => cents(await pivotTotal(page, u)), { message: `${u.email} pivot after refresh`, timeout: 60_000 }).toBe(cents(want));
        const chart = await openVizTab(page, "Paid total", "tchart");
        expect(sumRows(chart, METRIC), `${u.email} chart after refresh`).toBe(cents(want));
        expect(navigations, "no page reload").toBe(0);
      }
      before = after;
    } finally {
      await Promise.all(sessions.map((s) => s.ctx.close()));
    }
  });

  /** The dashboard both viewers are shared on (made once). */
  async function ensureDashboard(): Promise<string> {
    if (!dashboardId) {
      dashboardId = await admin.createDashboard("s3 exit dash");
      for (const u of [USERS.a, USERS.b]) await admin.share("dashboard", dashboardId, u.email);
    }
    return dashboardId;
  }
  async function sheetCard(): Promise<Json> {
    const d = await admin.dashboard(dashboardId);
    return (d.body.cards ?? d.body.dashboard?.cards ?? []).find((c: Json) => c.card_type === "sheet_chart");
  }

  test("(2a) Save to dashboard: the workspace admin adds the chart tab through the dialog", async ({ browser }) => {
    await ensureDashboard();
    const dashName: string = (await admin.dashboard(dashboardId)).body.name;
    const { ctx, page } = await asUser(browser, ADMIN);
    try {
      await page.goto(`/explore/${WS}/sheets/${workbookId}`);
      await openVizTab(page, "Paid total", "tchart");
      await page.getByRole("button", { name: "Actions for Paid total" }).click();
      const save = page.getByRole("menuitem", { name: "Save to dashboard" });
      await expect(save, "a ws_admin may manage dashboards").toBeEnabled({ timeout: 30_000 });
      await save.click();
      const dialog = page.getByRole("dialog", { name: "Save to dashboard" });
      await dialog.getByRole("radio", { name: dashName }).click();
      const added = page.waitForResponse((r) => r.url().endsWith(`/dashboards/${dashboardId}/cards/sheet-chart`) && r.request().method() === "POST");
      await dialog.getByRole("button", { name: "Add to dashboard" }).click();
      const res = await added;
      expect(res.status(), await res.text()).toBeLessThan(300);
      await expect(dialog.getByRole("status")).toBeVisible();
    } finally {
      await ctx.close();
    }
    expect(await sheetCard(), "the dialog added a sheet_chart card").toBeTruthy();
  });

  test("(2b) the chart's dashboard tile: each viewer sees their own total", async ({ browser }) => {
    await ensureDashboard();
    let card = await sheetCard();
    if (!card) {
      // (2a) could not add it: post what the dialog posts, so the per-viewer tile is still checked
      const res = await admin.call("POST", `/api/ws/${WS}/dashboards/${dashboardId}/cards/sheet-chart`, { workbook_id: workbookId, tab_key: "tchart" });
      expect(res.status, JSON.stringify(res.body)).toBeLessThan(300);
      card = await sheetCard();
    }
    expect(card).toBeTruthy();
    cardId = card.id;

    const totals: string[] = [];
    for (const u of [USERS.a, USERS.b]) {
      const want = totalsFor(before, u.email).grand;
      const s = await asUser(browser, u);
      try {
        const tile = s.page.waitForResponse((r) => r.url().includes(`/cards/${cardId}/`) && r.request().method() === "POST");
        await s.page.goto(`/explore/${WS}/dashboards/${dashboardId}`);
        const res = await tile;
        expect(res.status(), await res.text()).toBe(200);
        const body = await res.json();
        expect(sumRows(body, METRIC), `${u.email} tile total`).toBe(cents(want));
        totals.push(String(sumRows(body, METRIC)));
        await expect(s.page.getByText("Paid total").first()).toBeVisible({ timeout: 30_000 });
      } finally {
        await s.ctx.close();
      }
    }
    expect(cents(totals[0]!)).not.toBe(cents(totals[1]!));
  });

  test("(4) after the run: the seed's no-values check passes (nothing evaluated stored)", async () => {
    // throws (non-zero exit) when a `sheets.*` row or a `dashboard_cards` row holds an evaluated value
    seed.noValues();
  });
});
