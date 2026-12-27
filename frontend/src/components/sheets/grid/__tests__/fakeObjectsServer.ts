import type { ObjectHeader, SheetObject, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../sheet/types";
import { footprintOf, tableTab, type TableObject } from "../../doc/objects";
import { FakeSheetsServer, WB_URL, type Reply } from "./fakeSheetsServer";

export const SOURCE = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };

export const table = (over: Partial<TableObject> = {}): TableObject => ({ type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 }, source: SOURCE, ...over });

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

  private apply(op: CellOp, host: string): Reply | CellOp {
    const key = op.tab ?? host;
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
      case "object_delete": {
        const before = list.find(o => o.id === op.id)!;
        put(list.filter(o => o !== before));
        return { op: "object_insert", tab: key, object: before };
      }
      default:
        return { op: "set", r: 0, c: 0, input: "" };
    }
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
      const changed = [...new Set(ops.map(op => op.tab ?? route[0]!))];
      return {
        status: 200,
        headers: { etag: `"${this.rev}"` },
        body: { rev: this.rev, version: this.workbook.version, changed: [], styles: [], inverse, rows: 100, cols: 26, reload: false, objects: changed.map(tab => ({ tab, objects: this.workbook.doc.tabs!.find(t => t.key === tab)!.objects ?? [] })) },
      };
    }
    const reply = super.handle(method, url, body, headers);
    const host = method === "POST" && route[1] === "open" && this.describes ? this.workbook.doc.tabs?.find(t => t.key === route[0]) : undefined;
    if (host !== undefined && reply.status === 200) {
      const pinned = this.refreshPolicy.mode !== "on_open" && !this.unpinnable;
      const objects = (host.objects ?? []).map((o): ObjectHeader => ({ id: o.id, type: o.type, name: o.name, anchor: o.anchor, footprint: footprintOf(o), columns: [...this.columns], data_as_of: this.dataAsOf, pinned, px: null, fill_sheet: false, viz_type: null }));
      return { ...reply, body: { ...(reply.body as object), objects } };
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
