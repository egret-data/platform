#!/usr/bin/env node
// E2E ONLY. API-level rights check for Egret Sheets (R5 S1 Task E1, API half) on the demo stack,
// against the fixture `seed.sh` makes (README.md next to this file): per viewer, every Sheets data
// route (open, window, count, summary, edge, refresh) must answer with that viewer's rows only and
// that viewer's masks applied, the no-access user gets 403 source_forbidden, a session token works
// for the viewer it was issued to only, and open/refresh leave audit rows.
//
//   just demo-sheets-e2e-api            (after just demo-sheets-e2e-seed)
//
// Prints one PASS/FAIL/MISSING line per check, then a per-user table; exits 1 on any FAIL or MISSING.
// MISSING is a route answering 501 not_implemented (behaviour not built on this branch yet), or a
// check that needs a session token when open issued none; ALLOW_MISSING=1 reports those without
// failing the run.
// Env: BASE (else DEMO_URL, else http://egret.localtest.me:$DEMO_PORT), WS (default "default"),
// ENGINE (default "sheets-e2e"), VERBOSE=1 prints each request.
// Public demo credentials only (admin from demo.env, fixture users' password from README.md).
// Nothing is printed that is not already public: no tokens, no cookies.

const BASE = process.env.BASE ?? process.env.DEMO_URL ?? `http://egret.localtest.me:${process.env.DEMO_PORT ?? "8080"}`;
const WS = process.env.WS ?? "default";
const ENGINE = process.env.ENGINE ?? "sheets-e2e";
const ADMIN_EMAIL = process.env.EGRET_ADMIN_EMAIL ?? "admin@egret.local";
const ADMIN_PASSWORD = process.env.EGRET_ADMIN_PASSWORD ?? "Admin12345!";
const FIXTURE_PASSWORD = "Sheets-e2e-1!"; // DEMO ONLY, public (README.md)
const ALLOW_MISSING = process.env.ALLOW_MISSING === "1";
const VERBOSE = process.env.VERBOSE === "1";
const CATALOG = "demo_warehouse", SCHEMA = "sheets_e2e", TABLE = "orders";
const TAB = "t1";
const RAW_EMAIL = /^customer\d+@example\.com$/;

// ---- expected numbers, from the seed's generator (seed.sh): id 1..1e6, region by id % 10,
// amount = ((id * 37) % 100000) / 100. Kept in cents as BigInt.
function expected() {
  const by = { east: { n: 0, sum: 0n, min: null, max: null }, west: { n: 0, sum: 0n, min: null, max: null } };
  for (let id = 1; id <= 1_000_000; id++) {
    const r = id % 10 < 3 ? "east" : id % 10 < 5 ? "west" : null;
    if (!r) continue;
    const c = BigInt((id * 37) % 100000);
    const e = by[r];
    e.n++; e.sum += c;
    if (e.min === null || c < e.min) e.min = c;
    if (e.max === null || c > e.max) e.max = c;
  }
  return by;
}
const cents = (s) => {
  // "123.40" / "123.4" / "123" → 12340n; null stays null.
  if (s == null) return null;
  const neg = s.startsWith("-");
  const [i, f = ""] = (neg ? s.slice(1) : s).split(".");
  const v = BigInt(i) * 100n + BigInt((f + "00").slice(0, 2));
  return neg ? -v : v;
};

