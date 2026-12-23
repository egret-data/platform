import type { KeyEventLike } from "../grid/input/keymap";

export type KeyStep = string | KeyEventLike;

export interface PointCase {
  name: string;
  cell: string;
  original?: string;
  buffer: string;
  caret?: number;
  mode?: "ready" | "enter" | "edit";
  keys: KeyStep[];
  expect: {
    mode?: "ready" | "enter" | "edit";
    buffer?: string;
    caret?: number;
    pointing: boolean;
    commit?: { row: number; col: number; value: string } | null;
    row?: number;
    col?: number;
  };
}

export function parseCell(name: string): { row: number; col: number } {
  const match = /^([A-Z]+)(\d+)$/.exec(name);
  if (match === null) throw new Error(`bad cell: ${name}`);
  let col = 0;
  for (const ch of match[1]) col = col * 26 + (ch.charCodeAt(0) - 64);
  return { row: Number(match[2]) - 1, col: col - 1 };
}

export function toKeyEvent(step: KeyStep): KeyEventLike {
  if (typeof step !== "string") return step;
  const parts = step.split("+");
  const key = parts.pop() ?? "";
  const event: KeyEventLike = { key, shiftKey: parts.includes("Shift") };
  if (parts.includes("Ctrl")) event.ctrlKey = true;
  if (parts.includes("Meta")) event.metaKey = true;
  if (parts.includes("Alt")) event.altKey = true;
  return event;
}
// The 30 cases are derived from docs/en/specs/2026-12-21-r5-sheets-frontend-research.md § 2.2.
export const CASES: readonly PointCase[] = [
  {
    name: "after = ArrowRight inserts the cell to the right",
    cell: "C3",
    buffer: "=",
    keys: ["ArrowRight"],
    expect: { buffer: "=D3", caret: 3, pointing: true },
  },
  {
    name: "after = ArrowDown inserts the cell below",
    cell: "C3",
    buffer: "=",
    keys: ["ArrowDown"],
    expect: { buffer: "=C4", caret: 3, pointing: true },
  },
  {
    name: "after = ArrowUp inserts the cell above",
    cell: "C3",
    buffer: "=",
    keys: ["ArrowUp"],
    expect: { buffer: "=C2", caret: 3, pointing: true },
  },
  {
    name: "after = ArrowLeft inserts the cell to the left",
    cell: "C3",
    buffer: "=",
    keys: ["ArrowLeft"],
    expect: { buffer: "=B3", caret: 3, pointing: true },
  },
  {
    name: "after + ArrowDown inserts the cell below the edited cell",
    cell: "A2",
    buffer: "=A1+",
    keys: ["ArrowDown"],
    expect: { buffer: "=A1+A3", caret: 6, pointing: true },
  },
  {
    name: "after + ArrowRight inserts the cell to the right of the edited cell",
    cell: "A2",
    buffer: "=A1+",
    keys: ["ArrowRight"],
    expect: { buffer: "=A1+B2", caret: 6, pointing: true },
  },
  {
    name: "after ( ArrowUp inserts the cell above",
    cell: "B5",
    buffer: "=SUM(",
    keys: ["ArrowUp"],
    expect: { buffer: "=SUM(B4", caret: 7, pointing: true },
  },
  {
    name: "after , ArrowDown inserts the cell below",
    cell: "A1",
    buffer: "=IF(A1>0,",
    keys: ["ArrowDown"],
    expect: { buffer: "=IF(A1>0,A2", caret: 11, pointing: true },
  },
  {
    name: "after / ArrowDown inserts the cell below",
    cell: "A2",
    buffer: "=A1/",
    keys: ["ArrowDown"],
    expect: { buffer: "=A1/A3", caret: 6, pointing: true },
  },
  {
    name: "Shift+Arrow extends the inserted reference into a range",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["ArrowDown", "Shift+ArrowDown"],
    expect: { buffer: "=SUM(A3:A4", caret: 10, pointing: true },
  },
  {
    name: "repeated Shift+Arrow grows the range",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["ArrowDown", "Shift+ArrowDown", "Shift+ArrowDown"],
    expect: { buffer: "=SUM(A3:A5", caret: 10, pointing: true },
  },
  {
    name: "Shift+ArrowRight extends horizontally",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["ArrowRight", "Shift+ArrowRight", "Shift+ArrowRight"],
    expect: { buffer: "=SUM(B2:D2", caret: 10, pointing: true },
  },
  {
    name: "Shift+ArrowLeft shrinks an existing range",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["ArrowRight", "Shift+ArrowRight", "Shift+ArrowRight", "Shift+ArrowLeft"],
    expect: { buffer: "=SUM(B2:C2", caret: 10, pointing: true },
  },
  {
    name: "Shift+Arrow with no reference yet starts a range at the edited cell",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["Shift+ArrowDown"],
    expect: { buffer: "=SUM(A2:A3", caret: 10, pointing: true },
  },
  {
    name: "F2 enters Point mode and the next arrow inserts a reference",
    cell: "A2",
    buffer: "=A1+",
    keys: ["F2", "ArrowDown"],
    expect: { mode: "edit", buffer: "=A1+A3", caret: 6, pointing: true },
  },
  {
    name: "F2 toggles Point mode back to Edit mode",
    cell: "A2",
    buffer: "=A1+",
    keys: ["F2", "ArrowDown", "F2"],
    expect: { mode: "edit", buffer: "=A1+A3", caret: 6, pointing: false },
  },
  {
    name: "F2 on a formula attaches the reference at the caret so arrows move it",
    cell: "A2",
    buffer: "=A1",
    keys: ["F2", "ArrowDown"],
    expect: { mode: "edit", buffer: "=A2", caret: 3, pointing: true },
  },
  {
    name: "F4 cycles A1 to $A$1",
    cell: "A2",
    buffer: "=A1",
    keys: ["F2", "F4"],
    expect: { buffer: "=$A$1", caret: 5, pointing: true },
  },
  {
    name: "F4 cycles $A$1 to A$1",
    cell: "A2",
    buffer: "=$A$1",
    keys: ["F2", "F4"],
    expect: { buffer: "=A$1", caret: 4, pointing: true },
  },
  {
    name: "F4 cycles A$1 to $A1",
    cell: "A2",
    buffer: "=A$1",
    keys: ["F2", "F4"],
    expect: { buffer: "=$A1", caret: 4, pointing: true },
  },
  {
    name: "F4 cycles $A1 back to A1",
    cell: "A2",
    buffer: "=$A1",
    keys: ["F2", "F4"],
    expect: { buffer: "=A1", caret: 3, pointing: true },
  },
  {
    name: "F4 in Edit mode cycles only the reference at the caret",
    cell: "A2",
    buffer: "=A1+B2",
    caret: 3,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=$A$1+B2", caret: 5, pointing: false },
  },
  {
    name: "Tab completes a function name to VLOOKUP(",
    cell: "A2",
    buffer: "=VL",
    keys: ["Tab"],
    expect: { mode: "edit", buffer: "=VLOOKUP(", caret: 9, pointing: false },
  },
  {
    name: "Tab completes a function prefix; the alphabetically first function wins",
    cell: "A2",
    buffer: "=SU",
    keys: ["Tab"],
    expect: { mode: "edit", buffer: "=SUM(", caret: 5, pointing: false },
  },
  {
    name: "Tab completes a function name in the middle of a formula",
    cell: "A2",
    buffer: "=SUM(A1)+vl",
    keys: ["Tab"],
    expect: { mode: "edit", buffer: "=SUM(A1)+VLOOKUP(", caret: 17, pointing: false },
  },
  {
    name: "typing an operator leaves Point mode and the next arrow re-enters it",
    cell: "A2",
    buffer: "=A1+",
    keys: ["ArrowDown", "*", "ArrowRight"],
    expect: { buffer: "=A1+A3*B2", caret: 9, pointing: true },
  },
  {
    name: "Esc cancels Point mode and restores the original cell value",
    cell: "A2",
    original: "old",
    buffer: "=A1+",
    keys: ["F2", "ArrowDown", "Escape"],
    expect: { mode: "ready", buffer: "old", caret: 0, pointing: false, commit: null },
  },
  {
    name: "Esc cancels a formula entered from Point mode",
    cell: "A1",
    buffer: "=SUM(",
    keys: ["ArrowDown", "Escape"],
    expect: { mode: "ready", buffer: "", caret: 0, pointing: false, commit: null },
  },
  {
    name: "ArrowDown after a closing parenthesis does not insert a reference",
    cell: "A2",
    buffer: "=SUM(A1)",
    keys: ["ArrowDown"],
    expect: {
      mode: "ready",
      buffer: "",
      pointing: false,
      commit: { row: 1, col: 0, value: "=SUM(A1)" },
      row: 2,
      col: 0,
    },
  },
  {
    name: "ArrowDown after a number does not insert a reference",
    cell: "A2",
    buffer: "=A1+2",
    keys: ["ArrowDown"],
    expect: {
      mode: "ready",
      buffer: "",
      pointing: false,
      commit: { row: 1, col: 0, value: "=A1+2" },
      row: 2,
      col: 0,
    },
  },
  {
    name: "F4 leaves a reference inside a string literal unchanged",
    cell: "A2",
    buffer: "=\"A1\"",
    caret: 4,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=\"A1\"", caret: 4, pointing: false },
  },
  {
    name: "ArrowDown after a comma inside a string literal does not insert a reference",
    cell: "A2",
    buffer: "=\"a,\"",
    caret: 4,
    keys: ["ArrowDown"],
    expect: {
      mode: "ready",
      buffer: "",
      caret: 0,
      pointing: false,
      commit: { row: 1, col: 0, value: "=\"a,\"" },
      row: 2,
      col: 0,
    },
  },
  {
    name: "F4 cycles the cell part of a sheet-qualified reference",
    cell: "A2",
    buffer: "=Sheet1!A1",
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=Sheet1!$A$1", caret: 12, pointing: false },
  },
  {
    name: "F4 cycles the cell part of a quoted sheet-qualified reference",
    cell: "A2",
    buffer: "='My Sheet'!A1",
    keys: ["F4"],
    expect: { mode: "edit", buffer: "='My Sheet'!$A$1", caret: 16, pointing: false },
  },
  {
    name: "F4 leaves a sheet name that looks like a cell unchanged",
    cell: "A2",
    buffer: "='Q1'!A1",
    caret: 4,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "='Q1'!A1", caret: 4, pointing: false },
  },
  {
    name: "F4 cycles the cell part of a quoted sheet name that looks like a cell",
    cell: "A2",
    buffer: "='Q1'!A1",
    caret: 8,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "='Q1'!$A$1", caret: 10, pointing: false },
  },
  {
    name: "F4 handles a doubled apostrophe inside a quoted sheet name",
    cell: "A2",
    buffer: "='It''s'!A1",
    keys: ["F4"],
    expect: { mode: "edit", buffer: "='It''s'!$A$1", caret: 13, pointing: false },
  },
  {
    name: "F4 ignores a double quote inside a single-quoted sheet name",
    cell: "A2",
    buffer: "='a\"b'!A1",
    caret: 9,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "='a\"b'!$A$1", caret: 11, pointing: false },
  },
  {
    name: "F4 leaves a cell reference followed by ! unchanged because it is a sheet name",
    cell: "A2",
    buffer: "=A1!B2",
    caret: 3,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=A1!B2", caret: 3, pointing: false },
  },
  {
    name: "F4 still cycles the cell after a sheet name that looks like a cell",
    cell: "A2",
    buffer: "=A1!B2",
    caret: 6,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=A1!$B$2", caret: 8, pointing: false },
  },
  {
    name: "ArrowRight after an operator right after a string literal points",
    cell: "A2",
    buffer: "=\"a\"+",
    keys: ["ArrowRight"],
    expect: { buffer: "=\"a\"+B2", caret: 7, pointing: true },
  },
  {
    name: "F4 ignores a reference after an escaped double quote inside a string",
    cell: "A2",
    buffer: "=\"a\"\"A1\"",
    caret: 6,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=\"a\"\"A1\"", caret: 6, pointing: false },
  },
  {
    name: "trailing whitespace after a trigger still points",
    cell: "A2",
    buffer: "=SUM( ",
    keys: ["ArrowDown"],
    expect: { buffer: "=SUM( A3", caret: 8, pointing: true },
  },
  {
    name: "after ; ArrowDown does not insert a reference (`;` is not a separator)",
    cell: "A2",
    buffer: "=SUM(A1;",
    keys: ["ArrowDown"],
    expect: { mode: "ready", buffer: "", pointing: false, commit: { row: 1, col: 0, value: "=SUM(A1;" }, row: 2, col: 0 },
  },
  {
    name: "after : ArrowDown inserts the cell below",
    cell: "A2",
    buffer: "=A1:",
    keys: ["ArrowDown"],
    expect: { buffer: "=A1:A3", caret: 6, pointing: true },
  },
  {
    name: "ArrowRight at the last column stays on that cell",
    cell: "Z100",
    buffer: "=",
    keys: ["ArrowRight"],
    expect: { buffer: "=Z100", caret: 5, pointing: true },
  },
  {
    name: "ArrowDown at the last row stays on that cell",
    cell: "Z100",
    buffer: "=",
    keys: ["ArrowDown"],
    expect: { buffer: "=Z100", caret: 5, pointing: true },
  },
  {
    name: "Shift+Arrow crossing the anchor normalises the range",
    cell: "A2",
    buffer: "=SUM(",
    keys: ["Shift+ArrowDown", "Shift+ArrowUp", "Shift+ArrowUp"],
    expect: { buffer: "=SUM(A1:A2", caret: 10, pointing: true },
  },
  {
    name: "Ctrl+ArrowDown does not insert a reference",
    cell: "A2",
    buffer: "=",
    keys: ["Ctrl+ArrowDown"],
    expect: { mode: "edit", buffer: "=", caret: 1, pointing: false },
  },
  {
    name: "Meta+ArrowDown does not insert a reference",
    cell: "A2",
    buffer: "=",
    keys: ["Meta+ArrowDown"],
    expect: { mode: "edit", buffer: "=", caret: 1, pointing: false },
  },
  {
    name: "Alt+ArrowDown does not insert a reference",
    cell: "A2",
    buffer: "=",
    keys: ["Alt+ArrowDown"],
    expect: { mode: "edit", buffer: "=", caret: 1, pointing: false },
  },
  {
    name: "an IME composing ArrowDown does not insert a reference",
    cell: "A2",
    buffer: "=",
    keys: [{ key: "ArrowDown", isComposing: true }],
    expect: { mode: "edit", buffer: "=", caret: 1, pointing: false },
  },
  {
    name: "an IME process (keyCode 229) ArrowDown does not insert a reference",
    cell: "A2",
    buffer: "=",
    keys: [{ key: "ArrowDown", keyCode: 229 }],
    expect: { mode: "edit", buffer: "=", caret: 1, pointing: false },
  },
  {
    name: "Enter mode points on an arrow after a trigger",
    cell: "A2",
    buffer: "=",
    mode: "enter",
    keys: ["ArrowDown"],
    expect: { mode: "enter", buffer: "=A3", caret: 3, pointing: true },
  },
  {
    name: "Tab after an operator commits the formula and moves right",
    cell: "A2",
    buffer: "=A1+",
    keys: ["Tab"],
    expect: {
      mode: "ready",
      buffer: "",
      caret: 0,
      pointing: false,
      commit: { row: 1, col: 0, value: "=A1+" },
      row: 1,
      col: 1,
    },
  },
  {
    name: "F4 cycles the reference before a string concat literal",
    cell: "A2",
    buffer: "=A1&\"x\"",
    caret: 3,
    keys: ["F4"],
    expect: { mode: "edit", buffer: "=$A$1&\"x\"", caret: 5, pointing: false },
  },
];
