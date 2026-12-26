import type { CellRange } from "@/api/generated/model";

/**
 * Conditional formats as plan G7b freezes them (`CondStyle` and `Banding` are the types of `sheet/cond.rs`; the format view is
 * step B2). Written by hand only until B2 is in `openapi.json`: the generated types take their place then.
 */

/** What the matching rules set on one cell; a property nobody set is absent or null. Colours are `#rrggbb`. */
export interface CondStyle {
  b?: boolean | null;
  i?: boolean | null;
  u?: boolean | null;
  strike?: boolean | null;
  color?: string | null;
  fill?: string | null;
}

/** Alternating colours of a plain range. */
export interface Banding {
  id: string;
  range: CellRange;
  /** The colour of the first row, when it is a header. */
  header?: string | null;
  first: string;
  second: string;
}

export type CondSkipReason = "masked" | "too_slow" | "formula_error" | "source_unavailable";

export interface CondSkip {
  rule: string;
  reason: CondSkipReason;
}

/** `POST …/tabs/{tab}/cells/format-view`: at most 5,000 cells a request. */
export interface FormatViewRequest {
  session: string | null;
  range: CellRange;
}

export interface FormatViewResponse {
  rev: number;
  styles: CondStyle[];
  /** `[row, column, index in styles]`, matched cells only. */
  cells: [number, number, number][];
  skipped: CondSkip[];
}
