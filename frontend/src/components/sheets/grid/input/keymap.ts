export type EditMode = "ready" | "enter" | "edit";

export interface KeyEventLike {
  key: string;
  shiftKey?: boolean;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  isComposing?: boolean;
  keyCode?: number;
  /** True when the same task also carried an IME composition or beforeinput insertReplacementText. */
  imeReplacement?: boolean;
  /** Full textarea value delivered by an input method commit / insertText / composition event. */
  inputText?: string;
  /** Caret position after inputText was applied. */
  inputCaret?: number;
}

export interface CellCommit {
  row: number;
  col: number;
  value: string;
}

export interface KeymapState {
  mode: EditMode;
  row: number;
  col: number;
  rows: number;
  cols: number;
  /** Committed value of the active cell before/outside editing. */
  original: string;
  /** Current edit buffer; equals original while mode is ready. */
  buffer: string;
  caret: number;
  /** Last committed cell write, consumed by the grid store. */
  commit: CellCommit | null;
  commitSeq: number;
}

export interface KeymapOptions {
  rows: number;
  cols: number;
  row?: number;
  col?: number;
  value?: string;
}

function clamp(value: number, max: number): number {
  if (max < 0) return 0;
  return Math.max(0, Math.min(value, max));
}

export function createKeymapState(options: KeymapOptions): KeymapState {
  const rows = Math.max(1, Math.floor(options.rows));
  const cols = Math.max(1, Math.floor(options.cols));
  const row = clamp(options.row ?? 0, rows - 1);
  const col = clamp(options.col ?? 0, cols - 1);
  const value = options.value ?? "";
  return {
    mode: "ready",
    row,
    col,
    rows,
    cols,
    original: value,
    buffer: value,
    caret: 0,
    commit: null,
    commitSeq: 0,
  };
}

export function syncActiveCell(state: KeymapState, row: number, col: number, value: string): KeymapState {
  const nextRow = clamp(Math.floor(row), state.rows - 1);
  const nextCol = clamp(Math.floor(col), state.cols - 1);
  return {
    ...state,
    mode: "ready",
    row: nextRow,
    col: nextCol,
    original: value,
    buffer: value,
    caret: 0,
    commit: null,
  };
}

export function updateActiveValue(state: KeymapState, value: string): KeymapState {
  if (state.mode !== "ready" || state.original === value) return state;
  return { ...state, original: value, buffer: value, caret: 0 };
}

function previousBoundary(text: string, index: number): number {
  if (index <= 0) return 0;
  const low = text.charCodeAt(index - 1);
  if (low >= 0xdc00 && low <= 0xdfff && index >= 2) {
    const high = text.charCodeAt(index - 2);
    if (high >= 0xd800 && high <= 0xdbff) return index - 2;
  }
  return index - 1;
}

function nextBoundary(text: string, index: number): number {
  if (index >= text.length) return text.length;
  const high = text.charCodeAt(index);
  if (high >= 0xd800 && high <= 0xdbff && index + 1 < text.length) {
    const low = text.charCodeAt(index + 1);
    if (low >= 0xdc00 && low <= 0xdfff) return index + 2;
  }
  return index + 1;
}

function withCommit(state: KeymapState, value: string): KeymapState {
  return {
    ...state,
    commit: { row: state.row, col: state.col, value },
    commitSeq: state.commitSeq + 1,
  };
}

function move(state: KeymapState, dRow: number, dCol: number): KeymapState {
  return {
    ...state,
    mode: "ready",
    row: clamp(state.row + dRow, state.rows - 1),
    col: clamp(state.col + dCol, state.cols - 1),
    original: "",
    buffer: "",
    caret: 0,
    commit: null,
  };
}

function commitAndMove(state: KeymapState, dRow: number, dCol: number): KeymapState {
  const committed = withCommit(state, state.buffer);
  return {
    ...committed,
    mode: "ready",
    row: clamp(state.row + dRow, state.rows - 1),
    col: clamp(state.col + dCol, state.cols - 1),
    original: "",
    buffer: "",
    caret: 0,
  };
}

function clearCell(state: KeymapState): KeymapState {
  const committed = withCommit(state, "");
  return {
    ...committed,
    mode: "ready",
    original: "",
    buffer: "",
    caret: 0,
  };
}

