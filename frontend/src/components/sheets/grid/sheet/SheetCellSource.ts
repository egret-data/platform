import { DecimalSum } from "../../decimal";
import type { Cell, CellSource } from "../source/CellSource";
import type { EdgeGrid } from "./dataEdge";
import { MergeIndex } from "./merges";
import { columnLetter } from "../theme/sheetTheme";
import type { ApplyOpsResponse, CellOp, CellRange, CellStyle, SheetCell, SheetSnapshot } from "./types";

export const DEFAULT_COL_WIDTH = 120;
export const DEFAULT_ROW_HEIGHT = 21;
const DEFAULT_STYLE: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

/** What the status bar shows for a range: non-empty cells, numeric ones and their sum. `complete` is false when rows of the range are not loaded. */
export interface SelectionStats {
  count: number;
  numeric: number;
  /** The exact sum as a plain decimal string (never a double). */
  sum: string;
  complete: boolean;
}

type Listener = (rows: { from: number; to: number }) => void;

export interface SheetCellSourceOptions {
  /** This tab's name; a `changed` cell that names another tab is not ours. */
  tab: string;
  /** `POST …/cells/read` for one range; absent: a truncated snapshot never loads its rest. */
  readCells?: (range: CellRange, signal?: AbortSignal) => Promise<SheetCell[]>;
}

const key = (r: number, c: number) => `${r}:${c}`;

function abortError(): Error {
  return new DOMException("The operation was aborted.", "AbortError");
}

/**
 * The S1 `CellSource` over a sheet tab: the snapshot, `cells/read` for the rows a truncated snapshot left out, and the
 * `changed` cells of every `ApplyOpsResponse`. Typed text shows at once as "pending" until the server's value replaces it.
 */
export class SheetCellSource implements CellSource {
  readonly tab: string;
  columns: CellSource["columns"] = [];
  frozen = { rows: 0, columns: 0 };

  private readonly readCells: SheetCellSourceOptions["readCells"];
  private readonly listeners = new Set<Listener>();
  private cells = new Map<string, SheetCell>();
  private styles = new Map<number, CellStyle>();
  private pending = new Map<string, string>();
  private colWidths: Record<string, number> = {};
  private rowHeights: Record<string, number> = {};
  private mergeIndex = new MergeIndex([]);
  private rows = 0;
  private cols = 0;
  /** Rows [0, loadedTo) are known; rows a `cells/read` brought in are in `extra`. */
  private loadedTo = 0;
  private extra: { from: number; to: number }[] = [];
  private inflight = new Map<string, Promise<void>>();
  /** The last rows the grid asked for, read again after a `reload: true`. */
  private lastRange: { offset: number; limit: number } | null = null;
  /** The size a hidden line had, so Show brings it back. */
  private readonly remembered = new Map<string, number>();

  constructor(snapshot: SheetSnapshot, options: SheetCellSourceOptions) {
    this.tab = options.tab;
    this.readCells = options.readCells;
    this.load(snapshot);
  }

  private load(snapshot: SheetSnapshot): void {
    this.rows = snapshot.rows;
    this.cols = snapshot.cols;
    this.cells = new Map(snapshot.cells.map(c => [key(c.r, c.c), c]));
    this.styles = new Map(snapshot.styles.map(s => [s.id, s]));
    this.colWidths = { ...snapshot.col_widths };
    this.rowHeights = { ...snapshot.row_heights };
    this.frozen = { ...snapshot.frozen };
    this.mergeIndex = new MergeIndex(snapshot.merges);
    this.pending = new Map();
    this.extra = [];
    // A truncated snapshot holds whole rows up to the last cell it carries (the last row may be cut), so trust rows below it.
    const lastRow = snapshot.cells.reduce((m, c) => Math.max(m, c.r), -1);
    this.loadedTo = snapshot.truncated ? Math.max(0, lastRow) : snapshot.rows;
    this.rebuildColumns();
  }

  private rebuildColumns(): void {
    this.columns = Array.from({ length: this.cols }, (_, c) => ({
      id: columnLetter(c),
      title: columnLetter(c),
      width: this.colWidths[String(c)] ?? DEFAULT_COL_WIDTH,
    }));
  }

