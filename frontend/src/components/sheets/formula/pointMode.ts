import {
  createKeymapState,
  reduceKey,
  type KeyEventLike,
  type KeymapState,
} from "../grid/input/keymap";

export interface PointReference {
  /** Span of the inserted reference text in `buffer` (half-open). */
  start: number;
  end: number;
  anchorRow: number;
  anchorCol: number;
  focusRow: number;
  focusCol: number;
  absCol: boolean;
  absRow: boolean;
}

export interface PointState extends KeymapState {
  pointing: boolean;
  ref: PointReference | null;
  /** Span of a `[@Col]` / `Tab[Col]` inserted by a header click and still attached to the pointer. */
  headerRef?: { start: number; end: number };
}

export interface PointStateOptions {
  rows: number;
  cols: number;
  row?: number;
  col?: number;
  original?: string;
  buffer?: string;
  caret?: number;
  mode?: KeymapState["mode"];
  pointing?: boolean;
  reference?: PointReference | null;
}

const POINT_TRIGGER_CHARS = new Set(["=", "+", "-", "*", "/", "^", "&", "<", ">", "(", ",", ":"]);

const ARROW_DELTAS: Record<string, { dRow: number; dCol: number }> = {
  ArrowUp: { dRow: -1, dCol: 0 },
  ArrowDown: { dRow: 1, dCol: 0 },
  ArrowLeft: { dRow: 0, dCol: -1 },
  ArrowRight: { dRow: 0, dCol: 1 },
};

const FUNCTION_NAMES: readonly string[] = [
  "ABS",
  "AND",
  "AVERAGE",
  "CONCAT",
  "COUNT",
  "COUNTA",
  "COUNTIF",
  "DATE",
  "IF",
  "IFERROR",
  "INDEX",
  "LEFT",
  "LEN",
  "MATCH",
  "MAX",
  "MID",
  "MIN",
  "NOT",
  "OR",
  "RIGHT",
  "ROUND",
  "ROUNDDOWN",
  "ROUNDUP",
  "SUM",
  "SUMIF",
  "SUMIFS",
  "TIME",
  "TRIM",
  "VLOOKUP",
  "XLOOKUP",
].sort();

const REF_TOKEN = /\$?[A-Za-z]{1,3}\$?[0-9]+/g;
const FUNCTION_SEPARATORS = "=(,+-*/^&<>:";
const PREFIX_CHARS = /[A-Za-z0-9.]/;

function clamp(value: number, max: number): number {
  if (max < 0) return 0;
  return Math.max(0, Math.min(value, max));
}

interface TextRange {
  start: number;
  end: number;
}

/** End (exclusive) of the `[...]` starting at `i`; nests, and `'` escapes `[ ] # '` (an unclosed one runs to the end). */
function bracketRangeEnd(buffer: string, i: number): number {
  let depth = 0;
  for (let j = i; j < buffer.length; j++) {
    const ch = buffer[j];
    if (ch === "'") {
      j++;
      continue;
    }
    if (ch === "[") depth++;
    else if (ch === "]") {
      depth--;
      if (depth === 0) return j + 1;
    }
  }
  return buffer.length;
}

function quotedRanges(buffer: string): TextRange[] {
  const ranges: TextRange[] = [];
  let i = 0;
  while (i < buffer.length) {
    const quote = buffer[i];
    if (quote === "[") {
      const end = bracketRangeEnd(buffer, i);
      ranges.push({ start: i, end });
      i = end;
      continue;
    }
    if (quote !== '"' && quote !== "'") {
      i++;
      continue;
    }
    const start = i;
    i++;
    while (i < buffer.length) {
      if (buffer[i] === quote) {
        if (buffer[i + 1] === quote) {
          i += 2;
          continue;
        }
        i++;
        break;
      }
      i++;
    }
    ranges.push({ start, end: i });
  }
  return ranges;
}

function inAnyRange(ranges: readonly TextRange[], index: number): boolean {
  return ranges.some(range => index >= range.start && index < range.end);
}