function beginEdit(state: KeymapState): KeymapState {
  const buffer = state.mode === "ready" ? state.original : state.buffer;
  return {
    ...state,
    mode: "edit",
    buffer,
    caret: buffer.length,
    commit: null,
  };
}

function cancelEdit(state: KeymapState): KeymapState {
  if (state.mode === "ready") return state;
  return {
    ...state,
    mode: "ready",
    buffer: state.original,
    caret: 0,
    commit: null,
  };
}

function insertKey(state: KeymapState, text: string): KeymapState {
  if (state.mode === "ready") {
    return {
      ...state,
      mode: "enter",
      buffer: text,
      caret: text.length,
      commit: null,
    };
  }
  const before = state.buffer.slice(0, state.caret);
  const after = state.buffer.slice(state.caret);
  return {
    ...state,
    buffer: before + text + after,
    caret: state.caret + text.length,
    commit: null,
  };
}

function syncInput(state: KeymapState, text: string, caret: number | undefined): KeymapState {
  if (state.mode === "ready" && text === "") return state;
  const nextCaret = clamp(caret ?? text.length, text.length);
  return {
    ...state,
    mode: state.mode === "ready" ? "enter" : state.mode,
    buffer: text,
    caret: nextCaret,
    commit: null,
  };
}

function backspace(state: KeymapState, imeReplacement: boolean): KeymapState {
  if (imeReplacement) return state;
  if (state.mode === "ready") return clearCell(state);
  if (state.caret <= 0) return { ...state, commit: null };
  const start = previousBoundary(state.buffer, state.caret);
  return {
    ...state,
    buffer: state.buffer.slice(0, start) + state.buffer.slice(state.caret),
    caret: start,
    commit: null,
  };
}

function deleteForward(state: KeymapState, imeReplacement: boolean): KeymapState {
  if (imeReplacement) return state;
  if (state.mode === "ready") return clearCell(state);
  if (state.caret >= state.buffer.length) return { ...state, commit: null };
  const end = nextBoundary(state.buffer, state.caret);
  return {
    ...state,
    buffer: state.buffer.slice(0, state.caret) + state.buffer.slice(end),
    commit: null,
  };
}

export function reduceKey(state: KeymapState, event: KeyEventLike): KeymapState {
  if (event.inputText !== undefined) return syncInput(state, event.inputText, event.inputCaret);
  if (event.isComposing === true || event.keyCode === 229) return state;
  if (event.ctrlKey === true || event.metaKey === true || event.altKey === true) return state;

  const { key } = event;
  const imeReplacement = event.imeReplacement === true;

  if (key === "F2") return beginEdit(state);
  if (key === "Escape") return cancelEdit(state);
  if (key === "Backspace") return backspace(state, imeReplacement);
  if (key === "Delete") return deleteForward(state, imeReplacement);

  if (key === "Enter") {
    const dRow = event.shiftKey === true ? -1 : 1;
    if (state.mode === "ready") return move(state, dRow, 0);
    return commitAndMove(state, dRow, 0);
  }
  if (key === "Tab") {
    const dCol = event.shiftKey === true ? -1 : 1;
    if (state.mode === "ready") return move(state, 0, dCol);
    return commitAndMove(state, 0, dCol);
  }

  if (key === "ArrowUp" || key === "ArrowDown" || key === "ArrowLeft" || key === "ArrowRight") {
    if (state.mode === "edit") {
      if (key === "ArrowLeft") {
        return { ...state, caret: previousBoundary(state.buffer, state.caret), commit: null };
      }
      if (key === "ArrowRight") {
        return { ...state, caret: nextBoundary(state.buffer, state.caret), commit: null };
      }
    }
    const dRow = key === "ArrowUp" ? -1 : key === "ArrowDown" ? 1 : 0;
    const dCol = key === "ArrowLeft" ? -1 : key === "ArrowRight" ? 1 : 0;
    if (state.mode === "ready") return move(state, dRow, dCol);
    return commitAndMove(state, dRow, dCol);
  }

  if (key === "Home" && state.mode !== "ready") return { ...state, caret: 0, commit: null };
  if (key === "End" && state.mode !== "ready") {
    return { ...state, caret: state.buffer.length, commit: null };
  }

  if (key.length === 1) return insertKey(state, key);
  return state;
}