  private notify(from: number, to: number): void {
    for (const listener of [...this.listeners]) listener({ from, to });
  }

  rowCount(): number {
    return this.rows;
  }

  colCount(): number {
    return this.cols;
  }

  rowHeight(row: number): number | undefined {
    return this.rowHeights[String(row)];
  }

  /** The rows with a height of their own; a new object each time one changes. */
  sizedRows(): Readonly<Record<string, number>> {
    return this.rowHeights;
  }

  private isLoaded(row: number): boolean {
    return row < this.loadedTo || this.extra.some(e => row >= e.from && row <= e.to);
  }

  peek(row: number, col: number): Cell | undefined {
    if (row < 0 || col < 0 || row >= this.rows || col >= this.cols) return undefined;
    const typed = this.pending.get(key(row, col));
    if (typed !== undefined) return typed === "" ? { t: "null" } : { t: "s", v: typed };
    const cell = this.cells.get(key(row, col));
    if (cell !== undefined) return cell.v;
    return this.isLoaded(row) ? { t: "null" } : undefined;
  }

  /** What the user typed, or the pending text while a request is out. */
  input(row: number, col: number): string {
    return this.pending.get(key(row, col)) ?? this.cells.get(key(row, col))?.i ?? "";
  }

  /** The formatted text the grid draws. */
  display(row: number, col: number): string {
    const typed = this.pending.get(key(row, col));
    if (typed !== undefined) return typed;
    const cell = this.cells.get(key(row, col));
    if (cell === undefined) return "";
    if (cell.f !== null) return cell.f;
    return cell.v.t === "null" ? "" : String(cell.v.v);
  }

  style(row: number, col: number): CellStyle {
    const id = this.cells.get(key(row, col))?.s ?? 0;
    return this.styles.get(id) ?? DEFAULT_STYLE;
  }

  /** The merged area that holds the cell, if any (its top-left cell shows it, the others are hidden). */
  mergeAt(row: number, col: number): CellRange | undefined {
    return this.mergeIndex.at(row, col);
  }

  /** The merge index itself, for selection and arrow-key steps. */
  mergeLookup(): MergeIndex {
    return this.mergeIndex;
  }

  /**
   * The tab as a Ctrl/Cmd+arrow jump reads it: a cell is filled when it shows or holds anything (a typed value still out
   * counts). Rows a truncated snapshot has not loaded read as empty.
   */
  edgeGrid(): EdgeGrid {
    let row = -1;
    let col = -1;
    const see = (k: string) => {
      const [r, c] = k.split(":").map(Number) as [number, number];
      if (this.display(r, c) === "" && this.input(r, c) === "") return;
      row = Math.max(row, r);
      col = Math.max(col, c);
    };
    for (const k of this.cells.keys()) see(k);
    for (const k of this.pending.keys()) see(k);
    return { filled: (r, c) => this.display(r, c) !== "" || this.input(r, c) !== "", merges: this.mergeIndex, rows: this.rows, cols: this.cols, last: { row, col } };
  }

  /** Every merged area of the tab, sorted by top-left cell. */
  merges(): readonly CellRange[] {
    return this.mergeIndex.list;
  }

  /** The displayed text of every loaded, non-empty cell of one column (autofit). */
  loadedDisplays(col: number): string[] {
    const out: string[] = [];
    for (const cell of this.cells.values()) {
      if (cell.c !== col) continue;
      const text = this.display(cell.r, col);
      if (text !== "") out.push(text);
    }
    return out;
  }

