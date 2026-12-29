import { DecimalSum } from "../../decimal";
import type { Cell, CellSource } from "../source/CellSource";
import type { EdgeGrid } from "./dataEdge";
import { MergeIndex } from "./merges";
import { columnLetter } from "../theme/sheetTheme";
import type { Banding, CondRule, ObjectHeader, WireStep } from "@/api/generated/model";
import { cellKey as key, contains, holdPlace, moveHeld, placesOf, type HeldPivot, type PivotPlace, type PivotToggle } from "../../objects/pivot/pivotPlaces";
import { remapRange } from "../../coedit/positions";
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

/** The rules of the sheet's cells and its alternating colours, and which values their colours are to be of. A new object each time one changes. */
export interface SheetFormats {
  rules: readonly CondRule[];
  bands: readonly Banding[];
  /** Goes up when cells, rules or ranges moved: the colour of an address is another's then. */
  layout: number;
  /** Goes up each time values changed or were read again. */
  read: number;
  /** The revision an edit's answer gave; null after a read, which does not say its own. */
  rev: number | null;
}

type Listener = (rows: { from: number; to: number }) => void;

export interface SheetCellSourceOptions {
  /** This tab's name; a `changed` cell that names another tab is not ours. */
  tab: string;
  /** `POST …/cells/read` for one range; absent: a truncated snapshot never loads its rest. */
  readCells?: (range: CellRange, signal?: AbortSignal) => Promise<SheetCell[]>;
  /** What the open said of the sheet's objects for this viewer: where its pivots are. */
  headers?: readonly ObjectHeader[];
}

function abortError(): Error {
  return new DOMException("The operation was aborted.", "AbortError");
}

/** Sizes by line after `by` lines came in at `at` (negative: went from there). A new line has the default size. */
function shiftSizes(sizes: Readonly<Record<string, number>>, at: number, by: number): Record<string, number> {
  const out: Record<string, number> = {};
  for (const [line, size] of Object.entries(sizes)) {
    const n = Number(line);
    if (n < at) out[line] = size;
    else if (by > 0 || n >= at - by) out[String(n + by)] = size;
  }
  return out;
}

/**
 * The S1 `CellSource` over a sheet tab: the snapshot, `cells/read` for the rows a truncated snapshot left out, and the
 * `changed` cells of every `ApplyOpsResponse`. Typed text shows at once as "pending" until the server's value replaces it.
 */
export class SheetCellSource implements CellSource {
  readonly tab: string;
  columns: CellSource["columns"] = [];
  frozen = { rows: 0, columns: 0 };
  /** Conditional formats (G7b); the server works out what the rules set. */
  formats: SheetFormats = { rules: [], bands: [], layout: 0, read: 0, rev: null };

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
  private pivots: readonly PivotPlace[] = [];
  /** Pivots an edit left without values: their cells of before, shown in place of what the server holds there now. */
  private held: readonly HeldPivot[] = [];
  /** Goes up with each whole new snapshot: a read asked for before it may carry what this viewer no longer sees, and is dropped. */
  private generation = 0;
  /** Called after the live view read the rows on screen again. */
  onRefreshed: (() => void) | null = null;

  constructor(snapshot: SheetSnapshot, options: SheetCellSourceOptions) {
    this.tab = options.tab;
    this.readCells = options.readCells;
    this.load(snapshot, options.headers ?? []);
  }

  private load(snapshot: SheetSnapshot, headers: readonly ObjectHeader[]): void {
    this.generation += 1;
    this.inflight.clear();
    this.held = [];
    this.pivots = placesOf(headers);
    this.formats = { rules: snapshot.cond_formats ?? [], bands: snapshot.banding ?? [], layout: this.formats.layout + 1, read: this.formats.read + 1, rev: null };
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
    const cell = this.cellAt(row, col);
    if (cell !== undefined) return cell.v;
    return this.isLoaded(row) || this.heldAt(row, col) !== undefined ? { t: "null" } : undefined;
  }

  private heldAt(row: number, col: number): HeldPivot | undefined {
    return this.held.find(h => contains(h.range, row, col));
  }

