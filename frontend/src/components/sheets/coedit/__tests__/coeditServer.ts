// The mocked co-editing server (T1 contract): one workbook, sheet tabs, a write log, retries by
// write id, the steps of every write and the `edits` event stream. T13's tests, T14/T16 and the
// mocked browser spec all use this one file. It keeps to the contract: `base_rev` and `client`
// are required with the write id, a retried write answers its first answer and writes nothing,
// steps carry places only, and a read is computed for the reader from the current cells.
import type { EditsEvent } from "../../../../api/generated/model";

/** The generated shapes this file needs, kept loose so it imports no app code. */
export interface MockRange {
  r0: number;
  c0: number;
  r1: number;
  c1: number;
}

export interface MockWireStep {
  step: "lines" | "moved" | "cells" | "sheet" | "doc";
  [field: string]: unknown;
}

export interface MockCell {
  r: number;
  c: number;
  i: string | null;
  v: { t: "s" | "n" | "b" | "null" | "e"; v?: string | number | boolean; m?: string };
  f: string | null;
  s: number;
}

export interface MockPerson {
  id: string;
  name: string;
}

export interface MockLogEntry {
  seq: number;
  client: string;
  author: MockPerson;
  steps: MockWireStep[];
}

export interface MockReply {
  status: number;
  body?: unknown;
  headers?: Record<string, string>;
}

export interface MockTab {
  rows: number;
  cols: number;
  cells: Map<string, MockCell>;
}

const key = (r: number, c: number) => `${r}:${c}`;

/** The route's limits (contract and `routes_cells.rs`). */
export const MOCK_MAX_OPS = 500;
export const MOCK_MAX_CELLS = 100_000;
const MOCK_MAX_LOG_GAP = 5000;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function coveredBy(op: Record<string, unknown>): number {
  if (op.op === "set") return 1;
  if (op.op === "set_range") return (op.inputs as string[][]).reduce((n, row) => n + row.length, 0);
  const range = op.range as MockRange | undefined;
  return range === undefined ? 0 : (range.r1 - range.r0 + 1) * (range.c1 - range.c0 + 1);
}

export interface MockDropped {
  index: number;
  cells: number;
  reason: "deleted" | "changed_by_other";
  by?: MockPerson;
}

function valueOf(input: string): MockCell["v"] {
  if (input === "") return { t: "null" };
  if (/^-?\d+(\.\d+)?$/.test(input)) return { t: "n", v: input };
  if (input === "true" || input === "false") return { t: "b", v: input };
  return { t: "s", v: input };
}

function cellOf(r: number, c: number, input: string): MockCell {
  return { r, c, i: input, v: valueOf(input), f: input.startsWith("=") ? input : null, s: 0 };
}

export interface MockWriteRequest {
  tab: string;
  body: {
    session?: string | null;
    base_rev?: number;
    client?: string;
    undo?: boolean;
    ops: Record<string, unknown>[];
  };
  headers: Record<string, string>;
  /** The signed-in person; without one, the person `client` was registered for. */
  author?: MockPerson;
}

/**
 * One workbook's mocked co-editing server. It applies writes atomically, logs their steps and
 * answers reads from what it holds now.
 */
export class CoeditMockServer {
  rev = 10;
  version = 1;
  /** The rev of the last write that moved lines or cells, and of the last one that asks others to open the tab again. */
  layoutRev = 0;
  docRev = 0;
  readonly tabs = new Map<string, MockTab>();
  readonly log: MockLogEntry[] = [];
  private readonly answers = new Map<string, unknown>();
  private readonly authors = new Map<string, MockPerson>();
  readonly events: EditsEvent[] = [];
  reads = 0;
  writes = 0;
  requests: { path: string; body: unknown; headers: Record<string, string> }[] = [];
  /** `hub::coedit_refresh_min_ms` for a workbook with few people in it. */
  refreshMinMs = 1000;
  /** The oldest rev the log still reaches back to: a `base_rev` under it answers `version_too_old`. */
  logFloor = 0;
  /** When set, the next write answers this instead of applying (op_rejected, coedit_full, 501, ...). */
  nextError: ((req: MockWriteRequest) => MockReply | null) | null = null;
  /** When set, the next write applies and is logged, then the reply is replaced by this (a dropped connection). */
  loseNextAnswer: ((key: string) => void) | null = null;

