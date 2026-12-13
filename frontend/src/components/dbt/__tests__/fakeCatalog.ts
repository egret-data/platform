/**
 * Catalog routes of the in-memory dbt API (P4.5): list, node, history, tests, freshness, lineage and the
 * freshness snippet. Shapes follow `openapi.json` (the 501 stubs of #1082). The real server answers 501 until
 * P4.5 PR-B lands, so this fake is the only server the Catalog screens have been run against.
 */
import type { Reply } from "./fakeDbtServer";

const err = (status: number, code: string, error: string): Reply => ({ status, body: { error, code } });
type Rec = Record<string, any>;

export const CAT_ORDERS = "model.shop.marts.orders_enriched";
export const CAT_REVENUE = "model.shop.marts.revenue";
export const CAT_STG = "model.shop.staging.stg_orders";
export const CAT_SRC = "source.shop.raw.orders";
const REL = "00000000-0000-4000-8000-0000000000a1";
const RUN = (n: number) => `00000000-0000-4000-8000-0000000000${String(n).padStart(2, "0")}`;

export interface CatalogState {
  /** Replaces the answer of the list or of a node read (error and loading states). */
  listReply: Reply | null;
  nodeReply: Reply | null;
  snippetReply: Reply | null;
  historyReply: Reply | null;
  items: Rec[];
  /** Last `params` the list was asked with, for the filter tests. */
  lastList: Record<string, string[]>;
  snippetAsked: Rec[];
}

const item = (unique_id: string, over: Rec = {}): Rec => {
  const name = unique_id.split(".").pop()!;
  return {
    unique_id,
    name,
    resource_type: unique_id.startsWith("source.") ? "source" : "model",
    package: "shop",
    path: `models/${name}.sql`,
    schema: "marts",
    materialized: "table",
    owner: "data-team",
    group: null,
    tags: [],
    layer: "marts",
    has_contract: false,
    access: null,
    health: "ok",
    last_build: { status: "success", at: "2026-12-10T02:05:00Z", run_id: RUN(1), duration_s: 187, rows: 120450 },
    tests: { total: 6, failing: 0, warn: 0 },
    freshness: "fresh",
    trend_7d: [180, 190, 175, 200, 188, 192, 187],
    ...over,
  };
};

export function newCatalogState(): CatalogState {
  return { listReply: null, nodeReply: null, snippetReply: null, historyReply: null, items: [], lastList: {}, snippetAsked: [], };
}

export function seedCatalog(c: CatalogState) {
  c.items = [
    item(CAT_ORDERS, { materialized: "incremental", has_contract: true, health: "tests_failing", tests: { total: 9, failing: 2, warn: 1 }, trend_7d: [180, 190, 175, 200, 188, 300, 412], last_build: { status: "success", at: "2026-12-10T02:05:00Z", run_id: RUN(1), duration_s: 412, rows: 120450 } }),
    item(CAT_REVENUE, { owner: "finance", health: "late", freshness: "warn", trend_7d: [120, 118, 122, 119, 121, null, 96] }),
    item(CAT_STG, { schema: "staging", layer: "staging", materialized: "view", owner: "data-team", health: "failing", last_build: { status: "error", at: "2026-12-10T02:01:00Z", run_id: RUN(3), duration_s: 12, rows: null }, tests: { total: 3, failing: 0, warn: 0 }, trend_7d: [10, 11, 12, 10, 11, 12, 12] }),
    item(CAT_SRC, { resource_type: "source", materialized: null, schema: "raw", layer: null, owner: null, last_build: null, tests: { total: 0, failing: 0, warn: 0 }, freshness: "error", health: "late", trend_7d: [] }),
    item("seed.shop.country_codes", { resource_type: "seed", materialized: "seed", layer: null, schema: "seeds", owner: null, freshness: "not_configured", health: "ok", trend_7d: [1, 1, 1, 1, 1, 1, 1] }),
  ];
}

const matches = (it: Rec, q: URLSearchParams) => {
  const text = q.get("q")?.toLowerCase();
  if (text && !it.name.toLowerCase().includes(text) && !(it.owner ?? "").toLowerCase().includes(text)) return false;
  const types = q.getAll("type");
  if (types.length && !types.includes(it.resource_type)) return false;
  const st = q.getAll("status");
  if (st.length && !st.includes(it.health)) return false;
  if (q.get("owner") && it.owner !== q.get("owner")) return false;
  if (q.get("layer") && it.layer !== q.get("layer")) return false;
  return true;
};