  /** The cell as it shows: a pivot without new values still shows those of before. */
  private cellAt(row: number, col: number): SheetCell | undefined {
    const held = this.heldAt(row, col);
    return held === undefined ? this.cells.get(key(row, col)) : held.cells.get(key(row, col))?.cell;
  }

  /** Every cell that shows something, each address once. */
  private *shownCells(): Generator<SheetCell> {
    for (const cell of this.cells.values()) if (this.heldAt(cell.r, cell.c) === undefined) yield cell;
    for (const h of this.held) for (const { cell } of h.cells.values()) yield cell;
  }

  /** The pivot that covers the cell, if any. */
  pivotAt(row: number, col: number): PivotPlace | undefined {
    return this.pivots.find(p => contains(p.range, row, col));
  }

  /** The sheet's pivots as this viewer sees them; the same list until one changes. */
  pivotList(): readonly PivotPlace[] {
    return this.pivots;
  }

  /** The group label at the cell, if it is one. */
  toggleAt(row: number, col: number): PivotToggle | undefined {
    for (const p of this.pivots) {
      const toggle = p.toggles.get(key(row, col));
      if (toggle !== undefined) return toggle;
    }
    return undefined;
  }

  /** What the user typed, or the pending text while a request is out. */
  input(row: number, col: number): string {
    return this.pending.get(key(row, col)) ?? this.cellAt(row, col)?.i ?? "";
  }

  /** The formatted text the grid draws. */
  display(row: number, col: number): string {
    const typed = this.pending.get(key(row, col));
    if (typed !== undefined) return typed;
    const cell = this.cellAt(row, col);
    if (cell === undefined) return "";
    if (cell.f !== null) return cell.f;
    return cell.v.t === "null" ? "" : String(cell.v.v);
  }

  style(row: number, col: number): CellStyle {
    const held = this.heldAt(row, col);
    if (held !== undefined) return held.cells.get(key(row, col))?.style ?? DEFAULT_STYLE;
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
    for (const cell of this.shownCells()) see(key(cell.r, cell.c));
    for (const k of this.pending.keys()) see(k);
    return { filled: (r, c) => this.display(r, c) !== "" || this.input(r, c) !== "", merges: this.mergeIndex, rows: this.rows, cols: this.cols, last: { row, col } };
  }

  /** Every merged area of the tab, sorted by top-left cell. */
  merges(): readonly CellRange[] {
    return this.mergeIndex.list;
  }

