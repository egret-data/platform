import { execFileSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { request as pwRequest, type APIRequestContext, type Page, expect } from "@playwright/test";

/**
 * Helpers for the S3 Sheets specs (pivots, charts, dashboard tiles) against a REAL backend and the demo Trino.
 * Opt-in: EGRET_E2E_SHEETS_S3=1 on a stack seeded with `deploy/demo/sheets-e2e/seed-s3.sh` (its own engine and
 * database `sheets-e2e-s3`; contract in the README "S3" section). Totals come from the seed's own direct-SQL script (`totals-s3.sh`), run as each user.
 */
export const S3_ENABLED = process.env.EGRET_E2E_SHEETS_S3 === "1";
export const WS = process.env.EGRET_E2E_SHEETS_WS ?? "default";
export const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";
export const ADMIN = { email: process.env.EGRET_E2E_EMAIL ?? "admin@egret.local", password: process.env.EGRET_E2E_PASSWORD ?? "Admin12345!" };
/** DEMO ONLY, public (deploy/demo/sheets-e2e/README.md). */
export const FIXTURE_PASSWORD = process.env.EGRET_E2E_SHEETS_S3_PASSWORD ?? process.env.SHEETS_S3_PASSWORD ?? "Sheets-s3-e2e-1!";
/** The two viewers with different row filters on the S3 table. */
export const USERS = {
  a: { email: process.env.EGRET_E2E_SHEETS_S3_USER_A ?? "s3_east@egret.local", password: FIXTURE_PASSWORD },
  b: { email: process.env.EGRET_E2E_SHEETS_S3_USER_B ?? "s3_west@egret.local", password: FIXTURE_PASSWORD },
};
export const DATABASE = process.env.EGRET_E2E_SHEETS_S3_DATABASE ?? "sheets-e2e-s3";
export const S3_TABLE = {
  catalog: process.env.EGRET_E2E_SHEETS_S3_CATALOG ?? "demo_warehouse",
  schema: process.env.EGRET_E2E_SHEETS_S3_SCHEMA ?? "sheets_e2e_s3",
  table: process.env.EGRET_E2E_SHEETS_S3_TABLE ?? "s3_orders",
};

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const SEED_DIR = process.env.EGRET_E2E_SHEETS_S3_SEED_DIR ?? path.join(REPO, "deploy/demo/sheets-e2e");
const API = `/api/v1/ws/${WS}/sheets`;

export type Json = any;
export interface Reply {
  status: number;
  body: Json;
  etag: string | null;
}

/** One signed-in API client (its own cookie jar), the way a second browser would be. */
export class Api {
  private constructor(
    readonly ctx: APIRequestContext,
    readonly label: string,
  ) {}

  static async login(label: string, user: { email: string; password: string }): Promise<Api> {
    const ctx = await pwRequest.newContext({ baseURL: BASE, ignoreHTTPSErrors: process.env.EGRET_E2E_INSECURE_TLS === "1" });
    const res = await ctx.post("/api/auth/login", { data: user });
    expect(res.status(), `login ${user.email}`).toBe(200);
    return new Api(ctx, label);
  }

  private async csrf(): Promise<string> {
    const cookies = (await this.ctx.storageState()).cookies;
    return (cookies.find((c) => c.name === "__Host-egret_csrf") ?? cookies.find((c) => c.name === "egret_csrf"))?.value ?? "";
  }

  async call(method: "GET" | "POST" | "PUT" | "DELETE", url: string, body?: unknown, headers: Record<string, string> = {}): Promise<Reply> {
    const res = await this.ctx.fetch(url, {
      method,
      data: body === undefined ? undefined : body,
      headers: { "X-Egret-CSRF": await this.csrf(), ...headers },
    });
    const text = await res.text();
    let parsed: Json;
    try {
      parsed = text ? JSON.parse(text) : null;
    } catch {
      parsed = { raw: text.slice(0, 300) };
    }
    return { status: res.status(), body: parsed, etag: res.headers()["etag"] ?? null };
  }

  async databaseId(name: string): Promise<string> {
    const r = await this.call("GET", `/api/ws/${WS}/databases`);
    const rows: Json[] = Array.isArray(r.body) ? r.body : r.body.items;
    const db = rows.find((d) => d.name === name);
    if (!db) throw new Error(`database ${name} missing: run just demo-sheets-e2e-seed`);
    return db.id;
  }

  async createWorkbook(name: string, doc: Json): Promise<string> {
    const r = await this.call("POST", API, { name: `${name} ${Date.now().toString(36)}`, doc });
    expect(r.status, JSON.stringify(r.body)).toBe(201);
    return r.body.id;
  }

  async workbook(id: string): Promise<{ doc: Json; etag: string }> {
    const r = await this.call("GET", `${API}/${id}`);
    expect(r.status, JSON.stringify(r.body)).toBe(200);
    return { doc: r.body.doc, etag: r.etag! };
  }

  async putDoc(id: string, doc: Json, etag: string): Promise<Reply> {
    return this.call("PUT", `${API}/${id}`, { doc }, { "If-Match": etag });
  }

  open(id: string, tab: string) {
    return this.call("POST", `${API}/${id}/tabs/${tab}/open`);
  }

  refresh(id: string, tab: string) {
    return this.call("POST", `${API}/${id}/tabs/${tab}/refresh`);
  }

  vizRun(id: string, tab: string, session: string, draft?: Json) {
    return this.call("POST", `${API}/${id}/tabs/${tab}/viz/run`, { session, ...(draft ? { draft } : {}) });
  }

  /** Give a user Viewer on a workbook or dashboard (`kind` = `sheet` | `dashboard`). */
  async share(kind: "sheet" | "dashboard", id: string, email: string): Promise<void> {
    const r = await this.call("PUT", `/api/ws/${WS}/objects/${kind}/${id}/grants`, { principal_type: "user", principal_id: email, role: "ws_viewer" });
    expect(r.status, `share ${kind} ${id} with ${email}: ${JSON.stringify(r.body)}`).toBeLessThan(300);
  }

  async createDashboard(name: string): Promise<string> {
    const r = await this.call("POST", `/api/ws/${WS}/dashboards`, { name: `${name} ${Date.now().toString(36)}`, description: "" });
    expect(r.status, JSON.stringify(r.body)).toBeLessThan(300);
    return r.body.id;
  }

  dashboard(id: string) {
    return this.call("GET", `/api/ws/${WS}/dashboards/${id}`);
  }

  cardData(dashboardId: string, cardId: string) {
    return this.call("POST", `/api/ws/${WS}/dashboards/${dashboardId}/cards/${cardId}/data`, {});
  }

  trashDashboard(id: string) {
    return this.call("POST", `/api/ws/${WS}/dashboards/${id}/trash`);
  }

  trash(id: string) {
    return this.call("POST", `${API}/${id}/trash`);
  }

  dispose() {
    return this.ctx.dispose();
  }
}

export const tableSource = (databaseId: string, t: { catalog: string; schema: string; table: string }) => ({
  type: "table", database_id: databaseId, ...t,
});

// ---- viz docs (the same shape the pivot pane writes: Explore v2 params, `pivot.*` settings, `spec.filters` = []) ----

export interface PivotShape {
  rows: string[];
  cols: string[];
  metrics: string[];
  units?: Record<string, string>;
  filters?: Json[];
}

export function pivotViz(source: string, p: PivotShape): Json {
  const dims = [...p.rows, ...p.cols];
  return {
    source: { tab: source },
    viz_type: "pivot_table",
    params: {
      version: 2,
      spec: {
        metrics: p.metrics, dimensions: dims, columns: [], filters: [], orderby: [], row_limit: 10000,
        rollup_groups: [p.rows, p.cols].filter((g) => g.length > 0), temporal_units: p.units ?? {},
      },
      settings: {
        "pivot.rows": p.rows, "pivot.cols": p.cols, "pivot.metrics": p.metrics,
        "pivot.showRowTotals": true, "pivot.showColTotals": true, "pivot.condense": true,
      },
    },
    filters: p.filters ?? [],
  };
}

/** A chart tab's viz: `scalar` of one metric shows the grand total as one number (easy to read on a tile). */
export function chartViz(source: Json, vizType: string, metrics: string[], dims: string[] = []): Json {
  return {
    source,
    viz_type: vizType,
    params: {
      version: 2,
      spec: { metrics, dimensions: dims, columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} },
      // as the chart editor writes it: the editor reads its axes from `cartesian.*`, not from the spec
      settings: { "cartesian.yMetrics": metrics, ...(dims[0] ? { "cartesian.xAxis": dims[0] } : {}) },
    },
    filters: [],
  };
}

