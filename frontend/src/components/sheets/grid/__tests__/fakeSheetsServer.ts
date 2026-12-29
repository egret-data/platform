/**
 * An in-memory stand-in for the S1 sheets bootstrap and window routes (spec §6),
 * installed into `fetch` for the `ServerWindowSource` tests. It answers the two
 * routes the source calls and keeps what it was asked, so a test can assert on
 * the requests themselves (merged ranges, the session handed out, `limit`).
 *
 * Pure: `handle(method, url, body)` returns a reply; `installFetch` wires it in.
 */
import type {
  Cell,
  EdgeRequest,
  RefreshPolicy,
  RefreshPolicyUpdate,
  SheetColumnMeta,
  SummaryRequest,
  VersionSummary,
  Workbook,
  WorkbookDoc,
  WindowRequest,
} from "@/api/generated/model";

export const WS = "acme";
export const WORKBOOK = "wb1";
export const TAB = "t1";
export const SETTINGS_URL = `/api/v1/ws/${WS}/sheets/settings`;
export const WB_URL = `/api/v1/ws/${WS}/sheets/${WORKBOOK}`;
export const BASE = `${WB_URL}/tabs/${TAB}`;

/** The preview of an uploaded `khách.csv` (S4 F4): two columns, the second a number. */
export const IMPORT_PREVIEW = {
  id: "imp1",
  format: "csv",
  bytes: 40,
  sheets: [],
  sheet: null,
  encoding: "UTF-8",
  delimiter: ",",
  header: true,
  date_order: "dmy",
  decimal_sep: ".",
  columns: [
    { index: 0, name: "Tên", detected: "text", samples: ["An"], mismatches: 0 },
    { index: 1, name: "Số", detected: "number", samples: ["1"], mismatches: 0 },
  ],
  rows: [
    [
      { t: "s", v: "An" },
      { t: "n", v: "1" },
    ],
  ],
  total_rows: 2,
  cells: 4,
  warnings: [],
  expires_at: "2026-12-24T01:00:00Z",
};

/** A just-queued export job (S4 F3); the fake answers every poll with it running. */
function exportJob(id: string, format: "csv" | "xlsx") {
  return {
    id,
    state: "queued",
    format,
    rows_written: 0,
    truncated: false,
    file_name: `Orders.${format}`,
    bytes: null,
    error: null,
    created_at: "2026-12-24T00:00:00Z",
    expires_at: "2026-12-24T01:00:00Z",
  };
}