  /**
   * Count, numeric count and sum of the loaded cells in a range. Only number cells (`t: "n"`) are summed: text that looks
   * numeric ("1,200") is counted, never added. Reads the stored cells when the range holds more addresses than there are
   * cells, so a whole-sheet selection stays cheap.
   */
  selectionStats(range: CellRange): SelectionStats {
    const r1 = Math.min(range.r1, this.rows - 1);
    const c1 = Math.min(range.c1, this.cols - 1);
    const { r0, c0 } = range;
    let complete = true;
    for (let r = r0; r <= r1; r++) {
      if (!this.isLoaded(r)) {
        complete = false;
        break;
      }
    }
    const area = Math.max(0, r1 - r0 + 1) * Math.max(0, c1 - c0 + 1);
    const addresses: [number, number][] = [];
    if (area <= this.cells.size + this.pending.size) {
      for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) addresses.push([r, c]);
    } else {
      const seen = new Set<string>();
      for (const k of [...this.cells.keys(), ...this.pending.keys()]) {
        if (seen.has(k)) continue;
        seen.add(k);
        const [r, c] = k.split(":").map(Number) as [number, number];
        if (r >= r0 && r <= r1 && c >= c0 && c <= c1) addresses.push([r, c]);
      }
    }
    let count = 0;
    let numeric = 0;
    const sum = new DecimalSum();
    for (const [r, c] of addresses) {
      const cell = this.peek(r, c);
      if (cell === undefined || cell.t === "null") continue;
      count += 1;
      if (cell.t !== "n") continue;
      if (!sum.add(cell.v)) continue;
      numeric += 1;
    }
    return { count, numeric, sum: sum.toString(), complete };
  }

  isPending(row: number, col: number): boolean {
    return this.pending.has(key(row, col));
  }

  setPending(items: readonly { r: number; c: number; input: string }[]): void {
    if (items.length === 0) return;
    for (const item of items) this.pending.set(key(item.r, item.c), item.input);
    this.notify(Math.min(...items.map(i => i.r)), Math.max(...items.map(i => i.r)));
  }

  clearPending(): void {
    if (this.pending.size === 0) return;
    const rows = [...this.pending.keys()].map(k => Number(k.split(":")[0]));
    this.pending.clear();
    this.notify(Math.min(...rows), Math.max(...rows));
  }

  /** True when rows can be read by range (a `reload: true` is then answered by re-reading, not by re-opening). */
  get canRead(): boolean {
    return this.readCells !== undefined;
  }

  /** Applies one response. `reload: true` (too many changes to list) drops the cached cells when they can be read again; the caller then calls `reloadVisible`. */
  merge(response: ApplyOpsResponse): { reload: boolean } {
    this.applyShape(response);
    if (response.reload) {
      if (this.readCells !== undefined) {
        this.cells.clear();
        this.pending.clear();
        this.loadedTo = 0;
        this.extra = [];
        this.notify(0, Math.max(0, this.rows - 1));
      }
      return { reload: true };
    }
    for (const style of response.styles) this.styles.set(style.id, style);
    let from = Infinity;
    let to = -1;
    for (const cell of response.changed) {
      // `tab` is set only on a cell of another tab; absent or null means the open tab.
      if (cell.tab != null && cell.tab !== this.tab) continue;
      const k = key(cell.r, cell.c);
      this.pending.delete(k);
      if (cell.i === null && cell.v.t === "null" && cell.s === 0) this.cells.delete(k);
      else this.cells.set(k, cell);
      from = Math.min(from, cell.r);
      to = Math.max(to, cell.r);
    }
    if (to >= 0) this.notify(from, to);
    return { reload: false };
  }

  private applyShape(response: ApplyOpsResponse): void {
    // The server sends the whole merge list of a tab whose merges changed (a merge, an unmerge, a line insert, an undo).
    const own = response.merges?.find(m => m.tab === this.tab);
    if (own !== undefined) {
      this.mergeIndex = new MergeIndex(own.ranges);
      this.notify(0, Math.max(0, this.rows - 1));
    }
    if (response.rows !== this.rows || response.cols !== this.cols) {
      this.rows = response.rows;
      this.cols = response.cols;
      this.rebuildColumns();
    }
  }

  /** Re-reads the rows the grid last showed. */
  async reloadVisible(signal?: AbortSignal): Promise<void> {
    if (this.lastRange === null) return;
    await this.ensure(this.lastRange.offset, this.lastRange.limit, signal);
  }

  /**
   * The live view: reads the rows the grid last showed again and swaps them in, whatever was cached, so another editor's change
   * appears and a cell they emptied goes. The old cells stay on screen until the answer arrives (no flash), a cell the person
   * is typing keeps its text, and an aborted read changes nothing. Returns true when an answered cell uses a style this source
   * has not got (the editor made a new look): only a re-open brings the style table, so the caller asks for one.
   */
  async refreshVisible(signal?: AbortSignal): Promise<boolean> {
    if (this.readCells === undefined || this.lastRange === null || this.cols === 0) return false;
    const first = Math.max(0, this.lastRange.offset);
    const last = Math.min(this.rows - 1, this.lastRange.offset + this.lastRange.limit - 1);
    if (last < first) return false;
    const fresh = await this.readCells({ r0: first, c0: 0, r1: last, c1: this.cols - 1 }, signal);
    if (signal?.aborted === true) throw abortError();
    for (const k of [...this.cells.keys()]) {
      const row = Number(k.split(":")[0]);
      if (row >= first && row <= last) this.cells.delete(k);
    }
    let unknownStyle = false;
    for (const c of fresh) {
      this.cells.set(key(c.r, c.c), c);
      if (c.s !== 0 && !this.styles.has(c.s)) unknownStyle = true;
    }
    this.extra.push({ from: first, to: last });
    this.notify(first, last);
    return unknownStyle;
  }

  /** Brings a successful `resize` or `freeze` op into the source (the reply does not carry them). */
  applyLayout(ops: readonly CellOp[]): void {
    let changed = false;
    for (const op of ops) {
      if ("tab" in op && op.tab != null && op.tab !== this.tab) continue;
      if (op.op === "resize") {
        Object.assign(this.colWidths, op.cols ?? {});
        this.rowHeights = { ...this.rowHeights, ...(op.rows ?? {}) };
        changed = true;
      } else if (op.op === "freeze") {
        this.frozen = { rows: op.rows, columns: op.columns };
        changed = true;
      }
    }
    if (!changed) return;
    this.rebuildColumns();
    this.notify(0, Math.max(0, this.rows - 1));
  }

  /** The error message (`m`) of an error cell, when the server sent one. */
  errorMessage(row: number, col: number): string | null {
    const v = this.cells.get(key(row, col))?.v;
    return v?.t === "e" ? (v.m ?? null) : null;
  }

  /** The size of a line now: 0 when hidden. */
  size(axis: "row" | "col", index: number): number {
    return axis === "col" ? (this.colWidths[String(index)] ?? DEFAULT_COL_WIDTH) : (this.rowHeights[String(index)] ?? DEFAULT_ROW_HEIGHT);
  }

  recall(axis: "row" | "col", index: number): number | undefined {
    return this.remembered.get(`${axis}:${index}`);
  }

  remember(axis: "row" | "col", index: number, px: number): void {
    this.remembered.set(`${axis}:${index}`, px);
  }

  /** The tab was re-opened: swap the whole snapshot. */
  replace(snapshot: SheetSnapshot): void {
    this.load(snapshot);
    this.notify(0, Math.max(0, this.rows - 1));
  }

  async ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void> {
    if (signal?.aborted === true) throw abortError();
    if (limit > 0) this.lastRange = { offset, limit };
    if (this.readCells === undefined || limit <= 0 || this.cols === 0) return;
    const first = Math.max(0, offset);
    const last = Math.min(this.rows - 1, offset + limit - 1);
    let row = first;
    const jobs: Promise<void>[] = [];
    while (row <= last) {
      if (this.isLoaded(row)) {
        row++;
        continue;
      }
      let end = row;
      while (end + 1 <= last && !this.isLoaded(end + 1)) end++;
      jobs.push(this.read(row, end, signal));
      row = end + 1;
    }
    await Promise.all(jobs);
  }

  private read(from: number, to: number, signal: AbortSignal | undefined): Promise<void> {
    const id = `${from}-${to}`;
    const existing = this.inflight.get(id);
    if (existing !== undefined) return existing;
    const job = (async () => {
      const cells = await this.readCells!({ r0: from, c0: 0, r1: to, c1: this.cols - 1 }, signal);
      if (signal?.aborted === true) throw abortError();
      for (const cell of cells) this.cells.set(key(cell.r, cell.c), cell);
      this.extra.push({ from, to });
      this.notify(from, to);
    })().finally(() => this.inflight.delete(id));
    this.inflight.set(id, job);
    return job;
  }

  subscribe(onChange: Listener): () => void {
    this.listeners.add(onChange);
    return () => this.listeners.delete(onChange);
  }
}
