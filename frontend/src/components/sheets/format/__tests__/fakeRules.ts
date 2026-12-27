import type { Banding, CellOp, CellRange, CondRule, CondSkip, CondStyle, FormatViewRequest, SheetObject } from "@/api/generated/model";
import type { FakeSheetsServer, Reply } from "../../grid/__tests__/fakeSheetsServer";
import { rangesText } from "../condText";

/** The rule routes of the contract (plan G7b, B2) over the fake server: the ops with their inverses, the refusals with their field, and the colours. */
export interface FakeRules {
  rules: CondRule[];
  /** The alternating colours of the sheet. */
  bands: Banding[];
  tables: Map<string, CondRule[]>;
  /** Bodies of the format views asked for. */
  views: FormatViewRequest[];
  /** The ops on rules that were made, in order. */
  ops: CellOp[];
  /** What the rules set on a cell; by default every cell of every rule's ranges gets the first rule's style. */
  colour: (row: number, col: number) => CondStyle | undefined;
  tableColour: (id: string, row: number, col: number) => CondStyle | undefined;
  skipped: CondSkip[];
  tableSkipped: CondSkip[];
  /** Answers the next view instead. */
  onView: ((n: number, body: FormatViewRequest) => Reply | null) | null;
  /** Refuses an op: the field inside `rule`, and the sentence. */
  refuse: ((op: CellOp) => { field: string; reason: string } | null) | null;
  /** Tables whose source this viewer may not read. */
  forbidden: Set<string>;
}

const inside = (r: number, c: number, x: CellRange) => r >= x.r0 && r <= x.r1 && c >= x.c0 && c <= x.c1;
const styled = (cells: Map<string, CondStyle>) => {
  const styles: CondStyle[] = [];
  const at = new Map<string, number>();
  const out: number[][] = [];
  for (const [k, style] of cells) {
    const s = JSON.stringify(style);
    if (!at.has(s)) at.set(s, styles.push(style) - 1);
    out.push([...k.split(":").map(Number), at.get(s)!]);
  }
  return { styles, cells: out };
};