function clampCaret(caret: number, length: number): number {
  if (!Number.isFinite(caret)) return length;
  return Math.max(0, Math.min(Math.floor(caret), length));
}

export function columnLetters(index: number): string {
  let n = Math.max(0, Math.floor(index)) + 1;
  let name = "";
  while (n > 0) {
    const remainder = (n - 1) % 26;
    name = String.fromCharCode(65 + remainder) + name;
    n = Math.floor((n - 1) / 26);
  }
  return name;
}

function columnIndex(letters: string): number {
  let n = 0;
  for (const ch of letters.toUpperCase()) n = n * 26 + (ch.charCodeAt(0) - 64);
  return n - 1;
}

function formatCell(row: number, col: number, absCol: boolean, absRow: boolean): string {
  return `${absCol ? "$" : ""}${columnLetters(col)}${absRow ? "$" : ""}${row + 1}`;
}

export function formatReference(
  anchorRow: number,
  anchorCol: number,
  focusRow: number,
  focusCol: number,
  absCol: boolean,
  absRow: boolean
): string {
  const top = Math.min(anchorRow, focusRow);
  const bottom = Math.max(anchorRow, focusRow);
  const left = Math.min(anchorCol, focusCol);
  const right = Math.max(anchorCol, focusCol);
  const first = formatCell(top, left, absCol, absRow);
  if (top === bottom && left === right) return first;
  return `${first}:${formatCell(bottom, right, absCol, absRow)}`;
}

export function canPoint(buffer: string, caret: number): boolean {
  const first = buffer.search(/\S/);
  if (first < 0 || buffer[first] !== "=") return false;
  const limit = Math.min(caret, buffer.length);
  if (limit <= first) return false;
  const ranges = quotedRanges(buffer);
  let i = limit - 1;
  while (i > first && /\s/.test(buffer[i])) i--;
  if (inAnyRange(ranges, i)) return false;
  return POINT_TRIGGER_CHARS.has(buffer[i]);
}

export function nextReferenceFlags(absCol: boolean, absRow: boolean): { absCol: boolean; absRow: boolean } {
  if (!absCol && !absRow) return { absCol: true, absRow: true };
  if (absCol && absRow) return { absCol: false, absRow: true };
  if (!absCol && absRow) return { absCol: true, absRow: false };
  return { absCol: false, absRow: false };
}

export interface FunctionCompletion {
  start: number;
  end: number;
  name: string;
}

export function findFunctionCompletion(
  buffer: string,
  caret: number,
  names: readonly string[] = FUNCTION_NAMES
): FunctionCompletion | null {
  const first = buffer.search(/\S/);
  if (first < 0 || buffer[first] !== "=") return null;
  const limit = Math.min(caret, buffer.length);
  let start = limit;
  while (start > 0 && PREFIX_CHARS.test(buffer[start - 1])) start--;
  if (start === limit) return null;
  const prefix = buffer.slice(start, limit);
  if (!/^[A-Za-z][A-Za-z0-9.]*$/.test(prefix)) return null;
  const before = start > 0 ? buffer[start - 1] : "";
  if (before !== "" && !FUNCTION_SEPARATORS.includes(before)) return null;
  if (buffer[limit] === "(") return null;
  const upper = prefix.toUpperCase();
  const name = names.find(candidate => candidate.startsWith(upper));
  if (name === undefined) return null;
  return { start, end: limit, name };
}

