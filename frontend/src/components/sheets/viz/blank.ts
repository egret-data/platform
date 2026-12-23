import type { AnyChartParams } from "@/api/charts";
import { isNumericType, isTemporalType } from "@/components/chart/format-types";

/** What a NULL group is called in Sheets: the pivot's `(blank)` group, and the drill tab's name part. */
export const BLANK_LABEL = "(blank)";

/**
 * A sheet chart's rows with every NULL in a text dimension (the x axis, a breakout) written as `(blank)`.
 *
 * Explore's cartesian builder drops a row whose category is NULL (`buildCartesianOption`: `rows.filter((r) =>
 * r[xi] != null)`), so the NULL group a sheet chart runs, and its pivot shows, was never drawn (bug J). Labelling it
 * here keeps Explore's charts as they are and gives the chart tab and the dashboard tile the same bar. Date and number
 * dimensions are left alone: their axes order by value and cannot hold a word. The input is returned as is when
 * nothing changes, so a memo keyed on it holds.
 */
export function labelBlankDimensions(
  params: AnyChartParams,
  columns: readonly { name: string; type: string }[],
  rows: unknown[][],
): unknown[][] {
  const dims = (params as { spec?: { dimensions?: unknown } }).spec?.dimensions;
  if (!Array.isArray(dims) || dims.length === 0) return rows;
  const at = columns.flatMap((c, i) =>
    dims.includes(c.name) && !isNumericType(c.type) && !isTemporalType(c.type) ? [i] : [],
  );
  if (at.length === 0 || !rows.some((r) => at.some((i) => r[i] == null))) return rows;
  return rows.map((r) => (at.some((i) => r[i] == null) ? r.map((v, i) => (v == null && at.includes(i) ? BLANK_LABEL : v)) : r));
}
