import { tokenize } from "./tokenize";

export interface BufferEdit {
  buffer: string;
  caret: number;
}

// A1 → $A$1 → A$1 → $A1 → A1
function nextFlags(absCol: boolean, absRow: boolean): [boolean, boolean] {
  if (!absCol && !absRow) return [true, true];
  if (absCol && absRow) return [false, true];
  if (!absCol && absRow) return [true, false];
  return [false, false];
}

const CELL_RE = /^(\$?)([A-Za-z]{1,3})(\$?)(\d+)$/;

function cycleCell(cell: string, flags: [boolean, boolean]): string {
  const m = CELL_RE.exec(cell);
  if (m === null) return cell;
  return `${flags[0] ? "$" : ""}${m[2]}${flags[1] ? "$" : ""}${m[4]}`;
}

/**
 * F4 on the reference under (or just before) the caret. A range cycles both ends together, from the flags of its
 * first cell, as Excel does; a sheet prefix is kept. Whole-column/row ranges and structured refs have no `$` form,
 * so they return null. The caret lands at the end of the rewritten ref.
 */
export function cycleRefAtCaret(buffer: string, caret: number): BufferEdit | null {
  if (!buffer.trimStart().startsWith("=")) return null;
  const token = tokenize(buffer).find((t) => t.kind === "ref" && t.start <= caret && caret <= t.end);
  if (token?.ref === undefined || (token.ref.kind !== "cell" && token.ref.kind !== "range")) return null;
  const bang = token.text.lastIndexOf("!");
  const prefix = bang < 0 ? "" : token.text.slice(0, bang + 1);
  const body = token.text.slice(bang + 1);
  const cells = body.split(":");
  const first = CELL_RE.exec(cells[0]);
  if (first === null) return null;
  const flags = nextFlags(first[1] === "$", first[3] === "$");
  const text = prefix + cells.map((c) => cycleCell(c, flags)).join(":");
  return { buffer: buffer.slice(0, token.start) + text + buffer.slice(token.end), caret: token.start + text.length };
}
