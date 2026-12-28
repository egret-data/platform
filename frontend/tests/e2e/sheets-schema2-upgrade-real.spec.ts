import http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test, type Browser, type Page } from "@playwright/test";
import {
  Book, FX, RIGHTS_ENABLED, SHEETS, browserOf, readCsv, readXlsx, rowsOf, select, signIn, source, staff, sum, valueAt, type Person,
} from "./sheetsRightsReal";
import { WS, type Api, type Json } from "./sheetsS2Real";

/**
 * From document format 1 to 2 and back, on real servers over one database: `deploy/sheets-e2e/upgrade.sh` starts, beside the server of
 * the stack (format 2 by default), the previous release with its own web app (`old`), a new server that is set back to 1 (`back`) and
 * one with the workflow worker (`sched`), and sets EGRET_E2E_SHEETS_UPGRADE. A workbook is made by the previous release, with everything a
 * workbook of format 1 can hold, and then met by a viewer, an editor, two people at once, a browser tab from before, a dashboard tile, a
 * schedule, an export and a restored version; and by old and new servers in turn, as during a rolling update.
 */
const SERVERS: Record<"old" | "back" | "sched" | "oldUi", string> = JSON.parse(process.env.EGRET_E2E_SHEETS_UPGRADE ?? "{}");
type Server = "old" | "new" | "back" | "sched";
const urlOf = (server: Server) => (server === "new" ? (FX.api_url as string) : SERVERS[server]);

test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED || SERVERS.old === undefined, "opt-in: deploy/sheets-e2e/upgrade.sh");
test.setTimeout(240_000);

const spec = (metrics: string[], dimensions: string[], rollup_groups: string[][] = []) => ({ metrics, dimensions, columns: [], filters: [], orderby: [], row_limit: 10_000, rollup_groups, temporal_units: {} });
const drawn = (over: Json, x: string, y: string) => ({ source: over, viz_type: "bar", filters: [], params: { version: 2, spec: spec([y], [x]), settings: { "cartesian.xAxis": x, "cartesian.yMetrics": [y] } } });
/** Everything a workbook of format 1 can hold. The two tabs called alike and the slash in a name are for the sheets they become. */
const before = (): Json => ({
  schema: 1,
  active_tab: "t1",
  tabs: [
    { key: "t1", name: "Staff", kind: "data", source: source(), sort: [{ column: "id", dir: "desc" }], filters: [{ column: "hours", op: "ge", values: ["30"] }], columns: [{ id: "email", hidden: true, width: 120 }, { id: "region", width: 210 }], frozen: { columns: 1 }, calculated: [{ id: "c_year", name: "per_year", formula: "=[@hours]*52" }] },
    { key: "s1", name: "Notes", kind: "sheet" },
    { key: "t2", name: "Hours/region", kind: "pivot", viz: { source: { tab: "t1" }, viz_type: "pivot_table", filters: [], params: { version: 2, spec: spec(["sum:hours"], ["region"], [["region"]]), settings: { "pivot.rows": ["region"], "pivot.cols": [], "pivot.metrics": ["sum:hours"], "pivot.showRowTotals": true, "pivot.showColTotals": true } } } },
    { key: "t3", name: "Hours chart", kind: "chart", viz: drawn({ pivot: "t2" }, "region", "sum:hours") },
    { key: "t4", name: "Cells chart", kind: "chart", viz: drawn({ range: { tab: "s1", range: { r0: 0, c0: 0, r1: 2, c1: 1 }, headers: true } }, "What", "sum:Amount") },
  ],
});
// Formulas and pivots read all rows of a table; its own filter is only for looking at it.
const hoursOf = (who: Person) => sum(rowsOf(who).map((s) => s.hours));
const rowsBefore = (who: Person) => rowsOf(who).filter((s) => s.hours >= 30);

