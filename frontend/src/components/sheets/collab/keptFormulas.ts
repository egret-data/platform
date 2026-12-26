// S5 §5.4: after mergeDoc, a kept formula that names a tab may now point at a different tab (the merge freed a
// clashing name, or the name now belongs to the other person's tab). Such ops are listed for copying, never replayed,
// and formulas are never rewritten here. Pure: no React, no I/O.
import type { CellRange, WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";
import { tokenize } from "../formula/tokenize";
import { tabOf } from "../grid/sheet/opTab";

/** Two tab names are one name as the server folds them (`fold_tab_name`): trimmed, NFC, lower case. */
const fold = (name: string) => name.trim().normalize("NFC").toLowerCase();

/** Functions that build a reference from text, so the tabs they read cannot be known from the formula. */
const TEXT_REFERENCE_FUNCTIONS = new Set(["INDIRECT"]);

/**
 * The tab names a cell input may refer to, folded, in order of first use. Only formulas (input starting with `=`) name
 * tabs; a name inside a text string does not count. A bare name counts too, since it may be a table. `unsure` is true
 * when the formula builds a reference from text, or holds text the lexer cannot read (an unterminated quote, a name it
 * does not know how to end), so it may name a tab this function does not see.
 */
export function tabNamesIn(input: string): { names: string[]; unsure: boolean } {
  const names: string[] = [];
  let unsure = false;
  if (!input.startsWith("=")) return { names, unsure };
  const add = (name: string) => {
    const f = fold(name);
    if (!names.includes(f)) names.push(f);
  };
  for (const t of tokenize(input.slice(1))) {
    if (t.kind === "unknown" || t.unterminated === true) unsure = true;
    else if (t.kind === "function" && TEXT_REFERENCE_FUNCTIONS.has(t.text.toUpperCase())) unsure = true;
    else if (t.kind === "name") add(t.text);
    else if (t.kind === "ref" && t.ref !== undefined) {
      if (t.ref.sheet !== null) add(t.ref.sheet);
      if (t.ref.tab !== null) add(t.ref.tab);
    }
  }
  return { names, unsure };
}

const keyByName = (d: WorkbookDoc) => new Map((d.tabs ?? []).map(t => [fold(t.name), t.key]));

/**
 * The folded names that name a different tab, or no tab, in `merged` than in `mine` (the document my ops were made
 * against): a name the merge changed, one that now belongs to the other person's tab, or one that is gone.
 */
export function changedNames(mine: WorkbookDoc, merged: WorkbookDoc): Set<string> {
  const before = keyByName(mine);
  const after = keyByName(merged);
  const out = new Set<string>();
  for (const name of new Set([...before.keys(), ...after.keys()])) if (before.get(name) !== after.get(name)) out.add(name);
  return out;
}

/** The inputs an op types into cells. */
function inputsOf(op: CellOp): string[] {
  switch (op.op) {
    case "set":
    case "set_all":
      return [op.input];
    case "set_range":
      return op.inputs.flat();
    default:
      return [];
  }
}

interface Area {
  tab: string;
  range: CellRange;
}

const norm = (r: CellRange): CellRange => ({
  r0: Math.min(r.r0, r.r1),
  r1: Math.max(r.r0, r.r1),
  c0: Math.min(r.c0, r.c1),
  c1: Math.max(r.c0, r.c1),
});

const overlaps = (a: Area, b: Area) =>
  a.tab === b.tab && a.range.r0 <= b.range.r1 && b.range.r0 <= a.range.r1 && a.range.c0 <= b.range.c1 && b.range.c0 <= a.range.c1;

/** The cells an op writes. */
function writes(op: CellOp, tab: string): Area[] {
  switch (op.op) {
    case "set":
      return [{ tab, range: { r0: op.r, c0: op.c, r1: op.r, c1: op.c } }];
    case "set_range": {
      const width = Math.max(0, ...op.inputs.map(row => row.length));
      if (op.inputs.length === 0 || width === 0) return [];
      return [{ tab, range: { r0: op.r, c0: op.c, r1: op.r + op.inputs.length - 1, c1: op.c + width - 1 } }];
    }
    case "set_all":
    case "clear":
    case "format":
      return [{ tab, range: norm(op.range) }];
    case "copy":
    case "fill":
      return [{ tab, range: norm(op.dst) }];
    case "move": {
      const s = norm(op.src.range);
      const dst = { r0: op.dst.r, c0: op.dst.c, r1: op.dst.r + s.r1 - s.r0, c1: op.dst.c + s.c1 - s.c0 };
      return [{ tab: op.src.tab, range: s }, { tab, range: dst }];
    }
    default:
      return [];
  }
}

/** The cells an op reads to decide what it writes. */
function reads(op: CellOp, tab: string): Area[] {
  switch (op.op) {
    case "copy":
    case "move":
      return [{ tab: op.src.tab, range: norm(op.src.range) }];
    case "fill":
      return [{ tab, range: norm(op.src) }];
    default:
      return [];
  }
}

/**
 * Splits kept ops into those that may be sent again after `mineDoc` was merged into `merged`, and those that must only
 * be listed for copying, each in their original order. An op is listed when:
 * - a formula it types names a tab name whose tab changed in the merge (see `changedNames`), or, once any name
 *   changed, the formula may name a tab this function cannot see (`tabNamesIn(...).unsure`);
 * - its tab is not in the merged document;
 * - it copies, moves or fills from a cell that an earlier listed op writes.
 * `opts.tab` is the tab an op without `tab` belongs to. Nothing is rewritten, and the inputs are not changed.
 */
export function splitKeptOps(
  ops: readonly CellOp[],
  mineDoc: WorkbookDoc,
  merged: WorkbookDoc,
  opts: { tab?: string } = {},
): { replay: CellOp[]; list: CellOp[] } {
  const changed = changedNames(mineDoc, merged);
  const present = new Set((merged.tabs ?? []).map(t => t.key));
  const replay: CellOp[] = [];
  const list: CellOp[] = [];
  const listedWrites: Area[] = [];

  for (const op of ops) {
    const named = tabOf(op);
    const tab = named ?? opts.tab ?? "";
    const tabGone = named != null && !present.has(named);
    const namesChanged =
      changed.size > 0 &&
      inputsOf(op).some(input => {
        const { names, unsure } = tabNamesIn(input);
        return unsure || names.some(n => changed.has(n));
      });
    const readsListed = reads(op, tab).some(r => listedWrites.some(w => overlaps(r, w)));
    if (tabGone || namesChanged || readsListed) {
      list.push(op);
      listedWrites.push(...writes(op, tab));
    } else replay.push(op);
  }
  return { replay, list };
}