/**
 * The grand-total row of a viz/run answer: every `__grp_k` flag is non-zero (all dimensions rolled up), the shape
 * `s3_pivot_live.rs` reads. With no dimensions, the only row is the total.
 */
export function grandTotal(run: Json, metric: string): string {
  const names: string[] = run.columns.map((c: Json) => c.name);
  const at = names.indexOf(metric);
  expect(at, `no column ${metric} in ${names.join(",")}`).toBeGreaterThanOrEqual(0);
  const flags = names.map((n, i) => (n.startsWith("__grp_") ? i : -1)).filter((i) => i >= 0);
  const rows: Json[][] = run.rows;
  const grand = flags.length === 0 ? rows : rows.filter((r) => flags.every((i) => Number(r[i]) !== 0));
  expect(grand.length, `exactly one grand-total row in ${JSON.stringify(rows.slice(0, 3))}`).toBe(1);
  return String(grand[0]![at]);
}

/** The exact sum of one metric over every row (a chart with no rollups), as cents. */
export function sumRows(run: Json, metric: string): bigint {
  const at = run.columns.map((c: Json) => c.name).indexOf(metric);
  expect(at, `no column ${metric}`).toBeGreaterThanOrEqual(0);
  return (run.rows as Json[][]).reduce((acc, r) => acc + cents(r[at]), 0n);
}