/** One person on one server. */
class On {
  constructor(readonly api: Api, readonly server: Server, readonly id: string) {}
  call(method: "GET" | "POST" | "PUT" | "DELETE", path = "", body?: unknown, headers: Record<string, string> = {}) {
    return this.api.call(method, `${urlOf(this.server)}${SHEETS}/${this.id}${path}`, body, headers);
  }
  async ok(method: "GET" | "POST" | "PUT" | "DELETE", path = "", body?: unknown, headers: Record<string, string> = {}): Promise<Json> {
    const r = await this.call(method, path, body, headers);
    expect(r.status, `${this.server} ${method} ${path}: ${JSON.stringify(r.body).slice(0, 400)}`).toBeLessThan(300);
    return r.body;
  }
  doc = async (): Promise<Json> => (await this.ok("GET")).doc;
  etag = async () => (await this.call("GET")).etag!;
  async ops(tab: string, ...ops: Json[]) {
    return this.call("POST", `/tabs/${tab}/cells`, { ops }, { "If-Match": await this.etag() });
  }
  /** The sheet a former tab stands on: the tab itself in format 1. */
  async sheetOf(key: string): Promise<string> {
    return (await this.doc()).tabs.find((t: Json) => t.key === key || t.objects?.some((o: Json) => o.id === key)).key;
  }
  /** The number each region has in the chart `t3`. */
  async chart(key = "t3", over = "t1"): Promise<Record<string, number>> {
    const { session } = await this.ok("POST", `/tabs/${over}/open`);
    let r = await this.call("POST", `/tabs/${key}/viz/run`, { session });
    // A chart over a pivot reads what the pivot has, so that is worked out first where it stands in cells.
    for (let i = 0; i < 20 && r.status !== 200; i++) r = await this.call("POST", `/tabs/${key}/viz/run`, { session });
    expect(r.status, `${this.server} chart ${key}: ${JSON.stringify(r.body).slice(0, 300)}`).toBe(200);
    return Object.fromEntries(r.body.rows.map((row: Json[]) => [String(row[0]), Number(row[1])]));
  }
  async cell(at: [number, number], tab = "s1"): Promise<string | undefined> {
    const { sheet } = await this.ok("POST", `/tabs/${tab}/open`);
    return sheet.cells.find((c: Json) => c.r === at[0] && c.c === at[1])?.v.v;
  }
}

/** A workbook the previous release made, with a comment on a cell and one on a row. `on(who, server)` is one person's view. */
async function made(name: string) {
  const all = await signIn("all");
  const created = await all.call("POST", `${SERVERS.old}${SHEETS}`, { name: `upgrade ${name} ${Date.now().toString(36)}`, doc: before() });
  expect(created.status, JSON.stringify(created.body).slice(0, 400)).toBe(201);
  const id = created.body.id as string;
  const people: Partial<Record<Person, Api>> = { all };
  const on = async (who: Person, server: Server) => new On((people[who] ??= await signIn(who)), server, id);
  const old = await on("all", "old");
  expect((await old.doc()).schema).toBe(1);
  const typed = await old.ops("s1", { op: "set_range", r: 0, c: 0, inputs: [["What", "Amount"], ["Hours", "=SUM(Staff[hours])"], ["Typed", "5"]] });
  expect(typed.status, JSON.stringify(typed.body)).toBe(200);
  const rev = async () => Number((await old.etag()).replace(/\D/g, ""));
  await old.ok("PUT", "/tables/t1/row-key", { columns: ["id"] });
  const { session } = await old.ok("POST", "/tabs/t1/open");
  await old.ok("POST", "/comments", { rev: await rev(), anchor: { kind: "cell", tab: "s1", r: 1, c: 1 }, body: "on the cell", mentions: [] });
  await old.ok("POST", "/comments", { rev: await rev(), anchor: { kind: "table_row", object: "t1", session, key: ["20"], column: null }, body: "on the row", mentions: [] });
  const done = async () => {
    await all.call("POST", `${SHEETS}/${id}/trash`).catch(() => undefined);
    await Promise.all(Object.values(people).map((p) => p.dispose()));
  };
  return { id, on, old, done, book: new Book(all, id) };
}
/** Every part of the workbook as one person finds it on one server. */
async function whole(o: On, who: Person) {
  const opened = await o.ok("POST", "/tabs/t1/open");
  const count = (await o.ok("POST", "/tabs/t1/count", { session: opened.session })).total;
  const first = (await o.api.call202("POST", `${urlOf(o.server)}${SHEETS}/${o.id}/tabs/t1/window`, { offset: 0, limit: 3, session: opened.session })).body.rows;
  const names = opened.columns.map((c: Json) => c.id);
  const comments = await o.ok("GET", "/comments");
  const rows = await o.ok("GET", `/comments/rows?object=t1&session=${opened.session}`);
  return {
    rows: count,
    ids: first.map((r: Json[]) => Number(r[names.indexOf("id")].v)),
    year: Number(first[0][names.indexOf("c_year")].v),
    hours: await o.cell([1, 1]),
    chart: await o.chart(),
    cells: await o.chart("t4", "s1"),
    onCell: JSON.stringify(comments).includes("on the cell"),
    onRow: JSON.stringify(rows).includes("on the row"),
    expected: who,
  };
}
function expected(who: Person) {
  const mine = rowsBefore(who);
  const top = [...mine].reverse().slice(0, 3);
  const regions = [...new Set(mine.map((s) => s.region))];
  return {
    rows: mine.length,
    ids: top.map((s) => s.id),
    year: top[0]!.hours * 52,
    hours: String(hoursOf(who)),
    chart: Object.fromEntries(regions.map((r) => [r, sum(rowsOf(who).filter((s) => s.region === r).map((s) => s.hours))])),
    cells: { Hours: hoursOf(who), Typed: 5 },
    onCell: true,
    // Row 20 is in the north and has 20 + 20 hours.
    onRow: staff(20).region === "north" && staff(20).hours >= 30,
    expected: who,
  };
}
/**
 * One address for a web app and the servers behind it, as a load balancer gives: which server answers can change while a page is open.
 * Answers are passed on as they come, the live stream too.
 */