function isValidBoundary(before: string | undefined, after: string | undefined): boolean {
  if (before !== undefined && /[A-Za-z0-9_$.]/.test(before)) return false;
  if (after !== undefined && /[A-Za-z0-9_$!(.]/.test(after)) return false;
  return true;
}

interface ParsedToken {
  start: number;
  end: number;
  absCol: boolean;
  col: number;
  absRow: boolean;
  row: number;
}

function parseToken(match: RegExpExecArray): ParsedToken | null {
  const parts = /^(\$?)([A-Za-z]{1,3})(\$?)([0-9]+)$/.exec(match[0]);
  if (parts === null) return null;
  const col = columnIndex(parts[2]);
  const row = Number(parts[4]) - 1;
  if (col < 0 || row < 0) return null;
  return {
    start: match.index,
    end: match.index + match[0].length,
    absCol: parts[1] === "$",
    col,
    absRow: parts[3] === "$",
    row,
  };
}

function findReferenceAtCaret(buffer: string, caret: number): PointReference | null {
  const tokens: ParsedToken[] = [];
  const ranges = quotedRanges(buffer);
  REF_TOKEN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = REF_TOKEN.exec(buffer)) !== null) {
    const token = parseToken(match);
    if (token === null) continue;
    const inString = ranges.some(range => token.start < range.end && token.end > range.start);
    if (inString) continue;
    const before = token.start > 0 ? buffer[token.start - 1] : undefined;
    const after = token.end < buffer.length ? buffer[token.end] : undefined;
    if (!isValidBoundary(before, after)) continue;
    tokens.push(token);
  }
  let index = tokens.findIndex(token => token.end === caret);
  if (index < 0) index = tokens.findIndex(token => token.start <= caret && caret < token.end);
  if (index < 0) return null;
  const token = tokens[index];
  const prevToken =
    index > 0 && tokens[index - 1].end === token.start - 1 && buffer[token.start - 1] === ":"
      ? tokens[index - 1]
      : undefined;
  const nextToken =
    index + 1 < tokens.length && tokens[index + 1].start === token.end + 1 && buffer[token.end] === ":"
      ? tokens[index + 1]
      : undefined;
  const first = prevToken ?? token;
  const last = nextToken ?? token;
  return {
    start: first.start,
    end: last.end,
    anchorRow: first.row,
    anchorCol: first.col,
    focusRow: last.row,
    focusCol: last.col,
    absCol: first.absCol,
    absRow: first.absRow,
  };
}

export function findPointRange(buffer: string, caret: number): PointReference | null {
  const first = buffer.search(/\S/);
  if (first < 0 || buffer[first] !== "=") return null;
  const direct = findReferenceAtCaret(buffer, caret);
  if (direct !== null) return direct;
  let end = clampCaret(caret, buffer.length);
  const start = end;
  while (end > first && (buffer[end - 1] === ")" || /\s/.test(buffer[end - 1]))) end--;
  if (end === start) return null;
  return findReferenceAtCaret(buffer, end);
}

function replaceSpan(buffer: string, start: number, end: number, text: string): { buffer: string; caret: number } {
  return {
    buffer: buffer.slice(0, start) + text + buffer.slice(end),
    caret: start + text.length,
  };
}

function toBaseState(state: PointState): KeymapState {
  return {
    mode: state.mode,
    row: state.row,
    col: state.col,
    rows: state.rows,
    cols: state.cols,
    original: state.original,
    buffer: state.buffer,
    caret: state.caret,
    commit: state.commit,
    commitSeq: state.commitSeq,
  };
}

function delegateKey(state: PointState, event: KeyEventLike): PointState {
  const base = toBaseState(state);
  const next = reduceKey(base, event);
  if (next === base) return state;
  return { ...next, pointing: false, ref: null };
}

export function createPointState(options: PointStateOptions): PointState {
  const original = options.original ?? "";
  const base = createKeymapState({
    rows: options.rows,
    cols: options.cols,
    row: options.row,
    col: options.col,
    value: original,
  });
  const buffer = options.buffer ?? base.buffer;
  return {
    ...base,
    mode: options.mode ?? "ready",
    original,
    buffer,
    caret: clampCaret(options.caret ?? buffer.length, buffer.length),
    pointing: options.pointing ?? false,
    ref: options.reference ?? null,
  };
}

