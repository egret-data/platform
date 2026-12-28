import type { ObjectHeader, PivotView, SheetCell, SheetObject, SheetSnapshot, SheetTab, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../sheet/types";
import { footprintOf, tableTab, type TableObject } from "../../doc/objects";
import { FakeSheetsServer, WB_URL, type Reply } from "./fakeSheetsServer";
import { tabOf } from "../sheet/opTab";

export const SOURCE = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };

export const table = (over: Partial<TableObject> = {}): TableObject => ({ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 }, source: SOURCE, ...over });

export type PivotObject = Extract<SheetObject, { type: "pivot" }>;

/** A pivot of `sum(order_id)` by status, that reads table `o1`; `rows` and `metrics` empty: just inserted. */
export const pivot = (over: Partial<PivotObject> = {}, rows = ["status"], metrics = ["sum:order_id"]): PivotObject => ({
  type: "pivot",
  id: "p1",
  name: "Pivot 1",
  anchor: { r: 10, c: 1 },
  viz: { source: { tab: "o1" }, viz_type: "pivot_table", filters: [], params: { version: 2, spec: { dimensions: rows, metrics, filters: [] }, settings: { "pivot.rows": rows, "pivot.cols": [], "pivot.metrics": metrics } } } as unknown as PivotObject["viz"],
  ...over,
});
const fieldsOf = (o: PivotObject) => (o.viz.params as { settings?: Record<string, string[]> }).settings ?? {};