async function balancer(ui: string, server: Server | (() => Server)) {
  let answers = server;
  const relay = http.createServer((ask, reply) => {
    const api = /^\/(api|catalog)\//.test(ask.url!);
    const to = new URL(ask.url!, api ? urlOf(typeof answers === "function" ? answers() : answers) : ui);
    const on = http.request(to, { method: ask.method, headers: ask.headers }, (from) => {
      reply.writeHead(from.statusCode!, from.headers);
      reply.flushHeaders();
      from.pipe(reply);
    });
    on.on("error", () => reply.destroy());
    reply.on("close", () => on.destroy());
    ask.pipe(on);
  });
  await new Promise<void>((ok) => relay.listen(0, "127.0.0.1", ok));
  return {
    url: `http://127.0.0.1:${(relay.address() as AddressInfo).port}`,
    /** The rollout reached this address: open streams end, as they do when their server stops. */
    moveTo(next: Server | (() => Server)) {
      answers = next;
      relay.closeAllConnections();
    },
    close: () => new Promise<void>((ok) => {
      relay.close(() => ok());
      relay.closeAllConnections();
    }),
  };
}
async function visit(browser: Browser, who: Person, id: string, server: Server | (() => Server), ui: "old" | "new" = "new") {
  const at = await balancer(ui === "old" ? SERVERS.oldUi : (FX.base_url as string), server);
  const { context, page } = await browserOf(browser, who);
  const go = async () => {
    await page.goto(`${at.url}/explore/${WS}/sheets/${id}`);
    await page.getByRole("tab").first().waitFor({ timeout: 60_000 });
  };
  await go();
  const close = async () => {
    await context.close();
    await at.close();
  };
  return { page, go, moveTo: at.moveTo, close };
}
const show = (page: Page, name: string) => page.getByRole("tab", { name, exact: true }).click();
async function type(page: Page, at: string, text: string) {
  // While a sheet opens the box can keep the keys: once more.
  await expect(async () => {
    await select(page, at);
    await expect(page.getByRole("textbox", { name: "Name box" })).not.toBeFocused({ timeout: 1_000 });
  }).toPass({ timeout: 20_000 });
  await page.keyboard.type(text);
  await page.keyboard.press("Enter");
}