function applyArrow(state: PointState, key: string, shift: boolean): PointState {
  const delta = ARROW_DELTAS[key];
  const moveRow = (row: number): number => clamp(row + delta.dRow, state.rows - 1);
  const moveCol = (col: number): number => clamp(col + delta.dCol, state.cols - 1);

  if (state.ref === null) {
    const focusRow = moveRow(state.row);
    const focusCol = moveCol(state.col);
    const anchorRow = shift ? state.row : focusRow;
    const anchorCol = shift ? state.col : focusCol;
    const text = formatReference(anchorRow, anchorCol, focusRow, focusCol, false, false);
    const { buffer, caret } = replaceSpan(state.buffer, state.caret, state.caret, text);
    const ref: PointReference = {
      start: state.caret,
      end: caret,
      anchorRow,
      anchorCol,
      focusRow,
      focusCol,
      absCol: false,
      absRow: false,
    };
    return { ...state, buffer, caret, pointing: true, ref, commit: null };
  }

  const ref = state.ref;
  const anchorRow = shift ? ref.anchorRow : moveRow(ref.anchorRow);
  const anchorCol = shift ? ref.anchorCol : moveCol(ref.anchorCol);
  const focusRow = moveRow(ref.focusRow);
  const focusCol = moveCol(ref.focusCol);
  const text = formatReference(anchorRow, anchorCol, focusRow, focusCol, ref.absCol, ref.absRow);
  const { buffer, caret } = replaceSpan(state.buffer, ref.start, ref.end, text);
  return {
    ...state,
    buffer,
    caret,
    pointing: true,
    ref: {
      ...ref,
      end: ref.start + text.length,
      anchorRow,
      anchorCol,
      focusRow,
      focusCol,
    },
    commit: null,
  };
}

function togglePointMode(state: PointState): PointState {
  if (state.mode !== "edit") return delegateKey(state, { key: "F2" });
  if (state.pointing) {
    return { ...state, pointing: false, ref: null, commit: null };
  }
  const first = state.buffer.search(/\S/);
  const ref =
    first >= 0 && state.buffer[first] === "=" ? findReferenceAtCaret(state.buffer, state.caret) : null;
  return { ...state, pointing: true, ref, commit: null };
}

function cycleReference(state: PointState): PointState {
  if (state.mode !== "edit" && state.mode !== "enter") return state;
  const first = state.buffer.search(/\S/);
  if (first < 0 || state.buffer[first] !== "=") return state;
  const attached = state.pointing ? state.ref : null;
  const ref = attached ?? findReferenceAtCaret(state.buffer, state.caret);
  if (ref === null) return state;
  const flags = nextReferenceFlags(ref.absCol, ref.absRow);
  const text = formatReference(ref.anchorRow, ref.anchorCol, ref.focusRow, ref.focusCol, flags.absCol, flags.absRow);
  const { buffer, caret } = replaceSpan(state.buffer, ref.start, ref.end, text);
  if (attached !== null) {
    return {
      ...state,
      buffer,
      caret,
      pointing: true,
      ref: { ...ref, end: ref.start + text.length, absCol: flags.absCol, absRow: flags.absRow },
      commit: null,
    };
  }
  return { ...state, buffer, caret, pointing: false, ref: null, commit: null };
}

