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
}

/**
 * One workbook's mocked co-editing server. It applies writes atomically, logs their steps and
 * answers reads from what it holds now.
 */
export class CoeditMockServer {
  rev = 10;
  version = 1;
  readonly tabs = new Map<string, MockTab>();
  readonly log: MockLogEntry[] = [];
  private readonly answers = new Map<string, unknown>();
  private readonly authors = new Map<string, MockPerson>();
  readonly events: EditsEvent[] = [];
  reads = 0;
  writes = 0;
  requests: { path: string; body: unknown; headers: Record<string, string> }[] = [];
  refreshMinMs = 250;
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
      layout_rev: 0,
      doc_rev: 0,
      refresh_point_at: null,
      refresh_min_ms: this.refreshMinMs,
    };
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
    if (typeof client !== "string" || client === "") {
      return { status: 400, body: { error: "client is required with base_rev", code: "invalid_input", details: { field: "client" } } };
    }
    const baseRev = req.body.base_rev;
    if (typeof baseRev !== "number") {
      return { status: 400, body: { error: "base_rev is required", code: "invalid_input", details: { field: "base_rev" } } };
    }
    if (baseRev > this.rev) {
      return { status: 400, body: { error: "base_rev is over the head", code: "invalid_input", details: { field: "base_rev" } } };
    }
    const answerKey = `${client}:${writeId}`;
    const held = this.answers.get(answerKey);
    if (held !== undefined) return { status: 200, body: { ...(held as Record<string, unknown>), reload: false } };
    if (this.nextError !== null) {
      const over = this.nextError(req);
      this.nextError = null;
      if (over !== null) return over;
    }
    const reply = this.applyInternal(req.tab, client, req.body.ops, baseRev);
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
  applyInternal(tab: string, client: string, ops: Record<string, unknown>[], baseRev: number, author?: MockPerson): Record<string, unknown> {
    const who = author ?? this.authorOf(client);
    const t = this.tab(tab);
    const steps: MockWireStep[] = [];
    const changed: MockCell[] = [];
    const inverse: Record<string, unknown>[] = [];
    let rebased = false;
    const later = this.log.filter(e => e.seq > baseRev).flatMap(e => e.steps);
    const touched = new Set<string>();

    for (const raw of ops) {
      const op = { ...raw };
      // Rebase cells and ranges through the steps of the writes after base_rev.
      if (typeof op.op === "string" && op.op !== "insert_rows" && op.op !== "delete_rows" && op.op !== "insert_cols" && op.op !== "delete_cols") {
        const tabOfOp = typeof op.tab === "string" ? op.tab : tab;
        if (tabOfOp === tab) {
          const before = JSON.stringify(op);
          const moved = rebaseOp(op, later);
          if (moved === null) continue;
          Object.assign(op, moved);
          if (JSON.stringify(op) !== before) rebased = true;
        }
      }
      if (op.op === "set") {
        const r = Number(op.r);
        const c = Number(op.c);
        const input = String(op.input ?? "");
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
    for (const k of touched) {
      const cell = t.cells.get(k);
      changed.push(cell === undefined ? { r: Number(k.split(":")[0]), c: Number(k.split(":")[1]), i: null, v: { t: "null" }, f: null, s: 0 } : { ...cell });
    }
    this.rev += 1;
    this.log.push({ seq: this.rev, client, author: who, steps });
    const event = { rev: this.rev, author: who, client, steps, refresh_min_ms: this.refreshMinMs } as unknown as EditsEvent;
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
    };
  }
}

/** The steps after `baseRev` applied to one op's cells: lines move rows and columns; `set` follows. */
function rebaseOp(op: Record<string, unknown>, steps: MockWireStep[]): Record<string, unknown> | null {
  let cell: { r: number; c: number } | null = null;
  let range: MockRange | null = null;
  if (op.op === "set") cell = { r: Number(op.r), c: Number(op.c) };
  else if (op.op === "set_range") range = { r0: Number(op.r), c0: Number(op.c), r1: Number(op.r) + ((op.inputs as string[][])?.length ?? 1) - 1, c1: Number(op.c) + Math.max(0, ...((op.inputs as string[][]) ?? [[]]).map(r => r.length - 1)) };
  else if (op.op === "set_all" || op.op === "clear") range = op.range as MockRange;
  if (cell === null && range === null) return op;
  let dropped = false;
  for (const step of steps) {
    if (step.step !== "lines") continue;
    const tab = step.tab as string;
    if (typeof op.tab === "string" && op.tab !== tab) continue;
    const insert = step.insert as boolean;
    const count = step.count as number;
    const at = step.at as number;
    const axis = step.axis as "rows" | "cols";
    if (cell !== null) {
      let v = axis === "rows" ? cell.r : cell.c;
      if (insert) {
        if (v >= at) v += count;
      } else if (v >= at && v < at + count) dropped = true;
      else if (v >= at + count) v -= count;
      if (axis === "rows") cell.r = v;
      else cell.c = v;
    } else if (range !== null) {
      let a = axis === "rows" ? range.r0 : range.c0;
      let b = axis === "rows" ? range.r1 : range.c1;
      const overlap = Math.max(0, Math.min(b, at + count - 1) - Math.max(a, at) + 1);
      if (overlap >= b - a + 1) dropped = true;
      else if (insert) {
        if (a >= at) a += count;
        if (b >= at) b += count;
      } else {
        a -= Math.max(0, Math.min(a, at + count) - at);
        b -= Math.max(0, Math.min(b + 1, at + count) - at);
      }
      if (axis === "rows") {
        range.r0 = a;
        range.r1 = b;
      } else {
        range.c0 = a;
        range.c1 = b;
      }
    }
    if (dropped) return null;
  }
  if (cell !== null) return { ...op, r: cell.r, c: cell.c };
  if (range !== null) return op.op === "set_range" ? { ...op, r: range.r0, c: range.c0 } : { ...op, range };
  return op;
}

/** A minimal SSE frame. */
export const sse = (event: string, data: unknown): string => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