for (const who of ["all", "masked", "north"] as const) {
  test(`sheets_${who} finds everything there, before and after somebody saves, on every server`, async () => {
    const w = await made(`whole ${who}`);
    const want = expected(who);
    const see = async (server: Server) => expect(await whole(await w.on(who, server), who), `on ${server}`).toEqual(want);
    for (const server of ["old", "new", "back"] as const) await see(server);
    expect((await w.old.doc()).schema, "reading moved nothing").toBe(1);
    const now = await w.on("all", "new");
    expect((await now.ops("s1", { op: "set", r: 9, c: 0, input: "saved at 2" })).status).toBe(200);
    expect((await w.old.doc()).schema, "the first save did").toBe(2);
    for (const server of ["new", "back", "old"] as const) await see(server);
    await w.done();
  });
}

test("a viewer opens it: every tab is a sheet with what it held, and nothing is stored", async ({ browser }) => {
  const w = await made("viewer");
  const etag = await w.old.etag();
  const { page, close } = await visit(browser, "masked", w.id, "new");
  // A name a sheet cannot have is changed; each tab says its kind before its name.
  await expect(page.getByRole("tab")).toHaveText([/Staff$/, /Notes$/, /Hours_region$/, /Hours chart$/, /Cells chart$/]);
  await show(page, "Hours_region");
  await expect.poll(() => valueAt(page, "A2"), { timeout: 60_000 }).toContain("east");
  await show(page, "Hours chart");
  await expect(page.locator('[data-object-id="t3"]').getByRole("img", { name: /^Bar chart.* 4 values/ })).toBeVisible({ timeout: 60_000 });
  await show(page, "Cells chart");
  await expect(page.locator('[data-object-id="t4"]').getByRole("img", { name: /^Bar chart.* 2 values/ })).toBeVisible({ timeout: 60_000 });
  await close();
  expect(await w.old.etag()).toBe(etag);
  expect((await w.old.doc()).schema).toBe(1);
  await w.done();
});

test("two people at once, one with the tab they had open before the upgrade: both see and keep what the other wrote", async ({ browser }) => {
  const w = await made("two");
  const a = await visit(browser, "all", w.id, "old", "old");
  await show(a.page, "Notes");
  // Looking takes no control: the same text typed again does, and leaves the workbook as it was.
  await type(a.page, "A3", "Typed");
  await a.page.getByRole("button", { name: "Done editing" }).click();
  await expect(a.page.getByRole("button", { name: "Done editing" })).toHaveCount(0);
  a.moveTo("new");
  const b = await visit(browser, "masked", w.id, "new");
  await show(b.page, "Notes");
  await type(b.page, "A5", "from the new screen");
  await expect.poll(async () => (await w.old.doc()).schema, { timeout: 30_000 }).toBe(2);
  await expect.poll(() => valueAt(a.page, "A5"), { timeout: 60_000 }).toBe("from the new screen");
  await b.page.getByRole("button", { name: "Done editing" }).click();
  await expect(a.page.getByText("is editing")).toHaveCount(0, { timeout: 30_000 });
  await type(a.page, "A6", "from the old screen");
  await expect.poll(async () => (await w.on("all", "new")).cell([5, 0]), { timeout: 30_000 }).toBe("from the old screen");
  await expect.poll(() => valueAt(b.page, "A6"), { timeout: 60_000 }).toBe("from the old screen");
  const doc = await w.old.doc();
  expect(doc.tabs.flatMap((t: Json) => (t.objects ?? []).map((o: Json) => o.id))).toEqual(["t1", "t2", "t3", "t4"]);
  await Promise.all([a.close(), b.close()]);
  expect(await whole(await w.on("all", "new"), "all")).toEqual(expected("all"));
  await w.done();
});

