// Co-editing T12: where a cell, a range or a piece of the screen is after the wire steps of the
// writes since it was placed. This is the browser twin of the server's `coedit/position.rs`,
// limited to index shifting: no formula work. The 500 cases of
// `crates/egret-sheets/tests/fixtures/coedit/positions.json` are the server's own answers.

import type { CellRange, WireStep } from "@/api/generated/model";

/** A cell on a sheet tab: the tab key, a row and a column. */
export interface CellPosition {
  tab: string;
  r: number;
  c: number;
}

/** A cell range on a sheet tab. */
export interface RangePosition {
  tab: string;
  range: CellRange;
}

/** What the person sees when an open cell editor's row or column was deleted: the text is kept. */
export const EDITOR_ROW_GONE_TEXT = "The row or column you were editing was deleted. Your text is kept.";

/** A selection on one tab: its active cell and one or more ranges. */
export interface SelectionPosition {
  tab: string;
  active: { r: number; c: number };
  ranges: CellRange[];
}

/** An open cell editor: its cell and the text in it. */
export interface OpenEditorPosition extends CellPosition {
  text: string;
}

/** An open cell editor after the steps; `notice` says why it is not at its old cell, or null. */
export interface RemappedEditorPosition extends CellPosition {
  text: string;
  notice: string | null;
}

/**
 * Where `pos` is after `steps`, or null when a delete took its row or column. Steps on a tab
 * other than the position's are ignored; a `moved` step follows a cell inside its cut block,
 * also to another tab.
 */
export function remap(pos: CellPosition, steps: readonly WireStep[]): CellPosition | null {
  let { tab, r, c } = pos;
  for (const step of steps) {
    if (step.step === "lines") {
      if (step.tab !== tab) continue;
      const { axis, at, count, insert } = step;
      const end = at + count;
      if (axis === "rows") {
        if (insert) {
          if (r >= at) r += count;
        } else if (r >= at && r < end) {
          return null;
        } else if (r >= end) {
          r -= count;
        }
      } else if (insert) {
        if (c >= at) c += count;
      } else if (c >= at && c < end) {
        return null;
      } else if (c >= end) {
        c -= count;
      }
    } else if (step.step === "moved") {
      if (step.from !== tab) continue;
      const { r0, c0, r1, c1 } = step.src;
      if (r >= r0 && r <= r1 && c >= c0 && c <= c1) {
        tab = step.to;
        r = step.dst.r + (r - r0);
        c = step.dst.c + (c - c0);
      }
    }
  }
  return { tab, r, c };
}

/**
 * Like `remap`, for a cell that stays selected when its line is deleted: it moves to the line
 * that takes the deleted line's place (the next row or column). Never null.
 */
export function remapActive(pos: CellPosition, steps: readonly WireStep[]): CellPosition {
  let { tab, r, c } = pos;
  for (const step of steps) {
    if (step.step === "lines") {
      if (step.tab !== tab) continue;
      const { axis, at, count, insert } = step;
      const end = at + count;
      if (axis === "rows") {
        if (insert) {
          if (r >= at) r += count;
        } else if (r >= at && r < end) {
          r = at;
        } else if (r >= end) {
          r -= count;
        }
      } else if (insert) {
        if (c >= at) c += count;
      } else if (c >= at && c < end) {
        c = at;
      } else if (c >= end) {
        c -= count;
      }
    } else if (step.step === "moved") {
      if (step.from !== tab) continue;
      const { r0, c0, r1, c1 } = step.src;
      if (r >= r0 && r <= r1 && c >= c0 && c <= c1) {
        tab = step.to;
        r = step.dst.r + (r - r0);
        c = step.dst.c + (c - c0);
      }
    }
  }
  return { tab, r, c };
}

/**
 * Where a range is after `steps`: inserted lines inside it grow it, deleted lines in it shrink
 * it, and a range wholly inside a cut block follows it to the new place (other tab included).
 * Null only when nothing of the range is left (every row or every column deleted).
 */
export function remapRange(ref: RangePosition, steps: readonly WireStep[]): RangePosition | null {
  let { tab } = ref;
  let { r0, c0, r1, c1 } = ref.range;
  for (const step of steps) {
    if (step.step === "lines") {
      if (step.tab !== tab) continue;
      const { axis, at, count, insert } = step;
      const end = at + count;
      if (axis === "rows") {
        if (insert) {
          if (r0 >= at) r0 += count;
          if (r1 >= at) r1 += count;
        } else {
          const overlap = Math.max(0, Math.min(r1, end - 1) - Math.max(r0, at) + 1);
          if (overlap >= r1 - r0 + 1) return null;
          const nextR0 = r0 - Math.max(0, Math.min(r0, end) - at);
          const nextR1 = r1 - Math.max(0, Math.min(r1 + 1, end) - at);
          r0 = nextR0;
          r1 = nextR1;
        }
      } else if (insert) {
        if (c0 >= at) c0 += count;
        if (c1 >= at) c1 += count;
      } else {
        const overlap = Math.max(0, Math.min(c1, end - 1) - Math.max(c0, at) + 1);
        if (overlap >= c1 - c0 + 1) return null;
        const nextC0 = c0 - Math.max(0, Math.min(c0, end) - at);
        const nextC1 = c1 - Math.max(0, Math.min(c1 + 1, end) - at);
        c0 = nextC0;
        c1 = nextC1;
      }
    } else if (step.step === "moved") {
      if (step.from !== tab) continue;
      const { src, dst } = step;
      if (r0 >= src.r0 && r1 <= src.r1 && c0 >= src.c0 && c1 <= src.c1) {
        tab = step.to;
        const nextR0 = dst.r + (r0 - src.r0);
        const nextR1 = dst.r + (r1 - src.r0);
        const nextC0 = dst.c + (c0 - src.c0);
        const nextC1 = dst.c + (c1 - src.c0);
        r0 = nextR0;
        r1 = nextR1;
        c0 = nextC0;
        c1 = nextC1;
      }
    }
  }
  return { tab, range: { r0, c0, r1, c1 } };
}

/**
 * The selection (several ranges and an active cell) after `steps`. Ranges that are gone are
 * dropped; when none is left, the selection falls back to the active cell, which moves to the
 * next line if its row or column was deleted.
 */
export function remapSelection(selection: SelectionPosition, steps: readonly WireStep[]): SelectionPosition {
  const active = remapActive({ tab: selection.tab, r: selection.active.r, c: selection.active.c }, steps);
  const ranges: CellRange[] = [];
  for (const range of selection.ranges) {
    const mapped = remapRange({ tab: selection.tab, range }, steps);
    if (mapped !== null && mapped.tab === active.tab) ranges.push(mapped.range);
  }
  if (ranges.length === 0) ranges.push({ r0: active.r, c0: active.c, r1: active.r, c1: active.c });
  return { tab: active.tab, active: { r: active.r, c: active.c }, ranges };
}

/**
 * An open cell editor after `steps`: it follows its cell with the text it holds. When its row or
 * column is gone the text stays, the editor moves to the next line and `notice` says so.
 */
export function remapEditor(editor: OpenEditorPosition, steps: readonly WireStep[]): RemappedEditorPosition {
  const mapped = remap(editor, steps);
  if (mapped !== null) return { ...mapped, text: editor.text, notice: null };
  return { ...remapActive(editor, steps), text: editor.text, notice: EDITOR_ROW_GONE_TEXT };
}