  /** The displayed text of every loaded, non-empty cell of one column, with its row (autofit). */
  loadedTexts(col: number): { row: number; text: string }[] {
    const out: { row: number; text: string }[] = [];
    for (const cell of this.shownCells()) {
      if (cell.c !== col) continue;
      const text = this.display(cell.r, col);
      if (text === "") continue;
      // The open or close mark of a group is drawn before its label.
      out.push({ row: cell.r, text: this.toggleAt(cell.r, col) === undefined ? text : `▸ ${text}` });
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
      for (const k of [...Array.from(this.shownCells(), cell => key(cell.r, cell.c)), ...this.pending.keys()]) {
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

  /** Replaces the whole pending set (co-edit's overlay after lines moved). */
  replacePending(items: readonly { r: number; c: number; input: string }[]): void {
    const next = new Map<string, string>();
    for (const item of items) next.set(key(item.r, item.c), item.input);
    let from = Infinity;
    let to = -1;
    const seen = new Set<string>();
    for (const k of [...this.pending.keys(), ...next.keys()]) {
      if (seen.has(k)) continue;
      seen.add(k);
      const row = Number(k.split(":")[0]);
      if (row < from) from = row;
      if (row > to) to = row;
    }
    this.pending = next;
    if (to >= 0) this.notify(from, to);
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
    this.takePivots(response);
    this.takeFormats(response);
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

  private takeFormats(response: ApplyOpsResponse): void {
    const rules = response.cond_formats?.find(c => c.tab === this.tab)?.rules;
    const bands = response.banding?.find(b => b.tab === this.tab)?.bands;
    const { formats: now } = this;
    const moved = rules !== undefined || bands !== undefined;
    // Without rules nobody asks for colours, so an edit changes nothing here.
    if (!moved && now.rules.length === 0) return;
    this.formats = { rules: rules ?? now.rules, bands: bands ?? now.bands, layout: moved ? now.layout + 1 : now.layout, read: now.read + 1, rev: response.rev };
    this.notify(0, Math.max(0, this.rows - 1));
  }

  /**
   * Where the pivots stand after an edit. One that had values and has none yet keeps its cells on screen until the sheet is
   * calculated; with any other outcome (blocked, failed, no access) the kept cells go, and what the server said shows.
   */
  private takePivots(response: ApplyOpsResponse): void {
    const objects = response.objects?.find(o => o.tab === this.tab)?.objects;
    if (response.headers === undefined && objects === undefined) return;
    const before = new Map(this.pivots.map(p => [p.id, p] as const));
    const after = response.headers !== undefined ? placesOf(response.headers) : this.pivots;
    const kept: HeldPivot[] = [];
    // The headers are left out when no pivot is on the sheet any more: the list of its objects says which are still there.
    const next = after.filter(p => objects === undefined || objects.some(o => o.id === p.id)).map(p => {
      const old = before.get(p.id);
      if (response.headers === undefined || old === undefined || p.view.state !== "pending" || !(old.held || old.view.state === "ok")) return p;
      const held = this.held.find(h => h.id === p.id) ?? this.capture(old);
      kept.push(moveHeld(held, p.anchor.r - old.anchor.r, p.anchor.c - old.anchor.c));
      return holdPlace(p, old);
    });
    if (response.headers === undefined) kept.push(...this.held.filter(h => next.some(p => p.id === h.id)));
    this.held = kept;
    this.pivots = next;
    this.notify(0, Math.max(0, this.rows - 1));
  }

  private capture(p: PivotPlace): HeldPivot {
    const cells = new Map<string, { cell: SheetCell; style: CellStyle }>();
    for (const cell of this.cells.values()) if (contains(p.range, cell.r, cell.c)) cells.set(key(cell.r, cell.c), { cell, style: this.styles.get(cell.s) ?? DEFAULT_STYLE });
    return { id: p.id, range: p.range, cells };
  }

  /** The sheet could not be calculated: the cells of before are not today's, so they go. */
  releaseHeld(): void {
    if (this.held.length === 0) return;
    this.held = [];
    this.pivots = this.pivots.map(p => (p.held ? { ...p, held: false, range: { r0: p.anchor.r, c0: p.anchor.c, r1: p.anchor.r, c1: p.anchor.c }, toggles: new Map() } : p));
    this.notify(0, Math.max(0, this.rows - 1));
  }

  /** The whole sheet after its pivots were calculated. What is typed and not answered yet stays. */
  placeRun(snapshot: SheetSnapshot, headers: readonly ObjectHeader[]): void {
    const typed = this.pending;
    this.load(snapshot, headers);
    this.pending = typed;
    this.notify(0, Math.max(0, this.rows - 1));
  }

  private applyShape(response: ApplyOpsResponse): void {
    // The server sends the whole merge list of a tab whose merges changed (a merge, an unmerge, a line insert, an undo).
    const own = response.merges?.find(m => m.tab === this.tab);
    if (own !== undefined) {
      this.mergeIndex = new MergeIndex(own.ranges);
      this.notify(0, Math.max(0, this.rows - 1));
    }
    // A co-edited write with nothing left to apply (an undo of cells others changed since) answers 0 × 0: not a size.
    const sized = response.rows > 0 || response.cols > 0;
    if (sized && (response.rows !== this.rows || response.cols !== this.cols)) {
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
    const unknownStyle = await this.readVisible(signal);
    this.onRefreshed?.();
    return unknownStyle;
  }

  private async readVisible(signal?: AbortSignal): Promise<boolean> {
    if (this.readCells === undefined || this.lastRange === null || this.cols === 0) return false;
    const first = Math.max(0, this.lastRange.offset);
    const last = Math.min(this.rows - 1, this.lastRange.offset + this.lastRange.limit - 1);
    if (last < first) return false;
    const asked = this.generation;
    const fresh = await this.readCells({ r0: first, c0: 0, r1: last, c1: this.cols - 1 }, signal);
    if (signal?.aborted === true) throw abortError();
    if (asked !== this.generation) return false;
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
    this.formats = { ...this.formats, read: this.formats.read + 1, rev: null };
    this.notify(first, last);
    return unknownStyle;
  }

  /** The rows the grid last asked for (inclusive), which is what `refreshVisible` reads. */
  visibleRows(): { from: number; to: number } | null {
    if (this.lastRange === null) return null;
    const from = Math.max(0, this.lastRange.offset);
    const to = Math.min(this.rows - 1, this.lastRange.offset + this.lastRange.limit - 1);
    return to < from ? null : { from, to };
  }

  private loadedSpans(): { from: number; to: number }[] {
    return this.loadedTo > 0 ? [{ from: 0, to: this.loadedTo - 1 }, ...this.extra] : [...this.extra];
  }

  /** Rows of `ranges` outside `keep` are forgotten, so the grid reads them again when it next shows them. */
  invalidateRows(ranges: readonly { from: number; to: number }[], keep: { from: number; to: number } | null): void {
    if (this.readCells === undefined || ranges.length === 0) return;
    let stale = ranges.map(r => ({ from: r.from, to: Math.min(r.to, this.rows - 1) }));
    if (keep !== null) {
      stale = stale.flatMap(r => [{ from: r.from, to: Math.min(r.to, keep.from - 1) }, { from: Math.max(r.from, keep.to + 1), to: r.to }]);
    }
    stale = stale.filter(r => r.to >= r.from);
    if (stale.length === 0) return;
    let loaded = this.loadedSpans();
    for (const gone of stale) {
      loaded = loaded.flatMap(s => [{ from: s.from, to: Math.min(s.to, gone.from - 1) }, { from: Math.max(s.from, gone.to + 1), to: s.to }]).filter(s => s.to >= s.from);
    }
    for (const [k, cell] of this.cells) if (stale.some(r => cell.r >= r.from && cell.r <= r.to)) this.cells.delete(k);
    this.loadedTo = 0;
    this.extra = loaded;
    // A read that is out may carry what was there before.
    this.generation += 1;
    this.inflight.clear();
    this.notify(Math.min(...stale.map(r => r.from)), Math.max(...stale.map(r => r.to)));
  }

  /**
   * Co-edit: moves the cells on screen as another write's `lines` and `moved` steps move them, so the screen has that
   * write's layout before its values are read. True when anything moved.
   */
  applySteps(steps: readonly WireStep[]): boolean {
    let changed = false;
    for (const step of steps) {
      if (step.step === "lines" && step.tab === this.tab) {
        this.shiftLines(step.axis, step.at, step.count, step.insert);
        changed = true;
      } else if (step.step === "moved" && (step.from === this.tab || step.to === this.tab)) {
        this.moveBlock(step);
        changed = true;
      }
    }
    if (!changed) return false;
    this.generation += 1;
    this.inflight.clear();
    this.formats = { ...this.formats, layout: this.formats.layout + 1, read: this.formats.read + 1, rev: null };
    this.rebuildColumns();
    this.notify(0, Math.max(0, this.rows - 1));
    return true;
  }

  private shiftLines(axis: "rows" | "cols", at: number, count: number, insert: boolean): void {
    const end = at + count;
    const line = (n: number): number | null => (insert ? (n >= at ? n + count : n) : n < at ? n : n < end ? null : n - count);
    const next = new Map<string, SheetCell>();
    for (const cell of this.cells.values()) {
      const n = line(axis === "rows" ? cell.r : cell.c);
      if (n === null) continue;
      const moved = axis === "rows" ? { ...cell, r: n } : { ...cell, c: n };
      next.set(key(moved.r, moved.c), moved);
    }
    this.cells = next;
    const merges = this.mergeIndex.list.flatMap(range => {
      const moved = remapRange({ tab: this.tab, range }, [{ step: "lines", tab: this.tab, axis, at, count, insert }]);
      return moved === null ? [] : [moved.range];
    });
    this.mergeIndex = new MergeIndex(merges);
    const by = insert ? count : -count;
    if (axis === "cols") {
      this.colWidths = shiftSizes(this.colWidths, at, by);
      this.cols = Math.max(1, this.cols + by);
      return;
    }
    this.rowHeights = shiftSizes(this.rowHeights, at, by);
    this.rows = Math.max(1, this.rows + by);
    const loaded = this.loadedSpans().flatMap(s => {
      // Inserted rows are empty, so they are known where they open inside a loaded span.
      if (insert) return [s.to < at ? s : s.from >= at ? { from: s.from + count, to: s.to + count } : { from: s.from, to: s.to + count }];
      const from = s.from - Math.max(0, Math.min(s.from, end) - at);
      const to = s.to - Math.max(0, Math.min(s.to + 1, end) - at);
      return to < from ? [] : [{ from, to }];
    });
    this.loadedTo = 0;
    this.extra = loaded;
  }

  private moveBlock(step: Extract<WireStep, { step: "moved" }>): void {
    const { src, dst } = step;
    const taken: SheetCell[] = [];
    if (step.from === this.tab) {
      for (const [k, cell] of this.cells) {
        if (!contains(src, cell.r, cell.c)) continue;
        taken.push(cell);
        this.cells.delete(k);
      }
    }
    if (step.to !== this.tab) return;
    const target = { r0: dst.r, c0: dst.c, r1: dst.r + (src.r1 - src.r0), c1: dst.c + (src.c1 - src.c0) };
    for (const [k, cell] of this.cells) if (contains(target, cell.r, cell.c)) this.cells.delete(k);
    for (const cell of taken) {
      const moved = { ...cell, r: dst.r + (cell.r - src.r0), c: dst.c + (cell.c - src.c0) };
      this.cells.set(key(moved.r, moved.c), moved);
    }
    // Cells that came from another tab are not known here yet.
    if (step.from !== this.tab) this.invalidateRows([{ from: target.r0, to: target.r1 }], null);
  }

  /** Brings the sizes and frozen panes that successful ops changed into the source (the reply does not carry them). */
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
      } else if (op.op === "insert_rows" || op.op === "delete_rows") {
        this.rowHeights = shiftSizes(this.rowHeights, op.at, op.op === "insert_rows" ? op.count : -op.count);
        changed = true;
      } else if (op.op === "insert_cols" || op.op === "delete_cols") {
        this.colWidths = shiftSizes(this.colWidths, op.at, op.op === "insert_cols" ? op.count : -op.count);
        changed = true;
      }
    }
    if (!changed) return;
    this.rebuildColumns();
    this.notify(0, Math.max(0, this.rows - 1));
  }

  /** The error message (`m`) of an error cell, when the server sent one. */
  errorMessage(row: number, col: number): string | null {
    const v = this.cellAt(row, col)?.v;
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
  replace(snapshot: SheetSnapshot, headers: readonly ObjectHeader[] = []): void {
    this.load(snapshot, headers);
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
    const asked = this.generation;
    const job: Promise<void> = (async () => {
      const cells = await this.readCells!({ r0: from, c0: 0, r1: to, c1: this.cols - 1 }, signal);
      if (signal?.aborted === true) throw abortError();
      if (asked !== this.generation) return;
      for (const cell of cells) this.cells.set(key(cell.r, cell.c), cell);
      this.extra.push({ from, to });
      this.notify(from, to);
    })().finally(() => {
      if (this.inflight.get(id) === job) this.inflight.delete(id);
    });
    this.inflight.set(id, job);
    return job;
  }

  subscribe(onChange: Listener): () => void {
    this.listeners.add(onChange);
    return () => this.listeners.delete(onChange);
  }
}