// ---- tiny cookie-jar HTTP client per user ----
class Client {
  constructor(label) { this.label = label; this.cookies = new Map(); }
  async req(method, path, body) {
    const headers = { "content-type": "application/json" };
    if (this.cookies.size) headers.cookie = [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; ");
    const csrf = this.cookies.get("egret_csrf");
    if (csrf) headers["X-Egret-CSRF"] = csrf;
    const res = await fetch(BASE + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    for (const c of res.headers.getSetCookie?.() ?? []) {
      const [kv] = c.split(";");
      const i = kv.indexOf("=");
      this.cookies.set(kv.slice(0, i).trim(), kv.slice(i + 1).trim());
    }
    const text = await res.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch { json = { raw: text.slice(0, 200) }; }
    if (VERBOSE) console.error(`  ${this.label} ${method} ${path} -> ${res.status}`);
    return { status: res.status, body: json, headers: res.headers };
  }
  async login(email, password) {
    const r = await this.req("POST", "/api/auth/login", { email, password });
    if (r.status !== 200) throw new Error(`login ${email} -> ${r.status}`);
    const me = await this.req("GET", "/api/auth/me");
    this.userId = me.body?.user_id ?? me.body?.id ?? null;
    return this;
  }
  // POST that retries while the boundary index builds (202 + Retry-After).
  async post202(path, body, tries = 90) {
    for (let i = 0; i < tries; i++) {
      const r = await this.req("POST", path, body);
      if (r.status !== 202) return r;
      await new Promise((ok) => setTimeout(ok, 1000 * Number(r.headers.get("retry-after") ?? 2)));
    }
    return { status: 202, body: { error: "still building after retries" } };
  }
}

// ---- results ----
const results = [];
const table = {};
function record(user, check, status, detail = "") {
  results.push({ user, check, status, detail });
  console.log(`${status.padEnd(7)} ${user}: ${check}${detail ? ` — ${detail}` : ""}`);
}
function check(user, name, ok, detail) { record(user, name, ok ? "PASS" : "FAIL", detail); return ok; }
function cell(user, col, v) { (table[user] ??= {})[col] = v; }
// A 501 from a route is "behaviour missing", reported separately from a wrong answer.
function missing(user, name, r) {
  if (r.status === 501) { record(user, name, "MISSING", `501 ${r.body?.code ?? ""}`); return true; }
  return false;
}
const brief = (r) => `${r.status} ${r.body?.code ?? ""} ${r.body?.error ? String(r.body.error).slice(0, 120) : ""}`.trim();

// ---- main ----
const EXP = expected();
const START = new Date(Date.now() - 5_000).toISOString();
const admin = await new Client("admin").login(ADMIN_EMAIL, ADMIN_PASSWORD);
const ws = (await admin.req("GET", "/api/admin/workspaces")).body;
const wsId = (Array.isArray(ws) ? ws : ws?.items ?? []).find((w) => w.slug === WS)?.id;
const dbs = (await admin.req("GET", `/api/ws/${WS}/databases`)).body ?? [];
const db = (Array.isArray(dbs) ? dbs : dbs.items ?? []).find((d) => d.name === ENGINE);
if (!wsId || !db) {
  console.error(`fixture not found: workspace ${WS} ${wsId ? "ok" : "missing"}, database ${ENGINE} ${db ? "ok" : "missing"} (run just demo-sheets-e2e-seed)`);
  process.exit(2);
}
const sheets = `/api/v1/ws/${WS}/sheets`;
const doc = {
  schema: 1,
  active_tab: TAB,
  tabs: [{ key: TAB, name: "orders", kind: "data",
    source: { type: "table", database_id: db.id, catalog: CATALOG, schema: SCHEMA, table: TABLE } }],
};

const users = {
  east: await new Client("sheet_east").login("sheet_east@egret.local", FIXTURE_PASSWORD),
  west: await new Client("sheet_west").login("sheet_west@egret.local", FIXTURE_PASSWORD),
  none: await new Client("sheet_none").login("sheet_none@egret.local", FIXTURE_PASSWORD),
};
const mark = Date.now().toString(36);
const opened = {}; // region -> { wb, session, columns }
const workbooks = [];

for (const [region, c] of Object.entries(users)) {
  const u = c.label;
  const exp = EXP[region];
  // 1. Create a workbook on the seeded table (each user their own; the doc is not data).
  const cr = await c.req("POST", sheets, { name: `e1-api-${region}-${mark}`, doc });
  if (!check(u, "create workbook", cr.status === 201 || cr.status === 200, brief(cr))) continue;
  const wb = cr.body.id;
  workbooks.push({ c, wb });

  // 2. Open.
  const op = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/open`);
  if (region === "none") {
    check(u, "open → 403 source_forbidden", op.status === 403 && op.body?.code === "source_forbidden", brief(op));
    cell(u, "open", `${op.status} ${op.body?.code ?? ""}`);
    // Without a session, the data routes must refuse too (no rows, no counts).
    const w = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/window`, { offset: 0, limit: 50 });
    check(u, "window (no session) → 403", w.status === 403 && !w.body?.rows, brief(w));
    const n = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/count`, {});
    check(u, "count (no session) → 403", n.status === 403 && n.body?.total === undefined, brief(n));
    const s = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/summary`, { column: "amount", rows: "all" });
    check(u, "summary (no session) → 403", s.status === 403 && s.body?.sum === undefined, brief(s));
    cell(u, "window/count/summary", `${w.status}/${n.status}/${s.status}`);
    continue;
  }
  if (!check(u, "open → 200", op.status === 200, brief(op))) continue;
  const session = op.body.session;
  const columns = op.body.columns.map((x) => x.id);
  const col = (name) => columns.indexOf(name);
  const emailMeta = op.body.columns.find((x) => x.id === "customer_email");
  check(u, "open: session issued (Iceberg snapshot pinned)", op.body.pinned === true && typeof session === "string", `pinned=${op.body.pinned}`);
  if (region === "east") check(u, "open: customer_email column flagged masked", emailMeta?.masked === true, `masked=${emailMeta?.masked}`);
  opened[region] = { wb, session, columns };

  // 3. Count.
  const n = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/count`, { session });
  check(u, `count = ${exp.n}`, n.status === 200 && n.body.total === exp.n, brief(n) + ` total=${n.body?.total}`);
  cell(u, "count", n.body?.total ?? brief(n));

  // 4. Window: first screen.
  const regionOk = (rows) => rows.every((r) => r[col("region")]?.v === region);
  const emailsOf = (rows) => rows.map((r) => r[col("customer_email")]?.v);
  const emailOk = (rows) => region === "east"
    ? emailsOf(rows).every((e) => typeof e === "string" && !RAW_EMAIL.test(e) && !e.includes("@"))
    : emailsOf(rows).every((e) => RAW_EMAIL.test(e));
  const w0 = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/window`, { offset: 0, limit: 200, session });
  if (check(u, "window first screen → 200", w0.status === 200 && w0.body.rows?.length > 0, brief(w0) + ` rows=${w0.body?.rows?.length}`)) {
    check(u, `window first screen: only region=${region}`, regionOk(w0.body.rows));
    check(u, `window first screen: customer_email ${region === "east" ? "masked" : "clear"}`, emailOk(w0.body.rows),
      `e.g. ${emailsOf(w0.body.rows).slice(0, 1)}`);
    cell(u, "window[0]", `${w0.body.rows.length} rows, region=${region}, email ${emailsOf(w0.body.rows)[0]}`);
  }

  // 5. Window: far offset (past the first screen, near the viewer's last row).
  const far = exp.n - 100;
  const wf = await c.post202(`${sheets}/${wb}/tabs/${TAB}/window`, { offset: far, limit: 100, session });
  if (!missing(u, `window offset ${far}`, wf)) {
    if (check(u, `window offset ${far} → 100 rows`, wf.status === 200 && wf.body.rows?.length === 100, brief(wf) + ` rows=${wf.body?.rows?.length}`)) {
      check(u, `window offset ${far}: only region=${region}`, regionOk(wf.body.rows));
      check(u, `window offset ${far}: customer_email ${region === "east" ? "masked" : "clear"}`, emailOk(wf.body.rows));
    }
    // Past the viewer's last row there is nothing, even though the table has 1M rows.
    const wp = await c.post202(`${sheets}/${wb}/tabs/${TAB}/window`, { offset: exp.n, limit: 50, session });
    check(u, `window offset ${exp.n} (past viewer's end) → 0 rows`, wp.status === 200 && wp.body.rows?.length === 0, brief(wp) + ` rows=${wp.body?.rows?.length}`);
    cell(u, "window[far]", wf.status === 200 ? `${wf.body.rows.length} rows, past-end ${wp.body?.rows?.length ?? wp.status}` : brief(wf));
  } else cell(u, "window[far]", "501 (B5)");

  // 6. Summary: numeric column over all rows = this viewer's rows only.
  const sa = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/summary`, { session, column: "amount", rows: "all" });
  if (check(u, "summary amount (all) → 200", sa.status === 200, brief(sa))) {
    check(u, `summary amount: count=${exp.n}`, sa.body.count === exp.n, `count=${sa.body.count}`);
    check(u, `summary amount: sum = viewer's rows`, cents(sa.body.sum) === exp.sum, `sum=${sa.body.sum} want ${exp.sum / 100n}.${String(exp.sum % 100n).padStart(2, "0")}`);
    check(u, `summary amount: min/max = viewer's rows`, cents(sa.body.min) === exp.min && cents(sa.body.max) === exp.max, `min=${sa.body.min} max=${sa.body.max}`);
    cell(u, "summary amount", `n=${sa.body.count} sum=${sa.body.sum}`);
  }
  // 7. Summary on the masked column: all rows and a row range; no raw value may come back. The
  // contract answers null aggregates for non-numeric values, so for this varchar column sum, avg,
  // min and max must all be null for every viewer (a raw or masked string there is a contract break,
  // and a raw one a leak), and count is the viewer's non-null values.
  const noRaw = (b) => [b.sum, b.avg, b.min, b.max].every((v) => v == null || (!RAW_EMAIL.test(v) && !String(v).includes("@")));
  const allNull = (b) => [b.sum, b.avg, b.min, b.max].every((v) => v == null);
  for (const rows of ["all", { from: 0, to: 1000 }]) {
    const label = rows === "all" ? "all" : "rows 0..1000";
    const se = await c.post202(`${sheets}/${wb}/tabs/${TAB}/summary`, { session, column: "customer_email", rows });
    if (missing(u, `summary customer_email (${label})`, se)) continue;
    if (!check(u, `summary customer_email (${label}) → 200`, se.status === 200, brief(se))) continue;
    if (region === "east") {
      check(u, `summary customer_email (${label}): no raw value in sum/avg/min/max`, noRaw(se.body), `min=${se.body.min} max=${se.body.max}`);
    }
    check(u, `summary customer_email (${label}): non-numeric → null aggregates`, allNull(se.body), `sum=${se.body.sum} min=${se.body.min} max=${se.body.max}`);
    const wantN = rows === "all" ? exp.n : 1000;
    check(u, `summary customer_email (${label}): count = ${wantN}`, se.body.count === wantN, `count=${se.body.count}`);
    if (rows === "all") cell(u, "summary email", `min=${se.body.min} max=${se.body.max}`);
  }

  // 8. Edge: Ctrl+Down near the end lands on the viewer's last row, not the table's.
  const e = await c.post202(`${sheets}/${wb}/tabs/${TAB}/edge`, { session, column: "region", from_row: exp.n - 10, dir: "down" });
  if (!missing(u, "edge down", e)) {
    check(u, `edge down from ${exp.n - 10} → ${exp.n - 1}`, e.status === 200 && e.body.row === exp.n - 1, brief(e) + ` row=${e.body?.row}`);
    cell(u, "edge", e.body?.row ?? brief(e));
  }

  // 9. Refresh: new session, still the viewer's rows.
  const rf = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/refresh`);
  if (check(u, "refresh → 200", rf.status === 200, brief(rf))) {
    check(u, "refresh: new session issued", typeof rf.body.session === "string", `pinned=${rf.body.pinned}`);
    opened[region].session = rf.body.session ?? null;
    const n2 = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/count`, { session: rf.body.session ?? undefined });
    check(u, `count after refresh = ${exp.n}`, n2.status === 200 && n2.body.total === exp.n, `total=${n2.body?.total}`);
  }
}

