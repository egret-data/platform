// Original Egret Sheets TSV implementation; does not adapt Univer parsing rules.
// See NOTICE in this directory for clipboard attribution.
import type { Cell } from "../source/CellSource.js";

export interface ClipboardCell {
  /** Cell value in the spec §4.2 shape (`n` decimal string, `d` ISO date, ...). */
  value: Cell;
  /** Displayed text (formatted value). */
  display: string;
  /** Number format string, e.g. `0.00`, `0%`, `yyyy-mm-dd`, `@`. */
  format?: string;
  /** Formula with leading `=`, e.g. `=SUM(A1:A2)`. */
  formula?: string;
  bold?: boolean;
  fill?: string;
}

export interface ClipboardGrid {
  cells: ClipboardCell[][];
}

export interface ClipboardOptions {
  maxCells?: number;
  maxBytes?: number;
  budget?: ClipboardBudget;
}

export type ClipboardErrorCode = "malformed_html" | "malformed_tsv" | "too_large" | "empty_clipboard";

export const MAX_CLIPBOARD_CELLS = 100_000;
export const MAX_CLIPBOARD_BYTES = 10_000_000;

export class ClipboardError extends Error {
  readonly code: ClipboardErrorCode;

  constructor(code: ClipboardErrorCode, message: string) {
    super(message);
    this.name = "ClipboardError";
    this.code = code;
  }
}

/** One cell budget shared by every table in a copy or paste operation (`copy_max_cells`). */
export class ClipboardBudget {
  readonly maxCells: number;
  private usedCells = 0;

  constructor(maxCells: number = MAX_CLIPBOARD_CELLS) {
    if (!Number.isFinite(maxCells) || maxCells < 0) {
      throw new RangeError(`clipboard cell budget must be a non-negative number, got ${maxCells}`);
    }
    this.maxCells = Math.floor(maxCells);
  }

  get used(): number {
    return this.usedCells;
  }

  get remaining(): number {
    return this.maxCells - this.usedCells;
  }

  consume(cells: number): void {
    const next = this.usedCells + cells;
    if (next > this.maxCells) {
      throw new ClipboardError("too_large", `clipboard grid has ${next} cells, over ${this.maxCells}`);
    }
    this.usedCells = next;
  }

  mark(): number {
    return this.usedCells;
  }

  rewind(mark: number): void {
    this.usedCells = mark;
  }
}

export function resolveClipboardBudget(options?: ClipboardOptions): ClipboardBudget {
  return options?.budget ?? new ClipboardBudget(options?.maxCells ?? MAX_CLIPBOARD_CELLS);
}

export function gridCellCount(grid: ClipboardGrid): number {
  let count = 0;
  for (const row of grid.cells) count += row.length;
  return count;
}

const NUMBER_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/;
const ISO_DATE_RE = /^(\d{4})-(\d{2})-(\d{2})$/;
const ISO_TIMESTAMP_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/;
const ERROR_RE = /^#(?:DIV\/0!|N\/A|VALUE!|REF!|NAME\?|NUM!|NULL!)$/;

export function isIsoDate(value: string): boolean {
  const match = ISO_DATE_RE.exec(value);
  if (match === null) return false;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (year < 100 || month < 1 || month > 12 || day < 1 || day > 31) return false;
  const date = new Date(Date.UTC(year, month - 1, day));
  return (
    date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day
  );
}

export function isIsoTimestamp(value: string): boolean {
  if (!ISO_TIMESTAMP_RE.test(value)) return false;
  const time = Date.parse(value);
  return Number.isFinite(time);
}

export function isErrorLiteral(value: string): boolean {
  return ERROR_RE.test(value);
}

export function isPlainNumber(value: string): boolean {
  return NUMBER_RE.test(value);
}

export function defaultDisplayCell(value: Cell): string {
  switch (value.t) {
    case "null":
      return "";
    case "b":
      return value.v ? "TRUE" : "FALSE";
    default:
      return value.v;
  }
}