/** A schema-2 workbook with one sheet, "Plan", and these objects on it. */
export const sheetDoc = (objects: SheetObject[] = []): WorkbookDoc => ({ schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", ...(objects.length > 0 ? { objects } : {}) }] });

const refuse = (status: number, code: string, error: string, details?: object): Reply => ({ status, body: { error, code, ...(details === undefined ? {} : { details }) } });
const meets = (a: NonNullable<ReturnType<typeof footprintOf>>, b: typeof a) => a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1;

/**
 * `FakeSheetsServer` with the object ops of a schema-2 workbook, as `routes_cells.rs` answers them: `If-Match` is checked, the
 * document changes, the reply carries the whole object list of the sheet and the ops that undo it, and a lost answer is found again
 * by its write id. Every table is a source of its own.
 */
export class FakeObjectsServer extends FakeSheetsServer {
  /** Every op of an accepted or refused cells request, with the write id it came with. */
  objectOps: { op: CellOp; write: string | null }[] = [];
  /** Answers the next cells requests with this reply; null lets them through. */
  onOps: ((call: number, ops: CellOp[]) => Reply | null) | null = null;
  /** The sheet's open says of each table when its data was read, as the server does: pinned while the workbook has a refresh point. */
  describes = false;
  /** The source keeps no snapshots, so no refresh point holds its tables. */
  unpinnable = false;
  /** Bodies of the `pivots/run` calls. */
  pivotRuns: { pivots: string[] }[] = [];
  /** Each drill: the pivot, and what was asked. */
  drills: { tab: string; body: { session: string; at?: object; cell?: object; rev?: number } }[] = [];
  drillReply: Reply | null = null;
  /** The pivots calculated, each as it was defined then. */
  private readonly placed = new Map<string, string>();
  /** The write is made, then its answer is lost. */
  loseNextAnswer = false;
  private lastWrite: string | null = null;
  private calls = 0;

  constructor(doc: WorkbookDoc = sheetDoc()) {
    super();
    this.workbook = { ...this.workbook, doc };
  }

  get objects(): SheetObject[] {
    return (this.workbook.doc.tabs ?? []).flatMap(t => t.objects ?? []);
  }

  /** The pivot as its viewer sees it: a header row, a row for "done" and one for "open", and the grand totals. */
  private viewOf(o: PivotObject): PivotView {
    const none = { message: null, code: null, extent: null, header_rows: 0, label_cols: 0, toggles: [], warnings: [], masked_fields: [], data_as_of: null };
    const s = fieldsOf(o);
    if ((s["pivot.rows"] ?? []).length === 0 || (s["pivot.metrics"] ?? []).length === 0) return { ...none, state: "empty" };
    if (this.placed.get(o.id) !== JSON.stringify(o.viz)) return { ...none, state: "pending" };
    return { ...none, state: "ok", extent: { rows: 4, cols: 1 + s["pivot.metrics"]!.length }, header_rows: 1, label_cols: 1, data_as_of: this.dataAsOf };
  }

  private headersOf(host: SheetTab): ObjectHeader[] {
    const pinned = this.refreshPolicy.mode !== "on_open" && !this.unpinnable;
    return (host.objects ?? []).map((o): ObjectHeader => ({ id: o.id, type: o.type, name: o.name, anchor: o.anchor, footprint: footprintOf(o), columns: o.type === "table" ? [...this.columns] : [], data_as_of: this.dataAsOf, pinned, px: null, fill_sheet: false, viz_type: null, ...(o.type === "pivot" ? { pivot: this.viewOf(o) } : {}) }));
  }

  private snapshotOf(host: SheetTab): SheetSnapshot {
    const own = (this.sheetSnapshot as SheetSnapshot | null) ?? { rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] };
    return { ...own, cells: [...own.cells, ...this.pivotCells(host)] };
  }

  private pivotCells(host: SheetTab): SheetCell[] {
    return (host.objects ?? []).flatMap((o): SheetCell[] => {
      if (o.type !== "pivot") return [];
      const at = (r: number, c: number, v: SheetCell["v"], f: string | null = null): SheetCell => ({ r: o.anchor.r + r, c: o.anchor.c + c, i: null, v, f, s: 0 });
      const state = this.viewOf(o).state;
      if (state !== "ok") return state === "empty" ? [] : [at(0, 0, { t: "e", v: "#N/A" })];
      const metrics = fieldsOf(o)["pivot.metrics"]!;
      const titles = (o.viz.params as { settings: { column_settings?: Record<string, { column_title?: string }> } }).settings.column_settings;
      return [["Status", null], ["done", 111], ["open", 222], ["Grand totals", 333]].flatMap(([label, n], r) => [
        at(r, 0, { t: "s", v: String(label) }),
        ...metrics.map((m, c) => (n === null ? at(r, c + 1, { t: "s", v: titles?.[m]?.column_title ?? m }) : at(r, c + 1, { t: "n", v: String(Number(n) + c) }))),
      ]);
    });
  }

  private apply(op: CellOp, host: string): Reply | CellOp {
    const key = tabOf(op) ?? host;
    const tabs = this.workbook.doc.tabs ?? [];
    const tab = tabs.find(t => t.key === key)!;
    const list = tab.objects ?? [];
    const put = (objects: SheetObject[]) => {
      this.workbook = { ...this.workbook, doc: { ...this.workbook.doc, tabs: tabs.map(t => (t === tab ? { ...t, objects } : t)) } };
    };
    const clash = (o: SheetObject): Reply | null => {
      const at = footprintOf(o);
      const other = list.find(x => x.id !== o.id && at !== null && footprintOf(x) !== null && meets(at, footprintOf(x)!));
      if (other === undefined) return null;
      const reason = `That would overlap the table "${other.name}" (B3:D9). Move the table or pick another place.`;
      return refuse(409, "object_overlap", reason, { index: 0, object: other.id, reason });
    };
    switch (op.op) {
      case "object_insert": {
        const object = op.auto_cols === true && op.object.type === "table" ? { ...op.object, size: { ...op.object.size, cols: this.columns.length } } : op.object;
        const no = clash(object);
        if (no !== null) return no;
        put([...list, object]);
        return { op: "object_delete", tab: key, id: object.id };
      }
      case "object_update": {
        const before = list.find(o => o.id === op.object.id)!;
        const no = clash(op.object);
        if (no !== null) return no;
        put(list.map(o => (o === before ? op.object : o)));
        return { op: "object_update", tab: key, object: before };
      }
      case "object_move": {
        const before = list.find(o => o.id === op.id)!;
        put(list.map(o => (o === before ? { ...o, anchor: op.anchor } : o)));
        return { op: "object_move", tab: key, id: op.id, anchor: before.anchor };
      }
      case "object_resize": {
        const before = list.find(o => o.id === op.id)!;
        if (before.type !== "chart" || op.px == null) break;
        put(list.map(o => (o === before ? { ...before, px: op.px! } : o)));
        return { op: "object_resize", tab: key, id: op.id, px: before.px };
      }
      case "object_order": {
        const at = list.findIndex(o => o.id === op.id);
        const next = list.filter(o => o.id !== op.id);
        next.splice(op.index, 0, list[at]!);
        put(next);
        return { op: "object_order", tab: key, id: op.id, index: at };
      }
      case "object_delete": {
        const before = list.find(o => o.id === op.id)!;
        put(list.filter(o => o !== before));
        return { op: "object_insert", tab: key, object: before };
      }
    }
    return { op: "set", r: 0, c: 0, input: "" };
  }

  override handle(method: string, url: string, body?: unknown, headers: Headers = new Headers()): Reply {
    const path = url.split("?")[0]!;
    const route = path.startsWith(`${WB_URL}/tabs/`) ? path.slice(`${WB_URL}/tabs/`.length).split("/") : [];
    if (method === "PUT" && path === WB_URL && this.workbook.doc.schema === 2 && (body as { doc: WorkbookDoc }).doc.tabs?.some(t => t.kind !== "sheet") === true)
      return refuse(400, "invalid_input", "a schema-2 document has only sheet tabs; tables, pivots and charts are objects", { field: "tabs" });
    // `check_viz_node`: a pivot or chart whose source is not in the document any more refuses the save.
    if (method === "PUT" && path === WB_URL) {
      const tabs = (body as { doc: WorkbookDoc }).doc.tabs ?? [];
      const known = new Set(tabs.flatMap(t => [t.key, ...(t.objects ?? []).map(o => o.id)]));
      const orphan = tabs.flatMap(t => t.objects ?? []).find(o => o.type !== "table" && !known.has("tab" in o.viz.source ? o.viz.source.tab : "pivot" in o.viz.source ? o.viz.source.pivot : o.viz.source.range.tab));
      if (orphan !== undefined) return refuse(400, "invalid_input", `${orphan.name} uses this tab`, { field: "tabs" });
    }
    if (method === "POST" && route[1] === "cells") {
      const { ops } = body as { ops: CellOp[] };
      const write = headers.get("X-Egret-Sheet-Write");
      this.calls += 1;
      this.sheetOps.push({ tab: route[0]!, ifMatch: headers.get("If-Match"), body });
      this.objectOps.push(...ops.map(op => ({ op, write })));
      const own = this.onOps?.(this.calls, ops) ?? null;
      if (own !== null) return own;
      if ((headers.get("If-Match") ?? "").replace(/"/g, "") !== String(this.rev))
        return refuse(409, "version_conflict", "The workbook changed", { current_version: this.rev, applied: write !== null && write === this.lastWrite });
      const kept = this.workbook;
      const host = kept.doc.tabs!.find(t => t.key === route[0])!;
      const shownBefore = (host.objects ?? []).filter(o => o.type === "pivot").map(o => ({ id: o.id, cells: this.pivotCells({ ...host, objects: [o] }) }));
      const inverse: CellOp[] = [];
      for (const op of ops) {
        const done = this.apply(op, route[0]!);
        if ("status" in done) {
          this.workbook = kept;
          return done;
        }
        inverse.unshift(done);
      }
      this.rev += 1;
      this.lastWrite = write;
      const changed = [...new Set(ops.map(op => tabOf(op) ?? route[0]!))];
      const open = this.workbook.doc.tabs!.find(t => t.key === route[0])!;
      const pivots = (open.objects ?? []).filter((o): o is PivotObject => o.type === "pivot");
      // The cells of a pivot that is gone or has nothing to show are cleared by the answer, as the server does.
      const cleared = shownBefore.filter(({ id }) => {
        const now = pivots.find(p => p.id === id);
        return now === undefined || this.viewOf(now).state === "empty";
      }).flatMap(({ cells }) => cells.map((c): SheetCell => ({ ...c, i: null, v: { t: "null" }, f: null, s: 0 })));
      // One that has its values again (an undo) brings them along.
      const back = pivots.filter(p => this.viewOf(p).state === "ok" && shownBefore.find(b => b.id === p.id)?.cells.length === 0).flatMap(p => this.pivotCells({ ...open, objects: [p] }));
      const waits = pivots.some(p => this.viewOf(p).state === "pending");
      return {
        status: 200,
        headers: { etag: `"${this.rev}"` },
        body: { rev: this.rev, version: this.workbook.version, changed: [...cleared, ...back], styles: [], inverse, rows: 100, cols: 26, reload: false, objects: changed.map(tab => ({ tab, objects: this.workbook.doc.tabs!.find(t => t.key === tab)!.objects ?? [] })), ...(pivots.length > 0 ? { headers: this.headersOf(open), ...(waits ? { pivots_pending: true } : {}) } : {}) },
      };
    }
    if (method === "POST" && route[1] === "pivots" && route[2] === "run") {
      this.pivotRuns.push(body as { pivots: string[] });
      const open = this.workbook.doc.tabs!.find(t => t.key === route[0])!;
      for (const o of open.objects ?? []) if (o.type === "pivot") this.placed.set(o.id, JSON.stringify(o.viz));
      return { status: 200, body: { sheet: this.snapshotOf(open), objects: this.headersOf(open) } };
    }
    if (method === "POST" && route[1] === "viz" && route[2] === "drill") {
      this.drills.push({ tab: route[0]!, body: body as { session: string } });
      const { rev } = body as { rev?: number };
      if (rev !== undefined && rev !== this.rev) return { status: 409, body: { error: "The workbook moved on.", code: "version_conflict", details: { current_version: this.rev } } };
      const filled = table({ id: "t1", name: "Orders – done", anchor: { r: 0, c: 0 }, fill_sheet: true, filters: [{ column: "status", op: "eq", values: ["done"] }] });
      return this.drillReply ?? { status: 200, body: { tab: { key: "", name: "Orders – done", kind: "sheet", objects: [filled] } } };
    }
    const reply = super.handle(method, url, body, headers);
    const host = method === "POST" && route[1] === "open" ? this.workbook.doc.tabs?.find(t => t.key === route[0] && t.kind === "sheet") : undefined;
    const pivots = host?.objects?.filter((o): o is PivotObject => o.type === "pivot") ?? [];
    if (host !== undefined && reply.status === 200 && (this.describes || pivots.length > 0)) {
      const waits = pivots.some(p => this.viewOf(p).state === "pending");
      return { ...reply, body: { ...(reply.body as object), sheet: this.snapshotOf(host), objects: this.headersOf(host), ...(waits ? { pivots_pending: true } : {}) } };
    }
    // A table is read as the data tab it is shaped like: its own sort decides the order of its rows.
    const read = method === "POST" && route[1] === "open" ? this.objects.find(o => o.id === route[0]) : undefined;
    if (read?.type === "table") this.sessionDocs.set(this.sessions.at(-1)!, { schema: 1, active_tab: read.id, tabs: [tableTab(read)] });
    return reply;
  }

  override installFetch(stub: (name: "fetch", value: unknown) => void): void {
    super.installFetch(stub);
    const base = globalThis.fetch;
    stub("fetch", async (input: string, init?: RequestInit) => {
      const reply = await base(input, init);
      if (this.loseNextAnswer && init?.method === "POST" && String(input).endsWith("/cells")) {
        this.loseNextAnswer = false;
        throw new TypeError("Failed to fetch");
      }
      return reply;
    });
  }
}

/** What `sheets.doc_schema = 2` makes of a workbook: each data, pivot and chart tab is a sheet (`s1`, `s2`…) with an object that kept the tab's key as its id. */
export function migrated(doc: WorkbookDoc): WorkbookDoc {
  const tabs = (doc.tabs ?? []).map((tab, i) => {
    if (tab.kind === "pivot" || tab.kind === "chart") {
      const own = { id: tab.key, name: tab.name, viz: tab.viz! };
      const object: SheetObject = tab.kind === "pivot" ? { type: "pivot", ...own, anchor: { r: 0, c: 0 } } : { type: "chart", ...own, anchor: { r: 1, c: 1 }, px: { w: 640, h: 360 } };
      return { key: `s${i + 1}`, name: tab.name, kind: "sheet" as const, objects: [object] };
    }
    if (tab.kind !== "data") return tab;
    const { key, name, kind: _kind, source, ...own } = tab;
    const shown = (tab.columns ?? []).filter(c => c.hidden !== true).length;
    const filled: TableObject = { type: "table", id: key, name, anchor: { r: 0, c: 0 }, size: { rows: 15, cols: Math.max(1, shown) }, fill_sheet: true, source: source!, ...own };
    return { key: `s${i + 1}`, name, kind: "sheet" as const, objects: [filled] };
  });
  const active = tabs.find(t => t.key === doc.active_tab || t.objects?.some(o => o.id === doc.active_tab) === true);
  return { ...doc, schema: 2, tabs, active_tab: active?.key ?? tabs[0]?.key };
}
