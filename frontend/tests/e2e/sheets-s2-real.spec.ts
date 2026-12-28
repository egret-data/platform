import { test, expect } from "@playwright/test";
import { loginLocalAdmin } from "./helpers";
import { Api, ADMIN, USERS, S2_ENABLED, WS, ordersSource, cellAt, type Json } from "./sheetsS2Real";

/**
 * S2 Sheets against a REAL server and the demo Trino (E1). Opt-in: EGRET_E2E_SHEETS_S2=1 on a stack seeded with
 * `deploy/demo/sheets-e2e/seed.sh` (table demo_warehouse.sheets_e2e.orders, users sheet_east / sheet_west / sheet_none).
 * Each test makes its own workbook through the API and moves it to the trash afterwards.
 */
test.describe.configure({ mode: "serial" });
test.describe("Sheets S2 (real stack)", () => {
  test.skip(!S2_ENABLED, "opt-in: EGRET_E2E_SHEETS_S2=1");
  test.setTimeout(120_000);

  let admin: Api;
  let dbId: string;
  const made: { api: Api; id: string }[] = [];

  test.beforeAll(async () => {
    admin = await Api.login("admin", ADMIN);
    dbId = await admin.databaseId(process.env.EGRET_E2E_SHEETS_S2_DATABASE ?? "sheets-e2e");
  });
  test.afterAll(async () => {
    for (const w of made) await w.api.trash(w.id).catch(() => {});
    await admin.dispose();
  });

  const dataTab = (calculated: Json[] = [], extra: Json = {}) => ({
    key: "tdata", name: "Orders", kind: "data", source: ordersSource(dbId), calculated, ...extra,
  });
  const sheetTab = (key: string, name: string) => ({ key, name, kind: "sheet" });
  const doc = (tabs: Json[]) => ({ schema: 1, active_tab: tabs[0].key, tabs });
  async function make(api: Api, name: string, tabs: Json[]) {
    const id = await api.createWorkbook(name, doc(tabs));
    made.push({ api, id });
    return id;
  }
  const win = async (api: Api, id: string, tab: string, session: string, limit = 3) => {
    const r = await api.call202("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/${tab}/window`, { offset: 0, limit, session });
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    return r.body;
  };

  test("(a) calculated column on a data tab: add, sort, is_error filter, summary", async ({ page }) => {
    const calc = [
      { id: "c_big", name: "Big", formula: "=[amount]*2" },
      { id: "c_inv", name: "Inv", formula: "=100/([id]-5)" },
    ];
    const id = await make(admin, "s2 calc", [dataTab(calc)]);

    // sorted by the calculated column, descending
    const sortedDoc = doc([dataTab(calc, { sort: [{ column: "c_big", dir: "desc" }] })]);
    const w = await admin.workbook(id);
    expect((await admin.putDoc(id, sortedDoc, w.etag)).status).toBe(200);
    const o = await admin.open(id, "tdata");
    expect(o.status, JSON.stringify(o.body)).toBe(200);
    const big = o.body.columns.find((c: Json) => c.id === "c_big");
    expect(big.calc).toBe(true);
    const first = await win(admin, id, "tdata", o.body.session, 1);
    expect(JSON.stringify(first)).toContain("1999.98");

    // is_error keeps exactly id=5 (division by zero)
    const w2 = await admin.workbook(id);
    const errDoc = doc([dataTab(calc, { filters: [{ column: "c_inv", op: "is_error", values: [] }] })]);
    expect((await admin.putDoc(id, errDoc, w2.etag)).status).toBe(200);
    const o2 = await admin.open(id, "tdata");
    const cnt = await admin.call202("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/tdata/count`, { session: o2.body.session });
    expect(cnt.body.count ?? cnt.body.total ?? cnt.body).toBe(1);

    // summary of the calculated column over all rows
    const w3 = await admin.workbook(id);
    expect((await admin.putDoc(id, doc([dataTab(calc)]), w3.etag)).status).toBe(200);
    const o3 = await admin.open(id, "tdata");
    const sum = await admin.call202("POST", `/api/v1/ws/${WS}/sheets/${id}/tabs/tdata/summary`, { session: o3.body.session, column: "c_big", rows: "all" });
    expect(sum.status, JSON.stringify(sum.body)).toBe(200);
    expect(Number(sum.body.count)).toBe(1_000_000);
    expect(Number(sum.body.max)).toBeCloseTo(1999.98, 2);

    // and the browser shows the calculated column header
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    await expect(page.locator('[data-name="sheet-grid"] canvas').first()).toBeVisible({ timeout: 60_000 });
    // Glide paints headers on the canvas; the accessible mirror is a visually hidden columnheader
    await expect(page.locator('th[role="columnheader"]', { hasText: "Big" })).toHaveCount(1, { timeout: 30_000 });
  });

  test("(b) sheet tab: formula, cross-tab dependents, undo restores the cell", async () => {
    const id = await make(admin, "s2 sheet", [sheetTab("ta", "Calc"), sheetTab("tb", "Other")]);
    const oa = await admin.open(id, "ta");
    expect(oa.body.kind).toBe("sheet");
    const r1 = await admin.ops(id, "ta", oa.body.session, [{ op: "set", r: 0, c: 0, input: "10" }, { op: "set", r: 1, c: 0, input: "=A1*2" }]);
    expect(r1.status, JSON.stringify(r1.body)).toBe(200);
    const ob = await admin.open(id, "tb");
    const r2 = await admin.ops(id, "tb", ob.body.session, [{ op: "set", r: 0, c: 0, input: "=Calc!A2+1" }]);
    expect(r2.status, JSON.stringify(r2.body)).toBe(200);
    expect(cellAt(r2.body.changed, 0, 0)?.v).toMatchObject({ v: "21" });
    // editing A1 on Calc recalculates the dependent on the other tab
    const r3 = await admin.ops(id, "ta", oa.body.session, [{ op: "set", r: 0, c: 0, input: "100" }]);
    expect(r3.status).toBe(200);
    expect(r3.body.changed.some((x: Json) => x.tab === "tb" && x.v?.v === "201")).toBe(true);
    // undo by applying the inverse
    const r4 = await admin.ops(id, "ta", oa.body.session, r3.body.inverse);
    expect(r4.status, JSON.stringify(r4.body)).toBe(200);
    const read = await admin.read(id, "ta", oa.body.session, { r0: 0, c0: 0, r1: 1, c1: 0 });
    expect(cellAt(read.body.cells, 0, 0)?.v).toMatchObject({ v: "10" });
    expect(cellAt(read.body.cells, 1, 0)?.v).toMatchObject({ v: "20" });
  });

  test("(c) a sheet formula reading a data tab: two users, different rows (row filter + mask)", async () => {
    const east = await Api.login("east", USERS.east);
    const west = await Api.login("west", USERS.west);
    const none = await Api.login("none", USERS.none);
    try {
      const value = async (api: Api, formula: string) => {
        const id = await make(api, "s2 lift", [dataTab([]), sheetTab("ts", "Calc")]);
        const o = await api.open(id, "ts");
        const r = await api.ops(id, "ts", o.body.session, [{ op: "set", r: 0, c: 0, input: formula }]);
        expect(r.status, JSON.stringify(r.body)).toBe(200);
        return cellAt(r.body.changed, 0, 0)?.v as Json;
      };
      expect((await value(east, "=COUNT(Orders[id])")).v).toBe("300000");
      expect((await value(west, "=COUNT(Orders[id])")).v).toBe("200000");
      expect(Number((await value(east, "=SUM(Orders[amount])")).v)).toBeCloseTo(149996000, 0);
      expect(Number((await value(west, "=SUM(Orders[amount])")).v)).toBeCloseTo(99999000, 0);
      // east has a mask on customer_email: the formula does not read it (lift.rs: #VALUE! + sentence)
      const masked = await value(east, "=COUNTA(Orders[customer_email])");
      expect(masked).toEqual({ t: "e", v: "#VALUE!", m: "The column customer_email is masked for you" });
      // denied read on the table: the data is refused (lift.rs: #REF! + "You do not have access to <catalog.schema.table>")
      // They cannot make such a workbook themselves, so one is shared with them.
      const id = await make(admin, "s2 lift denied", [dataTab([]), sheetTab("ts", "Calc")]);
      const owned = await admin.open(id, "ts");
      await admin.ops(id, "ts", owned.body.session, [{ op: "set", r: 0, c: 0, input: "=COUNT(Orders[id])" }]);
      const seen = await none.open(id, "ts");
      expect(seen.status, JSON.stringify(seen.body)).toBe(200);
      expect(cellAt(seen.body.sheet.cells, 0, 0)?.v).toEqual({ t: "e", v: "#REF!", m: "You do not have access to demo_warehouse.sheets_e2e.orders" });
    } finally {
      await Promise.all([east.dispose(), west.dispose(), none.dispose()]);
    }
  });

  test("(d) insert a row: references shift, also across tabs", async () => {
    const id = await make(admin, "s2 insert", [sheetTab("ta", "Calc"), sheetTab("tb", "Other")]);
    const oa = await admin.open(id, "ta");
    const ob = await admin.open(id, "tb");
    expect((await admin.ops(id, "ta", oa.body.session, [
      { op: "set", r: 0, c: 0, input: "1" }, { op: "set", r: 1, c: 0, input: "2" }, { op: "set", r: 2, c: 0, input: "=SUM(A1:A2)" },
    ])).status).toBe(200);
    expect((await admin.ops(id, "tb", ob.body.session, [{ op: "set", r: 0, c: 0, input: "=Calc!A2" }])).status).toBe(200);
    const ins = await admin.ops(id, "ta", oa.body.session, [{ op: "insert_rows", tab: "ta", at: 1, count: 1 }]);
    expect(ins.status, JSON.stringify(ins.body)).toBe(200);
    const read = await admin.read(id, "ta", oa.body.session, { r0: 0, c0: 0, r1: 3, c1: 0 });
    // the old A3 moved to A4 and its range grew to cover the inserted row
    expect(cellAt(read.body.cells, 3, 0)?.i).toBe("=SUM(A1:A3)");
    expect(cellAt(read.body.cells, 2, 0)?.v).toMatchObject({ v: "2" });
    // the other tab's reference followed the moved cell: Calc!A2 -> Calc!A3
    const readB = await admin.read(id, "tb", ob.body.session, { r0: 0, c0: 0, r1: 0, c1: 0 });
    expect(cellAt(readB.body.cells, 0, 0)?.i).toBe("=Calc!A3");
    expect(cellAt(readB.body.cells, 0, 0)?.v).toMatchObject({ v: "2" });
  });

  test("(e) 413 when a change goes over a lowered max_cells", async () => {
    const before = await admin.settings();
    expect(before.status).toBe(200);
    const original = before.body.max_cells;
    try {
      const id = await make(admin, "s2 413", [sheetTab("ta", "Calc")]);
      const o = await admin.open(id, "ta");
      expect((await admin.putSettings({ ...before.body, max_cells: 5 })).status).toBe(200);
      const r = await admin.ops(id, "ta", o.body.session, [{ op: "set_range", r: 0, c: 0, inputs: [["1", "1", "1"], ["1", "1", "1"], ["1", "1", "1"]] }]);
      expect(r.status, JSON.stringify(r.body)).toBe(413);
      // ErrorBody (egret-core http.rs): `error` is the sentence, `code` the discriminant, `details` the limit
      expect(typeof r.body.error).toBe("string");
      expect(r.body.code).toBe("sheet_too_large");
      expect(r.body.details).toMatchObject({ kind: "filled", limit: 5 });
      // nothing was written
      const read = await admin.read(id, "ta", o.body.session, { r0: 0, c0: 0, r1: 2, c1: 2 });
      expect(read.body.cells.filter((c: Json) => c.v && c.v.t !== "null").length).toBe(0);
    } finally {
      await admin.putSettings({ ...before.body, max_cells: original });
      expect((await admin.settings()).body.max_cells).toBe(original);
    }
  });

  test("(f) lost update: B saves the doc before A types; A's grant brings A up to date, so A's cell lands or is listed, and B's rename survives", async ({ page }) => {
    // S5 changed this case. A used to send its cell with a stale ETag and get a 409 (the banner and the kept list are covered by the
    // mock specs, sheets-s5-f3b-recovery). Now the first edit asks for control, and the grant carries the latest revision: A reads
    // the workbook up to date before its cell goes out, so nothing is lost either way.
    const id = await make(admin, "s2 conflict", [sheetTab("ta", "Calc")]);
    await loginLocalAdmin(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/explore/${WS}/sheets/${id}`);
    const grid = page.locator('[data-name="sheet-tab-grid"]');
    await expect(grid).toBeVisible({ timeout: 60_000 });
    // user B (a second client) renames the first tab and saves
    const b = await Api.login("B", ADMIN);
    try {
      const w = await b.workbook(id);
      const d = structuredClone(w.doc);
      d.tabs[0].name = "Renamed by B";
      expect((await b.putDoc(id, d, w.etag)).status).toBe(200);
    } finally {
      await b.dispose();
    }
    // user A types into a cell, with a document that may be one revision behind
    const bar = page.locator('[data-name="sheet-formula-bar"]').locator("input, textarea").last();
    await bar.click();
    await bar.fill("777");
    await bar.press("Enter");
    // Written, or, when it was typed before the new layout was on the screen, listed for A to enter again: never dropped.
    const written = async () => {
      const o = await admin.open(id, "ta");
      return JSON.stringify((await admin.read(id, "ta", o.body.session, { r0: 0, c0: 0, r1: 5, c1: 3 })).body.cells).includes("777");
    };
    const listed = page.getByText("Renamed by B!A1: 777").first();
    await expect.poll(async () => (await written()) || (await listed.isVisible()), { timeout: 30_000 }).toBe(true);
    // and B's rename is in the workbook
    expect((await admin.workbook(id)).doc.tabs[0].name).toBe("Renamed by B");
  });
});