test("a tab from before the upgrade saves its document of format 1: a renamed tab, then cells, and nothing goes missing", async ({ browser }) => {
  const w = await made("old tab");
  const a = await visit(browser, "all", w.id, "old", "old");
  a.moveTo("new");
  await a.page.getByRole("tab", { name: "Notes", exact: true }).dblclick();
  await a.page.keyboard.press("ControlOrMeta+a");
  await a.page.keyboard.type("Plan");
  await a.page.keyboard.press("Enter");
  await expect.poll(async () => (await w.old.doc()).tabs[1].name, { timeout: 30_000 }).toBe("Plan");
  const doc = await w.old.doc();
  expect(doc.schema).toBe(2);
  expect(doc.tabs.flatMap((t: Json) => (t.objects ?? []).map((o: Json) => o.id))).toEqual(["t1", "t2", "t3", "t4"]);
  await show(a.page, "Plan");
  await type(a.page, "A5", "typed after");
  await expect.poll(async () => (await w.on("all", "new")).cell([4, 0]), { timeout: 30_000 }).toBe("typed after");
  await a.close();
  expect(await whole(await w.on("all", "new"), "all")).toEqual(expected("all"));
  await w.done();
});

test("a dashboard tile gives each person their numbers before and after, on every server", async () => {
  const w = await made("tile");
  const all = await w.on("all", "old");
  const dashboard = await all.api.call("POST", `${SERVERS.old}/api/ws/${WS}/dashboards`, { name: `upgrade ${w.id.slice(0, 8)}` });
  expect(dashboard.status, JSON.stringify(dashboard.body)).toBeLessThan(300);
  const at = `/api/ws/${WS}/dashboards/${dashboard.body.id}`;
  const added = await all.api.call("POST", `${SERVERS.old}${at}/cards/sheet-chart`, { workbook_id: w.id, tab_key: "t3" });
  expect(added.status, JSON.stringify(added.body)).toBeLessThan(300);
  const card = (await all.api.call("GET", `${SERVERS.old}${at}`)).body.cards.find((c: Json) => c.card_type === "sheet_chart").id;
  const tile = async (server: Server, who: Person) => {
    const r = await (await w.on(who, server)).api.call("POST", `${urlOf(server)}${at}/cards/${card}/data`, {});
    expect(r.status, `${server} ${who}: ${JSON.stringify(r.body).slice(0, 300)}`).toBe(200);
    return Object.fromEntries(r.body.rows.map((row: Json[]) => [String(row[0]), Number(row[1])]));
  };
  const check = async () => {
    for (const server of ["old", "new", "back"] as const) expect(await tile(server, "all"), server).toEqual(expected("all").chart);
  };
  await check();
  expect((await (await w.on("all", "new")).ops("s1", { op: "set", r: 9, c: 0, input: "x" })).status).toBe(200);
  expect((await w.old.doc()).schema).toBe(2);
  await check();
  await all.api.call("DELETE", `${SERVERS.old}${at}`);
  await w.done();
});

test("a refresh set before the upgrade goes on: its owner's schedule, and a run by hand on every server", async () => {
  const w = await made("refresh");
  const policy = await w.old.ok("PUT", "/refresh", { mode: "scheduled", schedule: { cadence: "hourly", minute: 7, hour: null, weekday: null, timezone: "UTC" }, enabled: true });
  expect(policy.status.state).toBe("ok");
  for (const server of ["new", "old", "back"] as const) {
    const run = await (await w.on("all", server)).ok("POST", "/refresh/run");
    expect([server, run.state, run.tabs.length]).toEqual([server, "ok", policy.status.tabs.length]);
    const now = await (await w.on("all", server)).ok("GET", "/refresh");
    expect([now.mode, now.enabled, now.schedule]).toEqual(["scheduled", true, policy.schedule]);
    expect(now.next_run_at).toBe(policy.next_run_at);
    if (server === "new") expect((await (await w.on("all", "new")).ops("s1", { op: "set", r: 9, c: 0, input: "x" })).status).toBe(200);
  }
  await w.old.ok("PUT", "/refresh", { mode: "on_open", schedule: null, enabled: true });
  await w.done();
});