const detail = (it: Rec): Rec => ({
  ...it,
  description: it.unique_id === CAT_ORDERS ? "One row per order, joined with the customer and the payment." : null,
  grain: it.unique_id === CAT_ORDERS ? "order_id" : null,
  unique_key: it.unique_id === CAT_ORDERS ? ["order_id"] : null,
  partition: it.unique_id === CAT_ORDERS ? "ordered_on (day)" : null,
  original_file_path: `models/marts/${it.name}.sql`,
  raw_sql_path: `models/marts/${it.name}.sql`,
  columns:
    it.resource_type === "model"
      ? [
          { name: "order_id", data_type: "bigint", description: "Primary key", tests: ["unique", "not_null"] },
          { name: "customer_id", data_type: "bigint", description: null, tests: ["relationships"] },
          { name: "amount", data_type: "decimal(12,2)", description: "Order total in the shop currency", tests: [] },
        ]
      : [],
  published_table: it.resource_type === "model" ? { catalog: "lake", schema: "prod", table: it.name } : null,
  last_7d: { runs: 14, success_pct: 92.9, median_duration_s: 190, last_rows: it.last_build?.rows ?? null },
  in_release: true,
});

/** Seconds behind the data for a freshness status, so the Freshness tab agrees with the list: fresh 30 min, warn 7 h, anything later 14 h. */
const lagOf = (status: string) => (status === "fresh" ? 1800 : status === "warn" ? 25200 : 50400);

const day = (i: number) => `2026-12-${String(4 + i).padStart(2, "0")}`;