export function reducePointKey(state: PointState, event: KeyEventLike): PointState {
  if (event.isComposing === true || event.keyCode === 229) return state;
  if (event.ctrlKey === true || event.metaKey === true || event.altKey === true) return state;
  if (state.headerRef !== undefined && event.key !== "Shift" && !(event.key in ARROW_DELTAS)) {
    const { headerRef: _gone, ...rest } = state;
    void _gone;
    return reducePointKey(rest, event);
  }
  if (state.headerRef !== undefined && state.pointing && event.key in ARROW_DELTAS) {
    // An arrow after a header click swaps the header reference for a cell reference at the same place.
    const { start, end } = state.headerRef;
    const { headerRef: _drop, ...rest } = state;
    void _drop;
    return reducePointKey(
      { ...rest, buffer: state.buffer.slice(0, start) + state.buffer.slice(end), caret: start, pointing: false, ref: null },
      event
    );
  }
  if (event.inputText !== undefined) return delegateKey(state, event);

  const { key } = event;
  const shift = event.shiftKey === true;

  if (key === "F2") return togglePointMode(state);
  if (key === "F4") return cycleReference(state);
  if (key === "Escape") return delegateKey(state, event);

  if (key === "Tab") {
    if (state.mode === "edit" || state.mode === "enter") {
      const completion = findFunctionCompletion(state.buffer, state.caret);
      if (completion !== null) {
        const { buffer, caret } = replaceSpan(state.buffer, completion.start, completion.end, `${completion.name}(`);
        return { ...state, buffer, caret, pointing: false, ref: null, commit: null };
      }
    }
    return delegateKey(state, event);
  }

  if (key in ARROW_DELTAS) {
    const formulaMode = state.mode === "edit" || state.mode === "enter";
    if (formulaMode && (state.pointing || canPoint(state.buffer, state.caret))) {
      return applyArrow(state, key, shift);
    }
    return delegateKey(state, event);
  }

  return delegateKey(state, event);
}

// ---- data-tab header pointing (R5 S2 F1) --------------------------------------------------------------------

export interface HeaderPick {
  /** null for a header of the tab being edited → `[@Col]`; another tab's name → `Tab[Col]`. */
  tab: string | null;
  column: string;
}

function escapeColumn(name: string): string {
  return name.replace(/(['[\]#])/g, "'$1");
}

function quoteTab(tab: string): string {
  return /^[A-Za-z_][A-Za-z0-9_.]*$/.test(tab) ? tab : `'${tab.replace(/'/g, "''")}'`;
}

export function formatHeaderReference(pick: HeaderPick): string {
  const column = escapeColumn(pick.column);
  return pick.tab === null ? `[@${column}]` : `${quoteTab(pick.tab)}[${column}]`;
}

/**
 * A click on a column header while a formula is being edited. Like an arrow, it only counts where a reference may
 * go (after `=`, an operator, `(` or `,`) or when the previous pick is still attached; a second click replaces the
 * first instead of appending.
 */
export function reducePointHeader(state: PointState, pick: HeaderPick): PointState {
  if (state.mode !== "edit" && state.mode !== "enter") return state;
  const span = state.headerRef;
  let buffer = state.buffer;
  let at = state.caret;
  if (span !== undefined && state.pointing) {
    buffer = buffer.slice(0, span.start) + buffer.slice(span.end);
    at = span.start;
  } else if (!canPoint(buffer, at)) {
    return state;
  }
  const text = formatHeaderReference(pick);
  const next = replaceSpan(buffer, at, at, text);
  return { ...state, buffer: next.buffer, caret: next.caret, pointing: true, ref: null, headerRef: { start: at, end: next.caret }, commit: null };
}

/**
 * A press on cells while a formula is being edited (`focus` is the far corner of a drag). Like an arrow, it only counts where a
 * reference may go or while the last one is still attached; a second press replaces it.
 */
export function reducePointCells(state: PointState, anchor: { row: number; col: number }, focus: { row: number; col: number }): PointState {
  if (state.mode !== "edit" && state.mode !== "enter") return state;
  const span = state.pointing ? (state.ref ?? state.headerRef ?? null) : null;
  if (span === null && !canPoint(state.buffer, state.caret)) return state;
  const start = span?.start ?? state.caret;
  const absCol = state.pointing && state.ref !== null && state.ref.absCol;
  const absRow = state.pointing && state.ref !== null && state.ref.absRow;
  const text = formatReference(anchor.row, anchor.col, focus.row, focus.col, absCol, absRow);
  const { buffer, caret } = replaceSpan(state.buffer, start, span?.end ?? start, text);
  const { headerRef: _gone, ...rest } = state;
  void _gone;
  return { ...rest, buffer, caret, pointing: true, ref: { start, end: caret, anchorRow: anchor.row, anchorCol: anchor.col, focusRow: focus.row, focusCol: focus.col, absCol, absRow }, commit: null };
}