/** A one-tab workbook document over a table source, as `newWorkbookBody` makes it. */
export function baseDoc(): WorkbookDoc {
  return {
    schema: 1,
    active_tab: TAB,
    tabs: [
      {
        key: TAB,
        name: "Orders",
        kind: "data",
        source: { type: "table", database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" },
      },
    ],
  };
}

/** A request the fake workbook routes saw, with the headers `If-Match` rides in. */
export interface IssuedPut {
  name: string | null | undefined;
  doc: WorkbookDoc;
  ifMatch: string | null;
}

export interface Reply {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
}

export const COLUMNS: readonly SheetColumnMeta[] = [
  { id: "order_id", title: "order_id", type: "n", key: true, masked: false, calc: false, formula: null, error: null },
  { id: "status", title: "status", type: "s", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "paid", title: "paid", type: "b", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "day", title: "day", type: "d", key: false, masked: false, calc: false, formula: null, error: null },
  { id: "created", title: "created", type: "ts", key: false, masked: false, calc: false, formula: null, error: null },
];

export interface IssuedRequest {
  method: string;
  path: string;
  body?: unknown;
  signal: AbortSignal | null;
}

export class FakeSheetsServer {
  columns: readonly SheetColumnMeta[] = COLUMNS;
  total: number | null = 1000;
  /**
   * The real row count when `total` is null, as the demo stack answers: first-screen windows carry `total: null`,
   * yet end where the rows end, and the count route answers the figure.
   */
  trueTotal: number | null = null;
  /** Every count body, in order. */
  counts: { session?: string | null }[] = [];
  /** Overrides the count reply for a call (1-based); `null` keeps the default. */
  onCount: ((call: number) => Reply | null) | null = null;
  /** Awaited before a count reply; never resolving it is a count that hangs. */
  countReplyDelay: (() => Promise<void>) | null = null;
  totalExact = true;
  dataAsOf = "2026-12-22T07:45:00Z";
  /** Sessions handed out so far, oldest first; each `open` appends one. */
  sessions: string[] = [];
  opens = 0;
  /** Every window body the source sent, in order. */
  windows: WindowRequest[] = [];
  /** The workspace's `window_max_rows`: a larger `limit` is a 400 `invalid_input` on `limit`, and the settings route reports it. */
  windowMaxRows = 500;
  /** Answers the settings route with this reply instead of the limits; `null` keeps the default. */
  settingsOverride: Reply | null = null;
  /** Every request the generated client made, with the signal `apiFetch` received. */
  requests: IssuedRequest[] = [];
  /** Awaited before a window reply, for the in-flight abort test. */
  windowReplyDelay: (() => Promise<void>) | null = null;
  /** Overrides the open reply for a call (1-based); `null` keeps the default. */
  onOpen: ((call: number) => Reply | null) | null = null;
  /** Overrides the window reply for a call (1-based); `null` keeps the default. */
  onWindow: ((call: number, request: WindowRequest) => Reply | null) | null = null;
  /**
   * Answers every window after this many calls with a 500 `retry_storm`, so a
   * source that retries forever fails fast instead of starving the event loop
   * (and with it the test timeout).
   */
  maxWindowCalls: number | null = null;

  // ---- summary and edge routes (B6) ----
  /** Every summary body, in order. */
  summaries: SummaryRequest[] = [];
  /** Every edge body, in order. */
  edges: EdgeRequest[] = [];
  /** Overrides the summary reply for a call (1-based); `null` keeps the default. */
  onSummary: ((call: number, request: SummaryRequest) => Reply | null) | null = null;
  /** Overrides the edge reply for a call (1-based); `null` keeps the default. */
  onEdge: ((call: number, request: EdgeRequest) => Reply | null) | null = null;
  /** Answers summary and edge with a 500 after this many calls, as `maxWindowCalls` does for windows. */
  maxSideCalls: number | null = null;
  /** Decimal strings past 2^53 with a scale: a client that runs them through `Number` shows other digits. */
  summaryNumbers = { sum: "98765432109876543210.55", avg: "1234567890123456789.0125", min: "0.10", max: "12345678901234567890.10" };

  // ---- workbook routes (GET/PUT/versions) ----
  workbook: Workbook = {
    id: WORKBOOK,
    name: "Revenue 2026",
    folder_id: null,
    created_by: "u1",
    created_at: "2026-12-01T08:00:00Z",
    updated_at: "2026-12-10T09:30:00Z",
    version: 3,
    deleted_at: null,
    refresh_status: null,
    doc: baseDoc(),
  };
  /**
   * The server's concurrency token, as `wb.rev` is on the backend: the ETag is this, never `version`. A coalesced
   * save (same author, close in time) keeps `version` and still bumps `rev`.
   */
  rev = 3;
  /** The next PUT is merged into the last version: `version` stays, `rev` moves. */
  coalesceNextPut = false;
  /** Whether the restore reply carries an ETag header (the backend adds it later; until then the client must refetch). */
  restoreSendsEtag = true;
  /** Awaited before any reply to a request, so a test can hold a PUT or a restore in flight. */
  delay: ((method: string, path: string) => Promise<void> | null) | null = null;
  /** Every PUT, in order. */
  puts: IssuedPut[] = [];
  /** The server moves a schema-1 body to schema 2 on save (`sheets.doc_schema = 2`): what it answers. */
  upgradeOnPut: ((doc: WorkbookDoc) => WorkbookDoc) | null = null;
  /** Doc of each version, by version number, for the preview and restore routes. */
  versionDocs = new Map<number, WorkbookDoc>();
  versions: VersionSummary[] = [
    {
      version: 3,
      author: "u-ada",
      authors: [{ id: "u-ada", display_name: "Ada Lovelace" }],
      created_at: "2026-12-10T09:30:00Z",
      label: null,
    },
    {
      version: 2,
      author: "u-grace",
      authors: [{ id: "u-grace", display_name: "Grace Hopper" }],
      created_at: "2026-12-05T14:00:00Z",
      label: null,
    },
    {
      version: 1,
      author: "u-ada",
      authors: [{ id: "u-ada", display_name: "Ada Lovelace" }],
      created_at: "2026-12-01T08:00:00Z",
      label: null,
    },
  ];
  /** Answers the next PUT with this reply instead of saving (409, 403, 500). */
  putOverride: (() => Reply | null) | null = null;
  /** Replaces the import upload reply (413, 415). */
  importUploadReply: Reply | null = null;
  /** The workbook's refresh policy, as GET answers it. */
  refreshPolicy: RefreshPolicy = { mode: "on_open", schedule: null, enabled: true, owner_id: "u1", point_at: null, next_run_at: null, status: null, can_edit_schedule: true };
  /** Replaces the reply of one refresh route (501, 503, 400, 403, 409, a failed run). */
  refreshReply: { get?: Reply; put?: Reply; run?: Reply } = {};
  /** Every PUT of the refresh policy, in order. */
  refreshPuts: RefreshPolicyUpdate[] = [];
  refreshRuns = 0;
  /** The warnings of the import's final answer. */
  importWarnings: { code: string; message: string; column: number | null; count: number | null }[] = [];
  /** Bodies of the import commits seen. */
  importCommits: unknown[] = [];
  /** Replaces the GET workbook reply (503 feature off, 404). */
  getWorkbookOverride: Reply | null = null;
  /** The saved doc each session was opened over, by session token. */
  sessionDocs = new Map<string, WorkbookDoc>();
  /** The tab each session was opened for, by session token. */
  sessionTabs = new Map<string, string>();
  /** Tab keys of every `open` call, in order: a test asserts a re-open for the tab it switched back to. */
  openedTabs: string[] = [];
  /** Every `POST …/tabs/{tab}/cells` (a sheet tab's ops), in order. */
  /** A sheet tab opens with this snapshot instead of the empty one (styles, merges, borders for the visual specs). */
  sheetSnapshot: Record<string, unknown> | null = null;
  sheetOps: { tab: string; ifMatch: string | null; body: unknown }[] = [];
  /** The `inverse` a non-strict cell-ops reply carries, so an Undo has something to send. */
  sheetOpsInverse: unknown[] = [];
  /** Cell ops check `If-Match` against `rev` like the real route (409 `version_conflict`) and move `rev` on success. */
  strictCellRev = false;
  /** With `strictCellRev`: a 409 that does not say which revision is current. */
  sheetOpsOverride409WithoutVersion = false;

  constructor() {
    const v1 = baseDoc();
    const v2 = baseDoc();
    v2.tabs![0]!.columns = [{ id: "status", hidden: true, width: 140 }];
    this.versionDocs.set(1, v1);
    this.versionDocs.set(2, v2);
    this.versionDocs.set(3, this.workbook.doc);
  }

  /** The cell the default window body carries at a row and column. */
  cellAt(row: number, col: number): Cell {
    switch (col) {
      case 0:
        // Longer than 2^53 with a scale: `Number` would lose both the digits and the scale.
        return { t: "n", v: row === 0 ? "12345678901234567890.10" : String(row * 10 + 1) };
      case 1:
        return { t: "s", v: `status-${row % 3}` };
      case 2:
        return { t: "b", v: row % 2 === 0 };
      case 3:
        return { t: "d", v: `2026-01-${String((row % 28) + 1).padStart(2, "0")}` };
      case 4:
        return { t: "ts", v: "2026-12-22T07:45:00Z" };
      default:
        return { t: "null" };
    }
  }

  /** Descending sort over the first column reverses the rows, so a reopened session is visibly different. */
  private rowFor(row: number, session: string | null | undefined): number {
    const doc = session ? this.sessionDocs.get(session) : undefined;
    const tabKey = session ? (this.sessionTabs.get(session) ?? TAB) : TAB;
    const sort = doc?.tabs?.find(t => t.key === tabKey)?.sort ?? [];
    const total = this.total ?? 0;
    return sort[0]?.dir === "desc" && total > 0 ? total - 1 - row : row;
  }

  /** How a 409 reports `details.current_version`: B3 sends a number; the other shapes are what the client also accepts. */
  conflictVersionShape: "number" | "quoted" | "bare" = "number";

  private conflictVersion(): number | string {
    if (this.conflictVersionShape === "number") return this.rev;
    return this.conflictVersionShape === "quoted" ? `"${this.rev}"` : String(this.rev);
  }

  private etag(): Record<string, string> {
    return { etag: `"${this.rev}"` };
  }

  private bumpVersion(name: string | null | undefined, doc: WorkbookDoc, label: string | null): Workbook {
    this.rev += 1;
    if (this.coalesceNextPut) {
      this.coalesceNextPut = false;
      this.workbook = { ...this.workbook, name: name ?? this.workbook.name, doc, updated_at: "2026-12-22T08:00:00Z" };
      this.versionDocs.set(this.workbook.version, doc);
      return this.workbook;
    }
    const version = this.workbook.version + 1;
    this.workbook = {
      ...this.workbook,
      name: name ?? this.workbook.name,
      doc,
      version,
      updated_at: "2026-12-22T08:00:00Z",
    };
    this.versionDocs.set(version, doc);
    this.versions = [{ version, author: "u-ada", authors: [{ id: "u-ada", display_name: "Ada Lovelace" }], created_at: "2026-12-22T08:00:00Z", label }, ...this.versions];
    return this.workbook;
  }

  handle(method: string, url: string, body?: unknown, headers: Headers = new Headers()): Reply {
    const [path] = url.split("?");
    if (path === WB_URL && method === "GET") {
      if (this.getWorkbookOverride) return this.getWorkbookOverride;
      return { status: 200, body: this.workbook, headers: this.etag() };
    }
    if (path === SETTINGS_URL && method === "GET") {
      return this.settingsOverride ?? { status: 200, body: { max_tabs: 20, window_max_rows: this.windowMaxRows, copy_max_cells: 100000, export_max_rows: 1_000_000 } };
    }
    if (path === WB_URL && method === "PUT") {
      const input = body as { name?: string | null; doc: WorkbookDoc };
      const ifMatch = headers.get("if-match");
      this.puts.push({ name: input.name, doc: input.doc, ifMatch });
      const override = this.putOverride?.() ?? null;
      if (override) return override;
      if (ifMatch === null) return { status: 428, body: { error: "If-Match is required", code: "precondition_required" } };
      if (ifMatch.replace(/"/g, "") !== String(this.rev)) {
        return {
          status: 409,
          body: { error: "The workbook changed", code: "version_conflict", details: { current_version: this.conflictVersion() } },
        };
      }
      const saved = this.bumpVersion(input.name, input.doc.schema === 1 && this.upgradeOnPut !== null ? this.upgradeOnPut(input.doc) : input.doc, null);
      return { status: 200, body: saved, headers: this.etag() };
    }
    // The refresh policy: a mode with a point takes one at once, and a run moves it (S4 spec §4).
    if (path === `${WB_URL}/refresh` && method === "GET") return this.refreshReply.get ?? { status: 200, body: this.refreshPolicy };
    if (path === `${WB_URL}/refresh` && method === "PUT") {
      const update = body as RefreshPolicyUpdate;
      this.refreshPuts.push(update);
      if (this.refreshReply.put) return this.refreshReply.put;
      this.refreshPolicy = { ...this.refreshPolicy, ...update, point_at: update.mode === "on_open" ? null : "2026-12-26T01:00:00Z" };
      return { status: 200, body: this.refreshPolicy };
    }
    if (path === `${WB_URL}/refresh/run` && method === "POST") {
      this.refreshRuns += 1;
      if (this.refreshReply.run) return this.refreshReply.run;
      const at = "2026-12-26T02:30:00Z";
      this.dataAsOf = at;
      this.refreshPolicy = { ...this.refreshPolicy, point_at: at, status: { state: "ok", at, via: "run_now", tabs: [] } };
      return { status: 200, body: this.refreshPolicy.status };
    }
    if (path === `${WB_URL}/trash` && method === "POST") return { status: 204 };
    if (path === `${WB_URL}/versions` && method === "GET") return { status: 200, body: { items: this.versions } };
    const versionMatch = path.match(/\/versions\/(\d+)(\/restore)?$/);
    if (versionMatch && path.startsWith(`${WB_URL}/versions/`)) {
      const v = Number(versionMatch[1]);
      const doc = this.versionDocs.get(v);
      if (!doc) return { status: 404, body: { error: "no such version", code: "not_found" } };
      if (method === "GET" && versionMatch[2] === undefined) return { status: 200, body: { version: v, doc } };
      if (method === "POST" && versionMatch[2] !== undefined) {
        const restored = this.bumpVersion(null, doc, `Restored from v${v}`);
        return { status: 200, body: restored, headers: this.restoreSendsEtag ? this.etag() : undefined };
      }
    }
    const tabRoute = path.startsWith(`${WB_URL}/tabs/`) ? path.slice(`${WB_URL}/tabs/`.length).split("/") : null;
    const routeTab = tabRoute?.length === 2 ? tabRoute[0]! : null;
    if (method === "POST" && routeTab !== null && tabRoute![1] === "open") {
      this.opens += 1;
      this.openedTabs.push(routeTab);
      const session = `s${this.opens}`;
      this.sessions.push(session);
      this.sessionDocs.set(session, this.workbook.doc);
      this.sessionTabs.set(session, routeTab);
      const override = this.onOpen?.(this.opens) ?? null;
      if (override) return override;
      if (this.workbook.doc.tabs?.find(t => t.key === routeTab)?.kind === "sheet") {
        return {
          status: 200,
          body: {
            kind: "sheet",
            session,
            columns: [],
            data_as_of: this.dataAsOf,
            pinned: false,
            sheet: this.sheetSnapshot ?? { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] },
          },
        };
      }
      return {
        status: 200,
        body: { session, columns: this.columns, data_as_of: this.dataAsOf, pinned: true },
      };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "cells") {
      // A sheet tab's cell ops: recorded, answered with the next workbook rev.
      this.sheetOps.push({ tab: routeTab, ifMatch: headers?.get("If-Match") ?? null, body });
      if (this.strictCellRev) {
        if ((headers?.get("If-Match") ?? "").replace(/"/g, "") !== String(this.rev)) {
          return { status: 409, body: { error: "The workbook changed", code: "version_conflict", ...(this.sheetOpsOverride409WithoutVersion ? {} : { details: { current_version: this.rev } }) } };
        }
        this.rev += 1;
        return { status: 200, body: { rev: this.rev, version: this.workbook.version, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false }, headers: this.etag() };
      }
      return { status: 200, body: { rev: 100 + this.sheetOps.length, version: this.workbook.version, changed: [], styles: [], inverse: this.sheetOpsInverse, rows: 100, cols: 26, reload: false } };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "window") {
      const request = body as WindowRequest;
      this.windows.push(request);
      if (this.maxWindowCalls !== null && this.windows.length > this.maxWindowCalls) {
        return { status: 500, body: { error: "the test server saw too many window calls", code: "retry_storm" } };
      }
      const override = this.onWindow?.(this.windows.length, request) ?? null;
      if (override) return override;
      if (!Number.isInteger(request.limit) || request.limit < 1 || request.limit > this.windowMaxRows) {
        return {
          status: 400,
          body: { error: `limit must be between 1 and ${this.windowMaxRows}`, code: "invalid_input", details: { field: "limit" } },
        };
      }
      const offset = Math.max(0, request.offset);
      const end = Math.min(offset + request.limit, this.total ?? this.trueTotal ?? offset + request.limit);
      const rows: Cell[][] = [];
      for (let row = offset; row < end; row += 1) {
        const source = this.rowFor(row, request.session);
        rows.push(this.columns.map((_, col) => this.cellAt(source, col)));
      }
      return {
        status: 200,
        body: {
          offset,
          rows,
          total: this.total,
          total_exact: this.totalExact,
          session: request.session ?? null,
          data_as_of: this.dataAsOf,
        },
      };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "count") {
      this.counts.push(body as { session?: string | null });
      const override = this.onCount?.(this.counts.length) ?? null;
      if (override) return override;
      return { status: 200, body: { total: this.total ?? this.trueTotal ?? 0, exact: true } };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "summary") {
      const request = body as SummaryRequest;
      this.summaries.push(request);
      if (this.maxSideCalls !== null && this.summaries.length > this.maxSideCalls) {
        return { status: 500, body: { error: "the test server saw too many summary calls", code: "retry_storm" } };
      }
      const override = this.onSummary?.(this.summaries.length, request) ?? null;
      if (override) return override;
      const rows = request.rows;
      const count = rows === "all" ? (this.total ?? 0) : rows.to - rows.from;
      const numeric = this.columns.find(c => c.id === request.column)?.type === "n";
      return {
        status: 200,
        body: numeric ? { count, ...this.summaryNumbers } : { count, sum: null, avg: null, min: null, max: null },
      };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "edge") {
      const request = body as EdgeRequest;
      this.edges.push(request);
      if (this.maxSideCalls !== null && this.edges.length > this.maxSideCalls) {
        return { status: 500, body: { error: "the test server saw too many edge calls", code: "retry_storm" } };
      }
      const override = this.onEdge?.(this.edges.length, request) ?? null;
      if (override) return override;
      return { status: 200, body: { row: request.dir === "down" ? Math.max(0, (this.total ?? 1) - 1) : 0 } };
    }
    // S4 F4: one upload, its preview and the commit that hands back a sheet tab (the client then appends it with the PUT).
    if (path === `${WB_URL}/imports` && method === "POST") return this.importUploadReply ?? { status: 201, body: IMPORT_PREVIEW };
    const importMatch = path.match(/\/imports\/([^/?]+)(\/commit)?$/);
    if (importMatch !== null && path.startsWith(`${WB_URL}/imports/`)) {
      if (method === "POST" && importMatch[2] !== undefined) {
        this.importCommits.push(body);
        return { status: 200, body: { tab: { key: "t1", name: (body as { tab_name: string }).tab_name, kind: "sheet", content: "c-imported" }, rows: 2, cols: 2, cells: 4, warnings: this.importWarnings } };
      }
      if (method === "DELETE") return { status: 204 };
    }
    if (method === "POST" && routeTab !== null && tabRoute![1] === "export") {
      const request = body as { format: "csv" | "xlsx" };
      return { status: 202, body: exportJob(`j${this.requests.filter(r => r.method === "POST" && r.path.endsWith("/export")).length}`, request.format) };
    }
    const exportMatch = path.match(/\/exports\/([^/]+)$/);
    if (method === "GET" && exportMatch !== null) return { status: 200, body: { ...exportJob(exportMatch[1]!, "csv"), state: "running", rows_written: 10 } };
    return { status: 404, body: { error: `the fake sheets server does not handle ${method} ${path}` } };
  }

  /** Install into `fetch` (vitest). `stub` is `vi.stubGlobal`. */
  installFetch(stub: (name: "fetch", value: unknown) => void): void {
    stub("fetch", async (input: string, init?: RequestInit) => {
      const method = (init?.method ?? "GET").toUpperCase();
      const text = typeof init?.body === "string" ? init.body : undefined;
      const body = text === undefined ? undefined : JSON.parse(text);
      this.requests.push({ method, path: String(input), body, signal: init?.signal ?? null });
      const reply = this.handle(method, String(input), body, new Headers(init?.headers));
      if (String(input).endsWith("/window") && this.windowReplyDelay !== null) await this.windowReplyDelay();
      if (String(input).endsWith("/count") && this.countReplyDelay !== null) await this.countReplyDelay();
      await this.delay?.(method, String(input));
      return new Response(reply.body === undefined ? null : JSON.stringify(reply.body), {
        status: reply.status,
        headers: { "content-type": "application/json", ...(reply.headers ?? {}) },
      });
    });
  }
}
