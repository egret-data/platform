import type { Cell, CellSource } from "../source/CellSource";
import { columnLetter } from "../theme/sheetTheme";
import type { ApplyOpsResponse, CellRange, CellStyle, SheetCell, SheetSnapshot } from "./types";

export const DEFAULT_COL_WIDTH = 100;
const DEFAULT_STYLE: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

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
  private rows = 0;
  private cols = 0;
  /** Rows [0, loadedTo) are known; rows a `cells/read` brought in are in `extra`. */
  private loadedTo = 0;
  private extra: { from: number; to: number }[] = [];
  private inflight = new Map<string, Promise<void>>();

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

  /** Applies one response; `reload: true` changes nothing and tells the caller to re-open the tab. */
  merge(response: ApplyOpsResponse): { reload: boolean } {
    if (response.reload) return { reload: true };
    for (const style of response.styles) this.styles.set(style.id, style);
    let from = Infinity;
    let to = -1;
    for (const cell of response.changed) {
      if (cell.tab !== undefined && cell.tab !== this.tab) continue;
      const k = key(cell.r, cell.c);
      this.pending.delete(k);
      if (cell.i === null && cell.v.t === "null" && cell.s === 0) this.cells.delete(k);
      else this.cells.set(k, cell);
      from = Math.min(from, cell.r);
      to = Math.max(to, cell.r);
    }
    if (response.rows !== this.rows || response.cols !== this.cols) {
      this.rows = response.rows;
      this.cols = response.cols;
      this.rebuildColumns();
    }
    if (to >= 0) this.notify(from, to);
    return { reload: false };
  }

  /** The tab was re-opened: swap the whole snapshot. */
  replace(snapshot: SheetSnapshot): void {
    this.load(snapshot);
    this.notify(0, Math.max(0, this.rows - 1));
  }

  async ensure(offset: number, limit: number, signal?: AbortSignal): Promise<void> {
    if (signal?.aborted === true) throw abortError();
    if (this.readCells === undefined || limit <= 0) return;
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