/** Infer a cell from unformatted display text (no clipboard metadata). */
export function inferCellFromText(display: string): ClipboardCell {
  if (display === "") return { value: { t: "null" }, display: "" };
  if (isErrorLiteral(display)) return { value: { t: "e", v: display }, display };
  if (isIsoDate(display)) return { value: { t: "d", v: display }, display };
  if (isIsoTimestamp(display)) return { value: { t: "ts", v: display }, display };
  if (isPlainNumber(display)) return { value: { t: "n", v: display }, display };
  return { value: { t: "s", v: display }, display };
}

export function assertClipboardSize(text: string, options?: ClipboardOptions): void {
  const maxBytes = options?.maxBytes ?? MAX_CLIPBOARD_BYTES;
  if (text.length > maxBytes) {
    throw new ClipboardError("too_large", `clipboard payload is at least ${text.length} bytes, over ${maxBytes}`);
  }
  const bytes = new TextEncoder().encode(text).length;
  if (bytes > maxBytes) {
    throw new ClipboardError("too_large", `clipboard payload is ${bytes} bytes, over ${maxBytes}`);
  }
}

export function assertClipboardCellCount(count: number, options?: ClipboardOptions): number {
  resolveClipboardBudget(options).consume(count);
  return count;
}

function textNeedsMarker(display: string): boolean {
  if (display === "") return true;
  if (display.startsWith("'")) return true;
  if (/^[+-]?\d/.test(display)) return true;
  if (/^[=+\-@]/.test(display)) return true;
  if (isIsoDate(display) || isIsoTimestamp(display) || isErrorLiteral(display)) return true;
  return false;
}

function serializeTsvField(cell: ClipboardCell): string {
  let field = cell.display;
  if (cell.value.t === "s" && cell.formula === undefined && textNeedsMarker(field)) {
    field = `'${field}`;
  }
  if (/[\t\r\n"]/.test(field)) {
    field = `"${field.replace(/"/g, '""')}"`;
  }
  return field;
}

export function serializeTsv(grid: ClipboardGrid, options?: ClipboardOptions): string {
  resolveClipboardBudget(options).consume(gridCellCount(grid));
  return serializeTsvUnchecked(grid);
}

/** Callers charge the clipboard budget first. */
export function serializeTsvUnchecked(grid: ClipboardGrid): string {
  return grid.cells.map(row => row.map(serializeTsvField).join("\t")).join("\r\n");
}

export function parseTsv(input: string, options?: ClipboardOptions): ClipboardGrid {
  const text = input.startsWith("\uFEFF") ? input.slice(1) : input;
  assertClipboardSize(text, options);
  if (text === "") return { cells: [] };
  const budget = resolveClipboardBudget(options);

  const rows: ClipboardCell[][] = [];
  let row: string[] = [];
  let field = "";
  let inQuotes = false;
  let fieldAtStart = true;

  const pushField = (): void => {
    row.push(field);
    field = "";
    fieldAtStart = true;
  };

  const pushRow = (): void => {
    pushField();
    const cells = row.map(value => inferCellFromField(value));
    budget.consume(cells.length);
    rows.push(cells);
    row = [];
  };

  for (let i = 0; i < text.length; i++) {
    const char = text[i];
    if (inQuotes) {
      if (char === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        field += char;
      }
      continue;
    }

    if (char === '"' && fieldAtStart) {
      inQuotes = true;
      fieldAtStart = false;
      continue;
    }
    if (char === "\t") {
      pushField();
      continue;
    }
    if (char === "\r" || char === "\n") {
      if (char === "\r" && text[i + 1] === "\n") i++;
      pushRow();
      continue;
    }
    field += char;
    fieldAtStart = false;
  }

  if (inQuotes) {
    throw new ClipboardError("malformed_tsv", "unterminated quoted TSV field");
  }
  if (field !== "" || row.length > 0) {
    pushRow();
  }
  return { cells: rows };
}

function inferCellFromField(raw: string): ClipboardCell {
  if (raw === "") return { value: { t: "null" }, display: "" };
  if (raw.startsWith("'")) {
    const literal = raw.slice(1);
    return { value: { t: "s", v: literal }, display: literal };
  }
  return inferCellFromText(raw);
}