/** `{ dimValue: cents }` of a one-dimension chart answer; a NULL dimension is keyed "(blank)" like the seed. */
export function byDim(run: Json, dim: string, metric: string): Record<string, bigint> {
  const names: string[] = run.columns.map((c: Json) => c.name);
  const d = names.indexOf(dim), m = names.indexOf(metric);
  const out: Record<string, bigint> = {};
  for (const r of run.rows as Json[][]) out[r[d] === null || r[d] === "" ? "(blank)" : String(r[d])] = cents(r[m]);
  return out;
}

/** "12345.50" and 12345.5 compare equal; exact to the cent. */
export const cents = (v: unknown): bigint => {
  const s = String(v).trim();
  const neg = s.startsWith("-");
  const [i, f = ""] = s.replace("-", "").split(".");
  const c = BigInt(i || "0") * 100n + BigInt((f + "00").slice(0, 2));
  return neg ? -c : c;
};

// ---- seed scripts (Egret Backend DS 2, deploy/demo/sheets-e2e/*-s3.sh) ----

function runSeed(script: string): string {
  return execFileSync("bash", [path.join(SEED_DIR, script)], { cwd: REPO, encoding: "utf8", timeout: 600_000, stdio: ["ignore", "pipe", "inherit"] });
}

/** The last `WORD {json}` line a seed script prints (counts.sh prints `EXPECTED {…}`). */
export function lastJsonLine(out: string): Json {
  const lines = out.trim().split("\n").reverse();
  for (const l of lines) {
    const m = /^(?:[A-Z_]+\s+)?(\{.*\})\s*$/.exec(l.trim());
    if (m) return JSON.parse(m[1]!);
  }
  throw new Error(`no JSON line in seed output:\n${out.slice(-500)}`);
}

/**
 * Direct-SQL totals per login email for the exit pivot (status = paid): `{ grand: string, count: number }`.
 * Accepts `{ totals: { email: {...} } }`, `{ email: {...} }` or `{ grand: { email }, count: { email } }`.
 */
export function totalsFor(json: Json, email: string): { grand: string; count?: number } {
  const t = json.users ?? json.totals ?? json;
  if (t[email] !== undefined) {
    const v = t[email];
    if (typeof v !== "object") return { grand: String(v) };
    const count = v.paid_rows ?? v.count;
    return { grand: String(v.grand_total ?? v.grand ?? v.sum ?? v.total), count: count === undefined ? undefined : Number(count) };
  }
  if (t.grand?.[email] !== undefined) return { grand: String(t.grand[email]), count: t.count?.[email] === undefined ? undefined : Number(t.count[email]) };
  throw new Error(`no totals for ${email} in ${JSON.stringify(json).slice(0, 400)}`);
}

export const seed = {
  totals: () => lastJsonLine(runSeed("totals-s3.sh")),
  more: () => runSeed("seed-more-s3.sh"),
  /** The no-values check: `sheets.*` and `dashboard_cards` hold no evaluated value; exits non-zero otherwise. */
  noValues: () => runSeed(process.env.EGRET_E2E_SHEETS_S3_NO_VALUES ?? "check-no-values-s3.sh"),
};

/** Sign the browser in as a user through the real login form. */
export async function loginAs(page: Page, user: { email: string; password: string }): Promise<void> {
  const cfg = page.waitForResponse((r) => r.url().includes("/api/auth/config") && r.ok(), { timeout: 15_000 });
  await page.goto("/login");
  await cfg;
  const toggle = page.getByRole("button", { name: "Admin sign-in (break-glass)" });
  if (await toggle.isVisible().catch(() => false)) await toggle.click();
  await page.getByPlaceholder("Email").fill(user.email);
  await page.getByPlaceholder("Password").fill(user.password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.waitForURL(/\/explore\/[^/]+\//, { timeout: 20_000 });
}

/**
 * Wait for the next viz/run answer of a tab (any tab when `tab` is empty) with 200, returning its JSON. A reply whose
 * body the browser already dropped (a run superseded by the next keypress) is skipped for the one after it.
 */
export async function nextRun(page: Page, tab: string, timeout = 60_000): Promise<Json> {
  let body: Json = null;
  await page.waitForResponse(
    async (r) => {
      if (!(r.url().includes(tab ? `/tabs/${tab}/viz/run` : "/viz/run") && r.request().method() === "POST" && r.status() === 200)) return false;
      try {
        body = await r.json();
        return true;
      } catch {
        return false;
      }
    },
    { timeout },
  );
  return body;
}

/** Selects a cell or a named object through the Name box. */
export async function goTo(page: Page, at: string): Promise<void> {
  const name = page.getByRole("textbox", { name: "Name box" });
  await name.fill(at);
  await name.press("Enter");
}
/** What a cell near the top left of the open sheet shows, as a screen reader finds it. */
export async function shownAt(page: Page, r: number, c: number): Promise<string> {
  const cell = page.locator(`[data-name="sheet-tab-grid"] > div canvas [role="row"][aria-rowindex="${r + 2}"] [role="gridcell"][aria-colindex="${c + 1}"]`).first();
  return ((await cell.count()) === 0 ? null : await cell.textContent()) ?? "";
}