  constructor(tabs: { key: string; rows?: number; cols?: number; cells?: MockCell[] }[] = [{ key: "s1", rows: 40, cols: 26 }, { key: "s2", rows: 40, cols: 26 }]) {
    for (const tab of tabs) {
      const cells = new Map<string, MockCell>();
      for (const cell of tab.cells ?? []) cells.set(key(cell.r, cell.c), { ...cell });
      this.tabs.set(tab.key, { rows: tab.rows ?? 40, cols: tab.cols ?? 26, cells });
    }
    this.authors.set("c-lan", { id: "u2", name: "Lan" });
    this.authors.set("c-minh", { id: "u3", name: "Minh" });
  }

  registerClient(client: string, person: MockPerson): void {
    this.authors.set(client, person);
  }

  authorOf(client: string): MockPerson {
    return this.authors.get(client) ?? { id: `u-${client}`, name: "Someone" };
  }

  tab(tab: string): MockTab {
    let t = this.tabs.get(tab);
    if (t === undefined) {
      t = { rows: 40, cols: 26, cells: new Map() };
      this.tabs.set(tab, t);
    }
    return t;
  }

  /** The non-empty cells of a tab, at the server's coordinates. */
  cellsOf(tab: string): MockCell[] {
    return [...this.tab(tab).cells.values()].map(c => ({ ...c }));
  }

  snapshot(tab: string): Record<string, unknown> {
    const t = this.tab(tab);
    return {
      rows: t.rows,
      cols: t.cols,
      cells: [...t.cells.values()].map(c => ({ ...c })),
      styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
      col_widths: {},
      row_heights: {},
      frozen: { rows: 0, columns: 0 },
      merges: [],
      truncated: false,
    };
  }

  readCells(tab: string, range: MockRange): { cells: MockCell[] } {
    this.reads += 1;
    const t = this.tab(tab);
    const cells: MockCell[] = [];
    for (const cell of t.cells.values()) {
      if (cell.r >= range.r0 && cell.r <= range.r1 && cell.c >= range.c0 && cell.c <= range.c1) cells.push({ ...cell });
    }
    cells.sort((a, b) => a.r - b.r || a.c - b.c);
    return { cells };
  }

  editState(mode: "coedit" | "lease" = "coedit"): Record<string, unknown> {
    return {
      ...(mode === "coedit" ? { mode: "coedit" } : {}),
      status: "free",
      holder: null,
      remaining_ms: null,
      idle_ms: null,
      handover: null,
      requests: [],
      can: { edit: true, take_over: false, comment: true },
      rev: this.rev,
      version: this.version,
      layout_rev: this.layoutRev,
      doc_rev: this.docRev,
      refresh_point_at: null,
      refresh_min_ms: this.refreshMinMs,
    };
  }

  /**
   * What the real stream sends once a reader's last rev is `since` (`routes_stream.rs`): an `edits` frame per logged write,
   * then one `rev` frame with the counters. A `rev` frame carries no cells: it is how values that depend on a write, which
   * `edits` does not list, get read.
   */
  frames(since: number): string {
    const later = this.events.filter(e => e.rev > since);
    if (later.length === 0) return "";
    const counters = { rev: this.rev, version: this.version, layout_rev: this.layoutRev, doc_rev: this.docRev, refresh_min_ms: this.refreshMinMs };
    return later.map(e => sse("edits", e)).join("") + sse("rev", counters);
  }

  /** What a new or returning stream starts with: `hello`, then the writes after `from`, or `resync` when the log is past it. */
  helloFrames(from?: number): string {
    const hello = sse("hello", this.editState("coedit"));
    if (from === undefined) return hello;
    if (from < this.logFloor) return hello + sse("resync", { reason: "too_old" });
    return hello + this.events.filter(e => e.rev > from).map(e => sse("edits", e)).join("");
  }