test("a schedule set before the upgrade fires at its time on the new server, as its owner", async () => {
  const w = await made("schedule");
  const at = new Date(Date.now() + 75_000);
  const policy = await w.old.ok("PUT", "/refresh", { mode: "scheduled", schedule: { cadence: "hourly", minute: at.getUTCMinutes(), hour: null, weekday: null, timezone: "UTC" }, enabled: true });
  expect(policy.next_run_at).not.toBeNull();
  const status = async () => (await (await w.on("all", "new")).ok("GET", "/refresh")).status;
  await expect.poll(async () => (await status()).via, { timeout: 180_000, intervals: [3_000] }).toBe("schedule");
  expect(await status()).toMatchObject({ state: "ok" });
  expect((await w.old.doc()).schema, "a refresh does not move the workbook either").toBe(1);
  await w.old.ok("PUT", "/refresh", { mode: "on_open", schedule: null, enabled: true });
  await w.done();
});

test("a file of a tab from before is the same after the upgrade", async () => {
  const w = await made("export");
  const file = async (server: Server, key: string, format: "csv" | "xlsx") => {
    const o = await w.on("north", server);
    const { session } = await o.ok("POST", `/tabs/${key}/open`);
    let job = await o.ok("POST", `/tabs/${key}/export`, { format, scope: "tab", session });
    await expect.poll(async () => (job = await o.ok("GET", `/exports/${job.id}`)).state, { timeout: 60_000 }).toBe("done");
    const reply = await o.api.ctx.get(`${urlOf(server)}${SHEETS}/${w.id}/exports/${job.id}/file`);
    expect(reply.status()).toBe(200);
    return reply.body();
  };
  const was = { rows: readCsv(await file("old", "t1", "csv")), notes: readXlsx(await file("old", "s1", "xlsx")) };
  expect(was.rows.length).toBe(expected("north").rows + 1);
  const same = async (server: Server) => {
    expect(readCsv(await file(server, "t1", "csv")), server).toEqual(was.rows);
    expect([...readXlsx(await file(server, "s1", "xlsx"))], server).toEqual([...was.notes]);
  };
  await same("new");
  expect((await (await w.on("all", "new")).ops("s1", { op: "set", r: 0, c: 9, input: "" })).status).toBe(200);
  await same("new");
  await same("back");
  await w.done();
});

test("a version from before: read and restored at 2 nothing is missing; restored at 1 the workbook is format 1 again", async () => {
  const w = await made("version");
  const v = (await w.old.ok("GET")).version as number;
  const all = await w.on("all", "new");
  const host = await all.sheetOf("t3");
  expect((await all.ops(host, { op: "object_delete", id: "t3" })).status).toBe(200);
  await all.ok("PUT", "", { doc: { ...(await all.doc()), tabs: (await all.doc()).tabs.filter((t: Json) => t.key !== host) } }, { "If-Match": await all.etag() });
  const versions = (await all.ok("GET", "/versions")) as Json;
  const first = Math.min(...(versions.items ?? versions).map((x: Json) => x.version));
  expect(first, "the version from before is kept").toBeLessThanOrEqual(v);
  const seen = await all.ok("GET", `/versions/${first}`);
  expect(seen.doc.schema).toBe(2);
  expect(seen.doc.tabs.flatMap((t: Json) => (t.objects ?? []).map((o: Json) => o.id))).toEqual(["t1", "t2", "t3", "t4"]);
  await all.ok("POST", `/versions/${first}/restore`);
  expect(await all.chart()).toEqual(expected("all").chart);
  // The way back for one workbook.
  expect((await all.ops("s1", { op: "set", r: 9, c: 0, input: "x" })).status).toBe(200);
  expect((await w.old.doc()).schema).toBe(2);
  const back = await w.on("all", "back");
  await back.ok("POST", `/versions/${first}/restore`);
  const doc = await w.old.doc();
  expect(doc.schema).toBe(1);
  expect(doc.tabs.map((t: Json) => t.kind)).toEqual(["data", "sheet", "pivot", "chart", "chart"]);
  expect(await back.chart()).toEqual(expected("all").chart);
  await w.done();
});