// ---- negative cases: cross-viewer sessions and workbooks ----
const DATA_ROUTES = [["window", { offset: 0, limit: 50 }], ["count", {}], ["summary", { column: "amount", rows: "all" }], ["edge", { column: "region", from_row: 0, dir: "down" }]];
const noData = (r) => r.body?.rows === undefined && r.body?.total === undefined && r.body?.sum === undefined && r.body?.row === undefined;
// The admin sees all 1M rows, so a session that carried its issuer's identity would show as 1M here.
{
  const cr = await admin.req("POST", sheets, { name: `e1-api-admin-${mark}`, doc });
  const wb = cr.body?.id;
  if (wb) workbooks.push({ c: admin, wb });
  const op = wb ? await admin.req("POST", `${sheets}/${wb}/tabs/${TAB}/open`) : cr;
  if (check("admin", "open → 200 with a pinned session", op.status === 200 && typeof op.body.session === "string", brief(op) + ` pinned=${op.body?.pinned}`)) {
    for (const region of ["east", "west", "none"]) {
      const c = users[region];
      for (const [route, body] of DATA_ROUTES) {
        const r = await c.req("POST", `${sheets}/${wb}/tabs/${TAB}/${route}`, { ...body, session: op.body.session });
        check(c.label, `${route} with admin's session on admin's workbook → 403 session_forbidden, no data`,
          r.status === 403 && noData(r), brief(r));
      }
    }
  }
}
if (opened.east && opened.west) {
  const pairs = [["east", "west"], ["west", "east"]];
  for (const [a, b] of pairs) {
    const c = users[a], u = c.label, B = opened[b], A = opened[a];
    if (!B.session) {
      record(u, `${b}'s session on ${b}'s / own workbook`, "MISSING", `open issued ${b} no session (not pinned), nothing to replay`);
    } else {
      // a) A presents B's session on B's workbook: the session is B's, so no data.
      for (const [route, body] of DATA_ROUTES) {
        const r = await c.req("POST", `${sheets}/${B.wb}/tabs/${TAB}/${route}`, { ...body, session: B.session });
        check(u, `${route} with ${b}'s session on ${b}'s workbook → 403/404, no data`, [403, 404].includes(r.status) && noData(r), brief(r));
      }
      // b) A presents B's session on A's own workbook: wrong workbook and wrong viewer.
      const r2 = await c.req("POST", `${sheets}/${A.wb}/tabs/${TAB}/count`, { session: B.session });
      check(u, `count with ${b}'s session on own workbook → 400/403, no data`, [400, 403].includes(r2.status) && noData(r2), brief(r2));
    }
    // c) A opens B's workbook directly (workspace role lets A read the doc): the data is still A's.
    const op = await c.req("POST", `${sheets}/${B.wb}/tabs/${TAB}/open`);
    if (op.status === 200) {
      const n = await c.req("POST", `${sheets}/${B.wb}/tabs/${TAB}/count`, { session: op.body.session ?? undefined });
      check(u, `open ${b}'s workbook → own rows only (count ${EXP[a].n})`, n.status === 200 && n.body.total === EXP[a].n, `total=${n.body?.total}`);
      const w = await c.req("POST", `${sheets}/${B.wb}/tabs/${TAB}/window`, { offset: 0, limit: 100, session: op.body.session ?? undefined });
      const ri = op.body.columns.findIndex((x) => x.id === "region");
      check(u, `window on ${b}'s workbook → only region=${a}`, w.status === 200 && w.body.rows.every((row) => row[ri]?.v === a), brief(w));
    } else {
      check(u, `open ${b}'s workbook → 403/404 (no data)`, [403, 404].includes(op.status), brief(op));
    }
  }
  // d) The no-access user on east's workbook (with east's session when there is one).
  const r = await users.none.req("POST", `${sheets}/${opened.east.wb}/tabs/${TAB}/window`, { offset: 0, limit: 50, session: opened.east.session ?? undefined });
  check("sheet_none", `window on east's workbook${opened.east.session ? " with east's session" : ""} → 403/404, no data`, [403, 404].includes(r.status) && noData(r), brief(r));
  const r3 = await users.none.req("POST", `${sheets}/${opened.east.wb}/tabs/${TAB}/count`, {});
  check("sheet_none", "count on east's workbook, no session → 403", r3.status === 403 && r3.body?.total === undefined, brief(r3));
}

