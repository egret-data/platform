import type { AnyChartParams } from "@/api/charts";
import { isNumericType, isTemporalType } from "@/components/chart/format-types";

/** What a NULL group is called on a Sheets chart and in the drill tab's name part. The pivot grid heads a NULL group with an empty label. */
export const BLANK_LABEL = "(blank)";
/**
 * What the TEXT `(blank)` is called in a column that also holds a real NULL, so the two stay two groups. The NULL keeps
 * `(blank)` whatever else the rows hold: a series key (and so its auto colour and a name-keyed `seriesColors` entry) is
 * its label, so the NULL's must not move when a filter removes the text rows. Only the rarer text value moves aside.
 */
export const TEXT_LABEL_WHEN_NULL_PRESENT = "(blank) (text)";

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
  // A NULL is always `(blank)`. In a column that also holds the text `(blank)` and a NULL, the text takes the next free
  // label, so the two stay two groups (two bars, two series) instead of merging under one name.
  const hasNull = (i: number) => rows.some((r) => r[i] == null);
  const textLabel = new Map<number, string>();
  for (const i of at) {
    if (!hasNull(i)) continue;
    const taken = new Set(rows.map((r) => r[i]));
    if (!taken.has(BLANK_LABEL)) continue;
    let l = TEXT_LABEL_WHEN_NULL_PRESENT;
    for (let n = 2; taken.has(l); n++) l = `(blank) (text ${n})`;
    textLabel.set(i, l);
  }
  return rows.map((r) =>
    at.some((i) => r[i] == null || (textLabel.has(i) && r[i] === BLANK_LABEL))
      ? r.map((v, i) => (!at.includes(i) ? v : v == null ? BLANK_LABEL : textLabel.has(i) && v === BLANK_LABEL ? textLabel.get(i)! : v))
      : r,
  );
}