  /** One write, as `POST …/tabs/{tab}/cells` receives it. */
  write(req: MockWriteRequest): MockReply {
    this.writes += 1;
    this.requests.push({ path: `/tabs/${req.tab}/cells`, body: req.body, headers: req.headers });
    const writeId = req.headers["X-Egret-Sheet-Write"] ?? req.headers["x-egret-sheet-write"];
    if (writeId === undefined || writeId === "") {
      return { status: 400, body: { error: "X-Egret-Sheet-Write is required", code: "invalid_input", details: { field: "X-Egret-Sheet-Write" } } };
    }
    const client = req.body.client;
    if (typeof client !== "string" || !UUID.test(client)) {
      return { status: 400, body: { error: "client is required with base_rev", code: "invalid_input", details: { field: "client" } } };
    }
    const baseRev = req.body.base_rev;
    if (typeof baseRev !== "number") {
      return { status: 400, body: { error: "base_rev is required", code: "invalid_input", details: { field: "base_rev" } } };
    }
    if (baseRev > this.rev) {
      return { status: 400, body: { error: "base_rev is over the head", code: "invalid_input", details: { field: "base_rev" } } };
    }
    if (req.body.ops.length > MOCK_MAX_OPS) {
      return { status: 400, body: { error: `at most ${MOCK_MAX_OPS} ops per request (got ${req.body.ops.length})`, code: "invalid_input", details: { field: "ops" } } };
    }
    const covered = req.body.ops.reduce((n, op) => n + coveredBy(op), 0);
    if (covered > MOCK_MAX_CELLS) {
      return { status: 413, body: { error: `One change can touch 100,000 cells; this one touches ${covered}`, code: "sheet_too_large" } };
    }
    const answerKey = `${client}:${writeId}`;
    const held = this.answers.get(answerKey);
    if (held !== undefined) return { status: 200, body: { ...(held as Record<string, unknown>), changed: [], reload: true } };
    if (this.rev - baseRev > MOCK_MAX_LOG_GAP || baseRev < this.logFloor) {
      return { status: 409, body: { error: "This version is too old", code: "version_too_old", details: { current_rev: this.rev } } };
    }
    if (this.nextError !== null) {
      const over = this.nextError(req);
      this.nextError = null;
      if (over !== null) return over;
    }
    const reply = this.applyInternal(req.tab, client, req.body.ops, baseRev, req.author, req.body.undo === true);
    this.answers.set(answerKey, reply);
    if (this.loseNextAnswer !== null) {
      const lose = this.loseNextAnswer;
      this.loseNextAnswer = null;
      lose(answerKey);
      return { status: 503, body: { error: "unavailable", code: "unavailable" } };
    }
    return { status: 200, body: reply };
  }

  /** Another person's write, applied on the server and announced as an `edits` event. */
  foreign(tab: string, client: string, ops: Record<string, unknown>[], author?: MockPerson): { reply: Record<string, unknown>; event: EditsEvent } {
    const who = author ?? this.authorOf(client);
    this.authors.set(client, who);
    const reply = this.applyInternal(tab, client, ops, this.rev, who);
    const event = this.events[this.events.length - 1]!;
    return { reply, event };
  }