// ---- audit: open and refresh rows for each viewer who opened ----
async function auditRows(action) {
  const out = [];
  let cursor = null;
  for (let i = 0; i < 10; i++) {
    const q = new URLSearchParams({ action, workspace: wsId, from: START, limit: "200" });
    if (cursor) q.set("cursor", cursor);
    const r = await admin.req("GET", `/api/control-plane/audit?${q}`);
    if (r.status !== 200) return { error: brief(r) };
    out.push(...r.body.entries);
    cursor = r.body.next_cursor ?? r.body.nextCursor;
    if (!cursor) break;
  }
  return out;
}
for (let attempt = 0; attempt < 10; attempt++) {
  const [opens, refreshes] = [await auditRows("sheet.open"), await auditRows("sheet.refresh")];
  const ok = (rows, region) => Array.isArray(rows) && rows.some((e) => e.actorUserId === users[region].userId && e.resourceId === opened[region]?.wb);
  const done = ["east", "west"].every((r) => !opened[r] || (ok(opens, r) && ok(refreshes, r)));
  if (done || attempt === 9) {
    for (const region of ["east", "west"]) {
      if (!opened[region]) continue;
      const u = users[region].label;
      check(u, "audit row sheet.open", ok(opens, region), opens.error ?? "");
      check(u, "audit row sheet.refresh", ok(refreshes, region), refreshes.error ?? "");
      cell(u, "audit open/refresh", `${ok(opens, region) ? "yes" : "no"}/${ok(refreshes, region) ? "yes" : "no"}`);
    }
    break;
  }
  await new Promise((r) => setTimeout(r, 1000));
}

// ---- cleanup: the workbooks this run made (trash, then delete) ----
for (const { c, wb } of workbooks) {
  await c.req("POST", `${sheets}/${wb}/trash`);
  await c.req("DELETE", `${sheets}/${wb}`);
}

// ---- report ----
console.log("\nPer-user results");
for (const [u, cols] of Object.entries(table)) console.log(`  ${u}: ${Object.entries(cols).map(([k, v]) => `${k}=${v}`).join(" | ")}`);
const fails = results.filter((r) => r.status === "FAIL").length;
const miss = results.filter((r) => r.status === "MISSING").length;
const failed = results.filter((r) => r.status === "FAIL");
if (failed.length) console.log(`\nFailed checks:\n${failed.map((r) => `  ${r.user}: ${r.check} — ${r.detail}`).join("\n")}`);
const pass = results.filter((r) => r.status === "PASS").length;
console.log(`\n${pass} passed, ${fails} failed, ${miss} missing (501)${miss && ALLOW_MISSING ? " [allowed]" : ""}`);
process.exit(fails || (miss && !ALLOW_MISSING) ? 1 : 0);
