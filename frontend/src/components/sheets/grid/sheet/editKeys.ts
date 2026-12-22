import { createKeymapState, reduceKey, type KeyEventLike, type KeymapState } from "../input/keymap";
import type { CellRange } from "./types";

/** What an edit key asks the grid to do, once; `intentSeq` changes with every new one. */
export type EditIntent =
  | { kind: "set"; row: number; col: number; value: string }
  | { kind: "set_all"; range: CellRange; value: string }
  | { kind: "clear"; range: CellRange };

/**
 * The sheet tab's edit keys (frontend research §2.2) over the S1 keymap: type-to-replace keeps the first character,
 * Enter/Tab commit and move, Tab-Tab-Enter returns to the column the Tab run began in, Esc cancels, Alt+Enter is a
 * newline, Ctrl+Enter fills the selection, Delete clears it and Backspace on a ready cell starts an empty edit.
 */
export interface EditState {
  mode: KeymapState["mode"];
  row: number;
  col: number;
  rows: number;
  cols: number;
  original: string;
  buffer: string;
  caret: number;
  /** The selection Delete clears and Ctrl+Enter fills; the grid keeps it up to date. */
  selection: CellRange;
  /** The column the current run of Tabs began in; Enter returns there. */
  tabStartCol: number | null;
  intent: EditIntent | null;
  intentSeq: number;
}

export interface EditStateOptions {
  rows: number;
  cols: number;
  row?: number;
  col?: number;
  value?: string;
  selection?: CellRange;
}

export function createEditState(options: EditStateOptions): EditState {
  const base = createKeymapState(options);
  return {
    mode: base.mode,
    row: base.row,
    col: base.col,
    rows: base.rows,
    cols: base.cols,
    original: base.original,
    buffer: base.buffer,
    caret: base.caret,
    selection: options.selection ?? { r0: base.row, c0: base.col, r1: base.row, c1: base.col },
    tabStartCol: null,
    intent: null,
    intentSeq: 0,
  };
}

const clamp = (value: number, max: number) => Math.max(0, Math.min(value, max));

function toBase(state: EditState): KeymapState {
  return {
    mode: state.mode,
    row: state.row,
    col: state.col,
    rows: state.rows,
    cols: state.cols,
    original: state.original,
    buffer: state.buffer,
    caret: state.caret,
    commit: null,
    commitSeq: 0,
  };
}

function fromBase(state: EditState, base: KeymapState): EditState {
  return { ...state, mode: base.mode, row: base.row, col: base.col, original: base.original, buffer: base.buffer, caret: base.caret, intent: null };
}

function withIntent(state: EditState, intent: EditIntent): EditState {
  return { ...state, intent, intentSeq: state.intentSeq + 1 };
}

/** Back to a ready cell at (row, col); the grid supplies the new cell's value through `syncCell`. */
function landOn(state: EditState, row: number, col: number): EditState {
  return { ...state, mode: "ready", row: clamp(row, state.rows - 1), col: clamp(col, state.cols - 1), original: "", buffer: "", caret: 0 };
}

/** A key moved the active cell somewhere else: the grid tells the state what the new cell holds. */
export function syncCell(state: EditState, row: number, col: number, value: string): EditState {
  const r = clamp(row, state.rows - 1);
  const c = clamp(col, state.cols - 1);
  // The grid calls this before every typing start. Landing where the last Tab or Enter left us is not a move: the run of Tabs goes on.
  const sameCell = r === state.row && c === state.col;
  return { ...state, mode: "ready", row: r, col: c, original: value, buffer: value, caret: 0, intent: null, tabStartCol: sameCell ? state.tabStartCol : null };
}

export function setSelection(state: EditState, selection: CellRange): EditState {
  return { ...state, selection };
}

/** An edit that changed nothing sends no op; typing over a cell always does. */
function commitIntent(state: EditState): EditIntent | null {
  if (state.mode === "ready") return null;
  if (state.mode === "edit" && state.buffer === state.original) return null;
  return { kind: "set", row: state.row, col: state.col, value: state.buffer };
}

export function reduceEditKey(state: EditState, event: KeyEventLike): EditState {
  const cleared: EditState = { ...state, intent: null };
  if (event.inputText !== undefined) return fromBase(cleared, reduceKey(toBase(cleared), event));
  if (event.isComposing === true || event.keyCode === 229) return cleared;
  const { key } = event;
  const modified = event.ctrlKey === true || event.metaKey === true;

  if (key === "Enter" && modified) {
    if (state.mode === "ready") return cleared;
    return withIntent({ ...cleared, mode: "ready", original: state.buffer, caret: 0 }, { kind: "set_all", range: state.selection, value: state.buffer });
  }
  if (key === "Enter" && event.altKey === true) {
    if (state.mode === "ready") return cleared;
    const buffer = `${state.buffer.slice(0, state.caret)}\n${state.buffer.slice(state.caret)}`;
    return { ...cleared, buffer, caret: state.caret + 1 };
  }
  if (modified || event.altKey === true) return cleared;

  if (key === "Enter") {
    const dRow = event.shiftKey === true ? -1 : 1;
    const intent = commitIntent(state);
    const col = state.tabStartCol ?? state.col;
    const landed = { ...landOn(cleared, state.row + dRow, col), tabStartCol: null };
    return intent === null ? landed : withIntent(landed, intent);
  }

  if (key === "Tab") {
    const dCol = event.shiftKey === true ? -1 : 1;
    const intent = commitIntent(state);
    const tabStartCol = state.tabStartCol ?? state.col;
    const landed = { ...landOn(cleared, state.row, state.col + dCol), tabStartCol };
    return intent === null ? landed : withIntent(landed, intent);
  }

  if (state.mode === "ready") {
    if (key === "Backspace") return { ...cleared, mode: "edit", buffer: "", caret: 0 };
    if (key === "Delete") return withIntent(cleared, { kind: "clear", range: state.selection });
  }

  const next = fromBase(cleared, reduceKey(toBase(cleared), event));
  const moved = next.row !== state.row || next.col !== state.col;
  const intent = moved ? commitIntent(state) : null;
  const result = moved ? { ...next, tabStartCol: null } : next;
  return intent === null ? result : withIntent(result, intent);
}