test("back at 1: a workbook of format 1 works as before, one of format 2 opens, draws and saves", async ({ browser }) => {
  const [one, two] = [await made("back one"), await made("back two")];
  expect((await (await two.on("all", "new")).ops("s1", { op: "set", r: 9, c: 0, input: "x" })).status).toBe(200);
  for (const [w, format] of [[one, 1], [two, 2]] as const) {
    const { page, close } = await visit(browser, "all", w.id, "back");
    await show(page, "Hours chart");
    const area = format === 1 ? page.getByTestId("chart-preview") : page.locator('[data-object-id="t3"]');
    await expect(area.locator('[aria-label^="Bar chart"]').first()).toBeVisible({ timeout: 60_000 });
    await show(page, "Notes");
    await type(page, "A5", "back at 1");
    await expect.poll(async () => w.old.cell([4, 0]), { timeout: 30_000 }).toBe("back at 1");
    const doc = await w.old.doc();
    expect(doc.schema).toBe(format);
    expect(await whole(await w.on("all", "back"), "all")).toEqual(expected("all"));
    await close();
    await w.done();
  }
});

for (const ui of ["new", "old"] as const) {
  test(`a rolling update: the ${ui} screen is answered by the old and the new server in turn, and what is typed is saved or listed`, async ({ browser }) => {
    const w = await made(`rolling ${ui}`);
    let n = 0;
    const { page, go, moveTo, close } = await visit(browser, "all", w.id, () => (n++ % 2 === 0 ? "old" : "new"), ui);
    await show(page, "Notes");
    const texts = Array.from({ length: 8 }, (_, i) => `row ${i + 5}`);
    for (const [i, text] of texts.entries()) await type(page, `A${i + 5}`, text);
    const kept = async () => {
      const cells = (await (await w.on("all", "new")).ok("POST", "/tabs/s1/open")).sheet.cells;
      const page_ = (await page.locator("body").textContent()) ?? "";
      return texts.filter((t) => !cells.some((c: Json) => c.v.v === t) && !page_.includes(t));
    };
    await expect.poll(kept, { timeout: 60_000, message: "neither saved nor listed" }).toEqual([]);
    // The roll is over: a reload, and everything goes on.
    moveTo("new");
    await go();
    await show(page, "Notes");
    await type(page, "A20", "after the roll");
    await expect.poll(async () => (await w.on("all", "new")).cell([19, 0]), { timeout: 30_000 }).toBe("after the roll");
    await close();
    expect(await whole(await w.on("all", "new"), "all")).toEqual(expected("all"));
    await w.done();
  });
}

test("a rolling update: a renamed tab that reaches an old server is refused, said, kept, and saved after the reload", async ({ browser }) => {
  const w = await made("rolling rename");
  const { page, moveTo, close } = await visit(browser, "all", w.id, "new");
  moveTo("old");
  const refused = page.waitForResponse((r) => r.request().method() === "PUT" && r.url().endsWith(`/sheets/${w.id}`));
  await page.getByRole("tab", { name: "Notes", exact: true }).dblclick();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("Plan");
  await page.keyboard.press("Enter");
  const reply = await refused;
  expect([reply.status(), (await reply.json()).code]).toEqual([409, "doc_schema"]);
  expect(await w.old.doc(), "nothing was stored").toMatchObject({ schema: 1, tabs: [{ name: "Staff" }, { name: "Notes" }, {}, {}, {}] });
  await expect(page.getByText(/kept as an unsaved copy/)).toBeVisible({ timeout: 30_000 });
  moveTo("new");
  await page.getByRole("button", { name: "Reload", exact: true }).click();
  await expect(page.getByRole("tab", { name: "Notes", exact: true })).toBeVisible({ timeout: 30_000 });
  await page.getByRole("menuitem", { name: "File", exact: true }).click();
  await page.getByRole("menuitem", { name: "Version history" }).click();
  await page.getByRole("button", { name: "Restore unsaved copy" }).click();
  await expect.poll(async () => (await w.old.doc()).tabs[1].name, { timeout: 30_000 }).toBe("Plan");
  expect(await whole(await w.on("all", "new"), "all")).toEqual(expected("all"));
  await close();
  await w.done();
});
