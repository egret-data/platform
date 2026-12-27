import type { CellRange } from "@/api/generated/model";

/** One direction of the sheet, in pixels from its first line. */
export interface Axis {
  /** How many lines the sheet has. */
  count: number;
  /** Where line `index` starts; `count` gives the end of the sheet. */
  offset(index: number): number;
  /** The line that holds this pixel. A hidden line (size 0) holds none. */
  indexAt(px: number): number;
}

/**
 * `count` lines of `defaultSize`, some with a size of their own. Only the lines with a size are stored, with the running sum of
 * what they add, so 100,000 rows cost nothing and each lookup is a binary search.
 */
export function makeAxis(count: number, defaultSize: number, sizes: ReadonlyMap<number, number>): Axis {
  const lines = [...sizes].filter(([i]) => i >= 0 && i < count).sort((a, b) => a[0] - b[0]);
  const at = lines.map(([i]) => i);
  // added[k]: what the first k sized lines add to (or take from) the default sizes.
  const added = [0];
  for (const [, size] of lines) added.push(added[added.length - 1]! + size - defaultSize);

  const offset = (index: number): number => {
    const i = Math.max(0, Math.min(count, index));
    let lo = 0;
    let hi = at.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (at[mid]! < i) lo = mid + 1;
      else hi = mid;
    }
    return i * defaultSize + added[lo]!;
  };
  const indexAt = (px: number): number => {
    // The last line that starts at or before the pixel; of lines that start together (hidden ones), the last is the visible one.
    let lo = 0;
    let hi = Math.max(0, count - 1);
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (offset(mid) <= px) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  };
  return { count, offset, indexAt };
}

export interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** The pixels of a cell range, from the corner of the first cell of the sheet. */
export function boxOf(range: CellRange, rows: Axis, cols: Axis): Box {
  const x = cols.offset(range.c0);
  const y = rows.offset(range.r0);
  return { x, y, w: cols.offset(range.c1 + 1) - x, h: rows.offset(range.r1 + 1) - y };
}
