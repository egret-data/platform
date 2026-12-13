import type { DbtDataDiff, DbtDataDiffModel, DbtDataDiffSkipReason, DbtDataDiffWarning } from "@/api/generated/model";

/** Why a model was not compared, in plain words. */
export const SKIP_REASON_LABEL: Record<DbtDataDiffSkipReason, string> = {
  no_baseline_table: "Not compared: it has no table in production yet.",
  view: "Not compared: it is a view, so there is no stored data to compare.",
  new_model: "Not compared: the model is new, so there is nothing to compare with.",
  too_large: "Not compared: the table is too large to compare.",
  timed_out: "Not compared: the comparison took too long.",
  error: "Not compared: the comparison failed.",
  masked: "Not compared: values are masked for you, so they can't be compared.",
};

export const WARNING_LABEL: Record<DbtDataDiffWarning, string> = {
  rows_removed: "Rows removed",
  column_removed: "Column dropped",
  type_changed: "Type changed",
  duplicate_keys: "Duplicate keys",
  filtered: "Filtered",
};

/** "6 models compared · 2 changed · 1 skipped". */
export function dataDiffSummaryLine(d: { compared: number; changed: number; skipped: number }): string {
  return `${d.compared} ${d.compared === 1 ? "model" : "models"} compared · ${d.changed} changed · ${d.skipped} skipped`;
}

/** "+59", "-3" or "no change" for the row count of a model. */
export function rowDelta(m: DbtDataDiffModel): string | null {
  const { before, after } = m.rows;
  if (before == null || after == null) return null;
  const d = after - before;
  return d === 0 ? "no change" : `${d > 0 ? "+" : "−"}${Math.abs(d).toLocaleString("en-US")}`;
}

/** The line shown in the Plan: "Data diff: 2 models changed, 1 with removed rows". */
export function dataDiffPlanLine(d: DbtDataDiff): string {
  const removed = d.models.filter((m) => m.warnings.includes("rows_removed")).length;
  const base = `Data diff: ${d.changed} ${d.changed === 1 ? "model" : "models"} changed`;
  return removed > 0 ? `${base}, ${removed} with removed rows` : base;
}