/** Teaches `server` the rules. Call it once, after its own fields are set. */
export function withRules(server: FakeSheetsServer, start: Partial<FakeRules> = {}): FakeRules {
  const fake: FakeRules = {
    rules: [],
    bands: [],
    tables: new Map(),
    views: [],
    ops: [],
    colour: (r, c) => fake.rules.find(x => x.target.kind === "cells" && x.target.ranges.some(y => inside(r, c, y)))?.style ?? undefined,
    tableColour: () => undefined,
    skipped: [],
    tableSkipped: [],
    onView: null,
    refuse: null,
    forbidden: new Set(),
    ...start,
  };
  const objects = () => (server.workbook.doc.tabs ?? []).flatMap(t => t.objects ?? []);
  const snapshot = () => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [], ...server.sheetSnapshot });
  const listOf = (object: string | null | undefined) => {
    if (object == null) return fake.rules;
    if (!fake.tables.has(object)) fake.tables.set(object, []);
    return fake.tables.get(object)!;
  };
  /** One op and its inverse. */
  const apply = (op: CellOp): CellOp => {
    if (op.op === "band_set" || op.op === "band_delete") {
      const id = op.op === "band_set" ? op.band.id : op.id;
      const old = fake.bands.find(b => b.id === id);
      fake.bands = [...fake.bands.filter(b => b.id !== id), ...(op.op === "band_set" ? [op.band] : [])];
      return old === undefined ? { op: "band_delete", id } : { op: "band_set", band: old };
    }
    if (op.op !== "cond_insert" && op.op !== "cond_update" && op.op !== "cond_delete" && op.op !== "cond_move") throw new Error(`not a rule op: ${op.op}`);
    const list = listOf(op.object);
    const own = op.object == null ? {} : { object: op.object };
    const at = op.op === "cond_insert" ? op.at : list.findIndex(r => r.id === (op.op === "cond_update" ? op.rule.id : op.id));
    if (op.op === "cond_insert") {
      list.splice(at, 0, op.rule);
      return { op: "cond_delete", ...own, id: op.rule.id };
    }
    const old = list[at]!;
    if (op.op === "cond_update") {
      list[at] = op.rule;
      return { op: "cond_update", ...own, rule: old };
    }
    list.splice(at, 1);
    if (op.op === "cond_delete") return { op: "cond_insert", ...own, rule: old, at };
    list.splice(op.to, 0, old);
    return { op: "cond_move", ...own, id: op.id, to: at };
  };
  const real = server.handle.bind(server);
  server.handle = (method, url, body, headers) => {
    const path = url.split("?")[0]!;
    const tab = /\/tabs\/([^/]+)\//.exec(path)?.[1];
    if (path.endsWith("/cells/format-view")) {
      const asked = body as FormatViewRequest;
      fake.views.push(asked);
      const own = fake.onView?.(fake.views.length, asked) ?? null;
      if (own !== null) return own;
      const cells = new Map<string, CondStyle>();
      const { r0, c0, r1, c1 } = asked.range;
      if ((r1 - r0 + 1) * (c1 - c0 + 1) > 5_000) return { status: 400, body: { error: "too many cells", code: "invalid_input", details: { field: "range" } } };
      for (let r = r0; r <= r1; r++)
        for (let c = c0; c <= c1; c++) {
          const s = fake.colour(r, c);
          if (s !== undefined) cells.set(`${r}:${c}`, s);
        }
      return { status: 200, body: { rev: server.rev, ...styled(cells), skipped: fake.skipped } };
    }
    if (method === "POST" && path.endsWith("/cells")) {
      const { ops } = body as { ops: CellOp[] };
      if (ops.some(op => op.op.startsWith("cond_") || op.op.startsWith("band_"))) {
        for (const [i, op] of ops.entries()) {
          const no = fake.refuse?.(op) ?? null;
          if (no !== null) return { status: 400, body: { error: `ops[${i}].rule.${no.field}: ${no.reason}`, code: "invalid_input", details: { field: `ops[${i}].rule.${no.field}`, reason: no.reason } } };
        }
        const clash = ops.flatMap(op => (op.op === "band_set" ? fake.bands.filter(b => b.id !== op.band.id && b.range.r0 <= op.band.range.r1 && b.range.r1 >= op.band.range.r0 && b.range.c0 <= op.band.range.c1 && b.range.c1 >= op.band.range.c0) : []))[0];
        if (clash !== undefined) {
          const reason = `Cells in ${rangesText([clash.range])} already have alternating colours. Change those or pick other cells.`;
          return { status: 409, body: { error: reason, code: "object_overlap", details: { index: 0, reason } } };
        }
        const inverse = ops.map(apply).reverse();
        fake.ops.push(...ops);
        server.rev += 1;
        const named = new Set(ops.flatMap(op => ("object" in op && typeof op.object === "string" ? [op.object] : [])));
        return {
          status: 200,
          body: {
            rev: server.rev,
            version: server.workbook.version,
            changed: [],
            styles: [],
            inverse,
            rows: snapshot().rows,
            cols: snapshot().cols,
            reload: false,
            ...(ops.some(op => op.op.startsWith("band_")) ? { banding: [{ tab, bands: [...fake.bands] }] } : {}),
            ...(ops.some(op => ("object" in op && op.object != null) || op.op.startsWith("band_")) ? {} : { cond_formats: [{ tab, rules: [...fake.rules] }] }),
            // As the server does: only the tables whose source was checked say their rules.
            ...(named.size === 0 ? {} : { objects: [{ tab, objects: objects().map((o): SheetObject => (o.type === "table" && named.has(o.id) && (fake.tables.get(o.id) ?? []).length > 0 ? { ...o, cond_formats: [...fake.tables.get(o.id)!] } : o)) }] }),
          },
        };
      }
      const reply = real(method, url, body, headers);
      // Every answer says the revision the server is at from then on.
      const rev = (reply.body as { rev?: number } | undefined)?.rev;
      if (rev !== undefined) server.rev = rev;
      return reply;
    }
    const reply = real(method, url, body, headers);
    if (reply.status !== 200) return reply;
    const said = reply.body as Record<string, unknown>;
    if (path.endsWith("/open") && said.kind === "sheet") {
      const described = objects().map(o => ({
        id: o.id,
        type: o.type,
        name: o.name,
        anchor: o.anchor,
        footprint: null,
        columns: fake.forbidden.has(o.id) ? [] : server.columns,
        data_as_of: null,
        pinned: false,
        px: null,
        fill_sheet: false,
        viz_type: null,
        ...(fake.forbidden.has(o.id) ? { error: "source_forbidden" } : { cond_formats: [...(fake.tables.get(o.id) ?? [])] }),
      }));
      return { ...reply, body: { ...said, warnings: [], sheet: { ...snapshot(), cond_formats: [...fake.rules], banding: [...((server.sheetSnapshot as { banding?: Banding[] } | undefined)?.banding ?? []), ...fake.bands] }, objects: described } };
    }
    if (path.endsWith("/window") && tab !== undefined && objects().some(o => o.id === tab)) {
      const { rows, offset } = said as { rows: unknown[][]; offset: number };
      const cells = new Map<string, CondStyle>();
      rows.forEach((row, r) =>
        row.forEach((_, c) => {
          const s = fake.tableColour(tab, offset + r, c);
          if (s !== undefined) cells.set(`${r}:${c}`, s);
        }),
      );
      if (cells.size > 0 || fake.tableSkipped.length > 0) return { ...reply, body: { ...said, cond: { ...styled(cells), skipped: fake.tableSkipped } } };
    }
    return reply;
  };
  return fake;
}