export function handleCatalog(c: CatalogState, perms: string[], method: string, rel: string, query: URLSearchParams, body: Rec): Reply | null {
  if (!/^\/(catalog|freshness\/snippet)/.test(rel)) return null;
  const read = perms.includes("dbt:read");
  if (method === "POST" && rel === "/freshness/snippet") {
    if (!perms.includes("dbt:read")) return err(403, "forbidden", "You need the dbt:read permission.");
    if (c.snippetReply) return c.snippetReply;
    c.snippetAsked.push(body);
    const warn = body.warn_after_s ? `        warn_after: {count: ${Math.round(body.warn_after_s / 3600)}, period: hour}` : "";
    return { status: 200, body: { path: "models/marts/schema.yml", line: 30, action: "insert", yaml: `models:\n  - name: ${String(body.node).split(".").pop()}\n    config:\n      freshness:\n        build_after:\n${warn}\n` } };
  }
  if (method !== "GET") return null;
  if (!read) return err(403, "forbidden", "You need the dbt:read permission to see the catalog.");
  if (rel === "/catalog") {
    if (c.listReply) return c.listReply;
    c.lastList = {};
    query.forEach((v, k) => (c.lastList[k] = [...(c.lastList[k] ?? []), v]));
    const all = c.items.filter((it) => matches(it, query));
    const limit = Number(query.get("limit") ?? 50);
    const start = Number(query.get("cursor") ?? 0);
    const page = all.slice(start, start + limit);
    const next = start + limit < all.length ? String(start + limit) : null;
    return { status: 200, body: { items: page, next_cursor: next, release_id: REL, env: { id: query.get("env") ?? "env-prod", name: "prod", deployment_type: "production" } } };
  }
  if (rel === "/catalog/lineage") {
    const node = query.get("node") ?? CAT_ORDERS;
    const mk = (id: string, mat: string | null = "table") => ({ unique_id: id, name: id.split(".").pop()!, resource_type: id.split(".")[0]!, path: null, original_file_path: `models/${id.split(".").pop()}.sql`, materialized: mat });
    return {
      status: 200,
      body: {
        lineage: { nodes: [mk(CAT_SRC, null), mk(CAT_STG, "view"), mk(node, "incremental"), mk(CAT_REVENUE)], edges: [{ from: CAT_SRC, to: CAT_STG }, { from: CAT_STG, to: node }, { from: node, to: CAT_REVENUE }], stale: false },
        health: { [CAT_SRC]: "late", [CAT_STG]: "failing", [node]: "tests_failing", [CAT_REVENUE]: "late" },
      },
    };
  }
  const m = /^\/catalog\/nodes\/([^/]+)(?:\/(history|tests|freshness))?$/.exec(rel);
  if (!m) return null;
  const id = decodeURIComponent(m[1]!);
  const it = c.items.find((x) => x.unique_id === id);
  if (c.nodeReply && !m[2]) return c.nodeReply;
  if (!it) return err(404, "not_found", "No such node in this environment.");
  if (!m[2]) return { status: 200, body: detail(it) };
  if (m[2] === "history") {
    if (c.historyReply) return c.historyReply;
    const points = Array.from({ length: 7 }, (_, i) => ({ day: day(i), runs: 2, failed: i === 5 ? 1 : 0, duration_s: it.trend_7d[i] ?? null, rows: it.trend_7d[i] ? 100000 + i * 3000 : null }));
    const runs = it.last_build
      ? [
          { unique_id: id, name: it.name, resource_type: it.resource_type, status: it.last_build.status, started_at: it.last_build.at, finished_at: it.last_build.at, duration_s: it.last_build.duration_s, rows: it.last_build.rows, error_short: it.last_build.status === "error" ? "Database Error: column amount_cents does not exist" : null, run_id: it.last_build.run_id, environment_id: "env-prod", release_id: REL, pipeline: "daily_sales" },
          { unique_id: id, name: it.name, resource_type: it.resource_type, status: "success", started_at: "2026-12-09T02:05:00Z", finished_at: "2026-12-09T02:08:00Z", duration_s: 175, rows: 118200, run_id: RUN(2), environment_id: "env-prod", release_id: REL },
        ]
      : [];
    return { status: 200, body: { points, runs, next_cursor: null, releases: [{ release_id: REL, deployed_at: "2026-12-07T10:00:00Z" }] } };
  }
  if (m[2] === "tests") {
    const items =
      it.tests.total === 0
        ? []
        : [
            { unique_id: "test.shop.unique_orders_id", name: "unique_orders_id", column_name: "order_id", test_type: "unique", severity: "error", last: { unique_id: "test.shop.unique_orders_id", name: "unique_orders_id", resource_type: "test", status: "fail", failures: 12, error_short: "Got 12 results, configured to fail if != 0", run_id: RUN(1), environment_id: "env-prod" }, history: [{ run_id: RUN(2), at: "2026-12-09T02:07:00Z", status: "pass" }, { run_id: RUN(1), at: "2026-12-10T02:07:00Z", status: "fail" }], compiled_sql_available: true },
            { unique_id: "test.shop.not_null_orders_customer", name: "not_null_orders_customer", column_name: "customer_id", test_type: "not_null", severity: "warn", last: { unique_id: "test.shop.not_null_orders_customer", name: "not_null_orders_customer", resource_type: "test", status: "warn", failures: 4, run_id: RUN(1), environment_id: "env-prod" }, history: [{ run_id: RUN(1), at: "2026-12-10T02:07:00Z", status: "warn" }], compiled_sql_available: false },
            { unique_id: "test.shop.accepted_status", name: "accepted_status", column_name: null, test_type: "accepted_values", severity: "error", last: { unique_id: "test.shop.accepted_status", name: "accepted_status", resource_type: "test", status: "pass", failures: 0, run_id: RUN(1), environment_id: "env-prod" }, history: [{ run_id: RUN(1), at: "2026-12-10T02:07:00Z", status: "pass" }], compiled_sql_available: false },
          ];
    return { status: 200, body: { items } };
  }
  const f = it.freshness;
  const configured = f !== "not_configured";
  return {
    status: 200,
    body: {
      current: { unique_id: id, name: it.name, resource_type: it.resource_type, status: f, policy: configured ? { warn_after_s: 21600, error_after_s: 43200, measure: "last_success", column: null, file: "models/marts/schema.yml", line: 30 } : null, last_loaded_at: configured ? new Date(Date.parse("2026-12-10T08:00:00Z") - lagOf(f) * 1000).toISOString() : null, lag_s: configured ? lagOf(f) : null, checked_at: configured ? "2026-12-10T07:55:00Z" : null, check_run_id: null, error: null },
      points: configured ? [3600, 7200, 14400, 21600, 28800, 36000, 50400].map((lag_s, i) => ({ at: `${day(i)}T08:00:00Z`, lag_s })) : [],
    },
  };
}
