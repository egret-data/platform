import type { Anchor, PivotPart, PivotPartStyle, SheetObject, StylePatch } from "@/api/generated/model";
import { pivotConfigOf } from "../../viz/pivotOps";
import { cellKey, contains, type PivotPlace } from "./pivotPlaces";

export type PivotObject = Extract<SheetObject, { type: "pivot" }>;

/** What a cell of a pivot is: the part it belongs to, and the field a figure is of. */
export interface PivotCell {
  part: PivotPart;
  /** The value field of a figure, as the pivot's settings spell it (`sum:amount`); null for a label or a header. */
  metric: string | null;
  /** A figure: it has rows behind it. */
  value: boolean;
  /** From the pivot's first cell, as the server takes it. */
  at: Anchor;
}

/** What the server writes in the row under a group's own rows (`Totals for North`). */
const TOTALS_FOR = "Totals for ";

/**
 * A row of the pivot's body is a subtotal when it has no last label and says so itself: by its text, or as a group that is closed.
 * A group without a value has an empty label too, and is an ordinary row; with one label column there are no subtotals.
 */
function isSubtotal({ view, anchor, toggles }: PivotPlace, r: number, textAt: (r: number, c: number) => string): boolean {
  const last = anchor.c + view.label_cols - 1;
  if (textAt(r, last) !== "") return false;
  for (let c = anchor.c; c < last; c++) if (textAt(r, c).startsWith(TOTALS_FOR) || toggles.get(cellKey(r, c))?.collapsed === true) return true;
  return false;
}

/**
 * The part the sheet's cell (`r`, `c`) belongs to, as `PivotLayout::part_at` has it on the server. `textAt` is what the sheet shows.
 * Null outside the pivot, and while its values are not there or are those of the picture before.
 */
export function pivotCellAt(place: PivotPlace, pivot: PivotObject, r: number, c: number, textAt: (r: number, c: number) => string): PivotCell | null {
  const { view, range, anchor } = place;
  if (place.held || view.state !== "ok" || !contains(range, r, c)) return null;
  const at = { r: r - anchor.r, c: c - anchor.c };
  if (at.r < view.header_rows) return { part: "header", metric: null, value: false, at };
  const { cols, metrics, showRowTotals = true, showColTotals = true } = pivotConfigOf(pivot.viz);
  const grandRow = showColTotals && r === range.r1;
  const leaf = !isSubtotal(place, r, textAt);
  if (at.c < view.label_cols) return { part: grandRow ? "grand_total" : leaf ? "row_labels" : "subtotal", metric: null, value: false, at };
  const grandColumn = cols.length > 0 && showRowTotals && c > range.c1 - metrics.length;
  const metric = metrics[(at.c - view.label_cols) % Math.max(1, metrics.length)] ?? null;
  return { part: grandRow || grandColumn ? "grand_total" : leaf ? "values" : "subtotal", metric, value: true, at };
}

/** Only values have a look per field; the server refuses one anywhere else. */
const fieldOf = (cell: PivotCell) => (cell.part === "values" ? cell.metric : null);
const isFor = (cell: PivotCell) => (s: PivotPartStyle) => s.part === cell.part && (s.metric ?? null) === fieldOf(cell);

/** The pivot's looks after `patch` on the part `cell` is in; null takes that part's look away. */
export function withPartStyle(styles: readonly PivotPartStyle[], cell: PivotCell, patch: StylePatch | null): PivotPartStyle[] {
  const mine = styles.find(isFor(cell));
  // A look given to the values of every field shows through a null taken out here, so that one is kept.
  const wider = fieldOf(cell) === null ? undefined : styles.find(s => s.part === cell.part && s.metric == null);
  const kept = Object.entries(patch === null ? {} : { ...mine?.style, ...patch }).filter(([key, value]) => value != null || wider?.style[key as keyof StylePatch] != null);
  const next: PivotPartStyle[] = kept.length === 0 ? [] : [{ part: cell.part, metric: fieldOf(cell), style: Object.fromEntries(kept) }];
  return mine === undefined ? [...styles, ...next] : styles.flatMap(s => (s === mine ? next : [s]));
}

/** The look the document gives the part `cell` is in. */
export function partStyle(styles: readonly PivotPartStyle[], cell: PivotCell): StylePatch {
  return styles.find(isFor(cell))?.style ?? {};
}

const PART_TEXT: Record<Exclude<PivotPart, "values">, string> = { header: "headers", row_labels: "row labels", subtotal: "subtotals", grand_total: "grand totals" };

/** What a format button says while a cell of a pivot is selected. */
export function partHint(cell: PivotCell, metricLabel: string): string {
  return `Applies to all ${cell.part === "values" ? `${metricLabel} values` : PART_TEXT[cell.part]} in this pivot`;
}
