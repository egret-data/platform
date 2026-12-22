import { request as pwRequest, type APIRequestContext, type Page, expect } from "@playwright/test";

/**
 * Helpers for the S2 Sheets specs against a REAL backend and the demo Trino (opt-in, see sheets-s2-real.spec.ts).
 * The rights fixture comes from `just demo-sheets-e2e-seed` (deploy/demo/sheets-e2e/README.md).
 */
export const S2_ENABLED = process.env.EGRET_E2E_SHEETS_S2 === "1";
export const WS = process.env.EGRET_E2E_SHEETS_WS ?? "default";
export const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";
export const ADMIN = { email: process.env.EGRET_E2E_EMAIL ?? "admin@egret.local", password: process.env.EGRET_E2E_PASSWORD ?? "Admin12345!" };
/** DEMO ONLY, public (deploy/demo/sheets-e2e/README.md). */
export const FIXTURE_PASSWORD = "Sheets-e2e-1!";
export const USERS = {
  east: { email: "sheet_east@egret.local", password: FIXTURE_PASSWORD },
  west: { email: "sheet_west@egret.local", password: FIXTURE_PASSWORD },
  none: { email: "sheet_none@egret.local", password: FIXTURE_PASSWORD },
};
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

  async call(method: "GET" | "POST" | "PUT" | "DELETE", path: string, body?: unknown, headers: Record<string, string> = {}): Promise<Reply> {
    const res = await this.ctx.fetch(path, {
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

  /** A route that answers 202 while the boundary index builds. */
  async call202(method: "POST", path: string, body: unknown, tries = 60): Promise<Reply> {
    for (let i = 0; i < tries; i++) {
      const r = await this.call(method, path, body);
      if (r.status !== 202) return r;
      await new Promise((ok) => setTimeout(ok, 1000));
    }
    throw new Error(`${path} still building`);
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
    expect(r.status).toBe(200);
    return { doc: r.body.doc, etag: r.etag! };
  }

  open(id: string, tab: string) {
    return this.call("POST", `${API}/${id}/tabs/${tab}/open`);
  }

  /** Apply cell ops with the workbook's current ETag. */
  async ops(id: string, tab: string, session: string | null, ops: Json[], etag?: string): Promise<Reply> {
    const tag = etag ?? (await this.workbook(id)).etag;
    return this.call("POST", `${API}/${id}/tabs/${tab}/cells`, { session, ops }, { "If-Match": tag });
  }

  read(id: string, tab: string, session: string | null, range: Json) {
    return this.call("POST", `${API}/${id}/tabs/${tab}/cells/read`, { session, range });
  }

  async putDoc(id: string, doc: Json, etag: string, name?: string): Promise<Reply> {
    return this.call("PUT", `${API}/${id}`, { name, doc }, { "If-Match": etag });
  }

  settings() {
    return this.call("GET", `${API}/settings`);
  }
  putSettings(patch: Json) {
    return this.call("PUT", `${API}/settings`, patch);
  }
  trash(id: string) {
    return this.call("POST", `${API}/${id}/trash`);
  }
  dispose() {
    return this.ctx.dispose();
  }
}

export const ordersSource = (databaseId: string) => ({
  type: "table",
  database_id: databaseId,
  catalog: "demo_warehouse",
  schema: "sheets_e2e",
  table: "orders",
});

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

/** The text of a computed cell from a `cells/read` or `ops` reply. */
export const cellAt = (cells: Json[], r: number, c: number, tab?: string): Json | undefined =>
  cells.find((x) => x.r === r && x.c === c && (tab === undefined ? !x.tab : x.tab === tab));