  /** Applies a write with the person of `client`, answering its steps and event. */
  applyInternal(tab: string, client: string, ops: Record<string, unknown>[], baseRev: number, author?: MockPerson, undo = false): Record<string, unknown> {
    const who = author ?? this.authorOf(client);
    const t = this.tab(tab);
    const steps: MockWireStep[] = [];
    const changed: MockCell[] = [];
    const inverse: Record<string, unknown>[] = [];
    let rebased = false;
    const later = this.log.filter(e => e.seq > baseRev).flatMap(e => e.steps);
    const touched = new Set<string>();

    const dropped: MockDropped[] = [];
    const carried: Record<string, unknown>[] = [];
    const origin: number[] = [];
    const keptByOther = new Map<string, { index: number; cells: number; by: MockPerson }>();
    /** Another client's write to this cell after base_rev: an undo leaves it and names its author. */
    const protectedBy = (tabKey: string, r: number, c: number): MockPerson | null => {
      let keep: MockPerson | null = null;
      for (const entry of this.log) {
        if (entry.seq <= baseRev || entry.client === client) continue;
        for (const step of entry.steps) {
          if (step.step !== "cells") continue;
          const stepTab = typeof step.tab === "string" ? step.tab : tab;
          if (stepTab !== tabKey) continue;
          const ranges = step.ranges as MockRange[] | undefined;
          if (ranges?.some(rg => r >= rg.r0 && r <= rg.r1 && c >= rg.c0 && c <= rg.c1)) keep = entry.author;
        }
      }
      return keep;
    };
    const dropOther = (index: number, by: MockPerson): void => {
      const at = `${index}\u0000${by.id}`;
      const held = keptByOther.get(at);
      if (held === undefined) keptByOther.set(at, { index, cells: 1, by });
      else held.cells += 1;
    };
    ops.forEach((raw, index) => {
      // Rebase cells and ranges through the steps of the writes after base_rev.
      if (typeof raw.tab === "string" && raw.tab !== tab) {
        carried.push({ ...raw });
        origin.push(index);
        return;
      }
      const moved = rebaseOp(raw, later);
      if (moved.lost > 0) dropped.push({ index, cells: moved.lost, reason: "deleted" });
      if (JSON.stringify(moved.ops) !== JSON.stringify([raw])) rebased = true;
      for (const op of moved.ops) {
        carried.push(op);
        origin.push(index);
      }
    });

    for (const [at, op] of carried.entries()) {
      const opIndex = origin[at] ?? 0;
      if (op.op === "set") {
        const r = Number(op.r);
        const c = Number(op.c);
        const input = String(op.input ?? "");
        if (undo) {
          const by = protectedBy(tab, r, c);
          if (by !== null) {
            dropOther(opIndex, by);
            continue;
          }
        }
        const old = t.cells.get(key(r, c));
        inverse.push(old === undefined ? { op: "set", r, c, input: "" } : { op: "set", r, c, input: old.i ?? "" });
        if (input === "") t.cells.delete(key(r, c));
        else t.cells.set(key(r, c), cellOf(r, c, input));
        touched.add(key(r, c));
        steps.push({ step: "cells", tab, ranges: [{ r0: r, c0: c, r1: r, c1: c }] });
      } else if (op.op === "set_range") {
        const inputs = (op.inputs as string[][]) ?? [];
        const r0 = Number(op.r);
        const c0 = Number(op.c);
        const ranges: MockRange[] = [];
        inputs.forEach((row, i) =>
          row.forEach((input, j) => {
            const r = r0 + i;
            const c = c0 + j;
            if (undo) {
              const by = protectedBy(tab, r, c);
              if (by !== null) {
                dropOther(opIndex, by);
                return;
              }
            }
            const old = t.cells.get(key(r, c));
            inverse.push(old === undefined ? { op: "set", r, c, input: "" } : { op: "set", r, c, input: old.i ?? "" });
            if (input === "") t.cells.delete(key(r, c));
            else t.cells.set(key(r, c), cellOf(r, c, input));
            touched.add(key(r, c));
            ranges.push({ r0: r, c0: c, r1: r, c1: c });
          }),
        );
        if (ranges.length > 0) steps.push({ step: "cells", tab, ranges });
      } else if (op.op === "set_all") {
        const range = op.range as MockRange;
        const input = String(op.input ?? "");
        const ranges: MockRange[] = [];
        for (let r = range.r0; r <= range.r1; r++) {
          for (let c = range.c0; c <= range.c1; c++) {
            if (undo) {
              const by = protectedBy(tab, r, c);
              if (by !== null) {
                dropOther(opIndex, by);
                continue;
              }
            }
            const old = t.cells.get(key(r, c));
            inverse.push(old === undefined ? { op: "set", r, c, input: "" } : { op: "set", r, c, input: old.i ?? "" });
            if (input === "") t.cells.delete(key(r, c));
            else t.cells.set(key(r, c), cellOf(r, c, input));
            touched.add(key(r, c));
          }
        }
        ranges.push(range);
        steps.push({ step: "cells", tab, ranges });
      } else if (op.op === "clear") {
        const range = op.range as MockRange;
        for (let r = range.r0; r <= range.r1; r++) {
          for (let c = range.c0; c <= range.c1; c++) {
            if (undo) {
              const by = protectedBy(tab, r, c);
              if (by !== null) {
                dropOther(opIndex, by);
                continue;
              }
            }
            const old = t.cells.get(key(r, c));
            if (old === undefined) continue;
            inverse.push({ op: "set", r, c, input: old.i ?? "" });
            t.cells.delete(key(r, c));
            touched.add(key(r, c));
          }
        }
        steps.push({ step: "cells", tab, ranges: [range] });
      } else if (op.op === "insert_rows" || op.op === "delete_rows") {
        const at = Number(op.at);
        const count = Number(op.count);
        const insert = op.op === "insert_rows";
        const next = new Map<string, MockCell>();
        for (const cell of t.cells.values()) {
          let r = cell.r;
          if (insert) {
            if (r >= at) r += count;
          } else if (r >= at && r < at + count) continue;
          else if (r >= at + count) r -= count;
          next.set(key(r, cell.c), { ...cell, r });
        }
        t.cells.clear();
        for (const [k, v] of next) t.cells.set(k, v);
        t.rows = Math.max(1, t.rows + (insert ? count : -count));
        steps.push({ step: "lines", tab, axis: "rows", at, count, insert });
      } else if (op.op === "insert_cols" || op.op === "delete_cols") {
        const at = Number(op.at);
        const count = Number(op.count);
        const insert = op.op === "insert_cols";
        const next = new Map<string, MockCell>();
        for (const cell of t.cells.values()) {
          let c = cell.c;
          if (insert) {
            if (c >= at) c += count;
          } else if (c >= at && c < at + count) continue;
          else if (c >= at + count) c -= count;
          next.set(key(cell.r, c), { ...cell, c });
        }
        t.cells.clear();
        for (const [k, v] of next) t.cells.set(k, v);
        t.cols = Math.max(1, t.cols + (insert ? count : -count));
        steps.push({ step: "lines", tab, axis: "cols", at, count, insert });
      }
    }
    for (const keep of keptByOther.values()) dropped.push({ index: keep.index, cells: keep.cells, reason: "changed_by_other", by: keep.by });
    for (const op of carried) if (op.op === "move") this.applyMove(tab, op, steps, touched);
    for (const k of touched) {
      const cell = t.cells.get(k);
      changed.push(cell === undefined ? { r: Number(k.split(":")[0]), c: Number(k.split(":")[1]), i: null, v: { t: "null" }, f: null, s: 0 } : { ...cell });
    }
    this.rev += 1;
    if (steps.some(s => s.step === "lines" || s.step === "moved")) this.layoutRev = this.rev;
    // A client id belongs to the first person who wrote under it: anyone else's write is kept under their own id.
    const kept = this.log.some(e => e.client === client && e.author.id !== who.id) ? who.id : client;
    this.log.push({ seq: this.rev, client: kept, author: who, steps });
    const event = { rev: this.rev, author: who, client: kept, steps, refresh_min_ms: this.refreshMinMs } as unknown as EditsEvent;
    this.events.push(event);
    return {
      rev: this.rev,
      version: this.version,
      changed,
      styles: [],
      inverse,
      rows: t.rows,
      cols: t.cols,
      reload: false,
      ...(rebased ? { rebased: true } : {}),
      ...(dropped.length > 0 ? { dropped } : {}),
    };
  }

  /** A cut and paste inside one tab: the cells go to `dst`, and the step says so. */
  private applyMove(tab: string, op: Record<string, unknown>, steps: MockWireStep[], touched: Set<string>): void {
    const t = this.tab(tab);
    const src = (op.src as { range: MockRange }).range;
    const dst = op.dst as { r: number; c: number };
    const taken: MockCell[] = [];
    for (const [k, cell] of [...t.cells]) {
      if (cell.r < src.r0 || cell.r > src.r1 || cell.c < src.c0 || cell.c > src.c1) continue;
      taken.push(cell);
      t.cells.delete(k);
      touched.add(k);
    }
    for (let r = dst.r; r <= dst.r + src.r1 - src.r0; r++) {
      for (let c = dst.c; c <= dst.c + src.c1 - src.c0; c++) {
        if (t.cells.delete(key(r, c))) touched.add(key(r, c));
      }
    }
    for (const cell of taken) {
      const r = dst.r + cell.r - src.r0;
      const c = dst.c + cell.c - src.c0;
      t.cells.set(key(r, c), { ...cell, r, c });
      touched.add(key(r, c));
    }
    steps.push({ step: "moved", from: tab, src, to: tab, dst });
  }
}

/** One rect after a `lines` step, in pieces: deleted lines go, inserted ones are not part of it. */
function shiftRect(rect: MockRange, step: MockWireStep): MockRange[] {
  const rows = step.axis === "rows";
  const at = step.at as number;
  const count = step.count as number;
  const from = rows ? rect.r0 : rect.c0;
  const to = rows ? rect.r1 : rect.c1;
  const spans: [number, number][] = [];
  if (step.insert === true) {
    if (to < at) spans.push([from, to]);
    else if (from >= at) spans.push([from + count, to + count]);
    else spans.push([from, at - 1], [at + count, to + count]);
  } else {
    const a = from - Math.max(0, Math.min(from, at + count) - at);
    const b = to - Math.max(0, Math.min(to + 1, at + count) - at);
    if (b >= a) spans.push([a, b]);
  }
  return spans.map(([a, b]) => (rows ? { ...rect, r0: a, r1: b } : { ...rect, c0: a, c1: b }));
}

const areaOf = (r: MockRange) => (r.r1 - r.r0 + 1) * (r.c1 - r.c0 + 1);

/** One rect through every step, and how many of its cells lost their place. */
function shiftThrough(rect: MockRange, steps: MockWireStep[]): { rects: MockRange[]; lost: number } {
  let rects = [rect];
  for (const step of steps) if (step.step === "lines") rects = rects.flatMap(r => shiftRect(r, step));
  return { rects, lost: areaOf(rect) - rects.reduce((n, r) => n + areaOf(r), 0) };
}

/** The steps after `baseRev` applied to one op: none, one or several ops, and the cells with no place. */
function rebaseOp(op: Record<string, unknown>, steps: MockWireStep[]): { ops: Record<string, unknown>[]; lost: number } {
  const one = (r: number, c: number) => ({ r0: r, c0: c, r1: r, c1: c });
  if (!steps.some(s => s.step === "lines")) return { ops: [{ ...op }], lost: 0 };
  if (op.op === "set") {
    const { rects, lost } = shiftThrough(one(Number(op.r), Number(op.c)), steps);
    return { ops: rects.map(r => ({ ...op, r: r.r0, c: r.c0 })), lost };
  }
  if (op.op === "set_range") {
    const ops: Record<string, unknown>[] = [];
    let lost = 0;
    (op.inputs as string[][]).forEach((row, i) =>
      row.forEach((input, j) => {
        const moved = shiftThrough(one(Number(op.r) + i, Number(op.c) + j), steps);
        lost += moved.lost;
        for (const at of moved.rects) ops.push({ op: "set", r: at.r0, c: at.c0, input });
      }),
    );
    return { ops, lost };
  }
  if (op.op === "set_all" || op.op === "clear") {
    const { rects, lost } = shiftThrough(op.range as MockRange, steps);
    return { ops: rects.map(range => ({ ...op, range })), lost };
  }
  if (op.op === "insert_rows" || op.op === "delete_rows" || op.op === "insert_cols" || op.op === "delete_cols") {
    const axis = op.op === "insert_rows" || op.op === "delete_rows" ? "rows" : "cols";
    const insert = op.op === "insert_rows" || op.op === "insert_cols";
    const at = Number(op.at);
    const count = Number(op.count);
    // The span of lines to delete, or the line to insert before, moved like any position.
    const rect = axis === "rows" ? { r0: at, c0: 0, r1: at + (insert ? 0 : count - 1), c1: 0 } : { r0: 0, c0: at, r1: 0, c1: at + (insert ? 0 : count - 1) };
    const { rects } = shiftThrough(rect, steps.filter(s => s.step === "lines" && s.axis === axis));
    if (insert) return { ops: [{ ...op, at: axis === "rows" ? (rects[0]?.r0 ?? at) : (rects[0]?.c0 ?? at) }], lost: 0 };
    // From the far end, so the pieces do not move each other.
    return {
      ops: rects.reverse().map(r => ({ ...op, at: axis === "rows" ? r.r0 : r.c0, count: axis === "rows" ? r.r1 - r.r0 + 1 : r.c1 - r.c0 + 1 })),
      lost: 0,
    };
  }
  if (op.op === "move") {
    const src = (op.src as { tab: string; range: MockRange }).range;
    const dst = op.dst as { r: number; c: number };
    const from = shiftThrough(src, steps).rects;
    const to = shiftThrough(one(dst.r, dst.c), steps).rects[0];
    if (from.length !== 1 || to === undefined) return { ops: [], lost: areaOf(src) };
    return { ops: [{ ...op, src: { ...(op.src as object), range: from[0] }, dst: { ...dst, r: to.r0, c: to.c0 } }], lost: 0 };
  }
  return { ops: [{ ...op }], lost: 0 };
}

/** A minimal SSE frame. */
export const sse = (event: string, data: unknown): string => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
