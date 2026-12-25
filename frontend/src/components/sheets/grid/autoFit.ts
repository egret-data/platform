import type { ColumnType } from "@/api/generated/model";
import { resolveFontFamily } from "@/components/chart/echarts/palette";
import { SHEET_CELL_HORIZONTAL_PADDING } from "./theme/sheetTheme";

/** Narrowest and widest a fitted column gets: a header must stay readable, a long comment must not take the screen. */
export const FIT_MIN_WIDTH = 80;
export const FIT_MAX_WIDTH = 360;
/** Rows read to fit a column; enough to see the widest of a typical page without walking the table. */
export const FIT_SAMPLE_ROWS = 100;

/** What the header paints around its title: type icon, sort arrow, menu chevron and the gaps between them. */
const HEADER_CHROME = 8 + 18 + 14 + 16 + 8;
/** Slack so a value never sits flush against the next gridline. */
const CELL_SLACK = 4;

export interface FitInput {
  title: string;
  type: ColumnType;
  /** Text of the sampled cells, as painted. */
  samples: readonly string[];
  /** Width of a body-font string. */
  measure: (text: string) => number;
  /** Width of a header-font string; the body measure when absent. */
  measureHeader?: (text: string) => number;
}

/** The width that shows the header and the widest sampled value, within `[FIT_MIN_WIDTH, FIT_MAX_WIDTH]`. */
export function fitColumnWidth({ title, samples, measure, measureHeader }: FitInput): number {
  const header = (measureHeader ?? measure)(title) + HEADER_CHROME;
  let body = 0;
  for (const text of samples) body = Math.max(body, measure(text));
  const cells = body === 0 ? 0 : body + SHEET_CELL_HORIZONTAL_PADDING * 2 + CELL_SLACK;
  return Math.min(FIT_MAX_WIDTH, Math.max(FIT_MIN_WIDTH, Math.ceil(Math.max(header, cells))));
}

let headerContext: CanvasRenderingContext2D | null | undefined;

/** Width of a header title in the header font; a rough per-character width where there is no canvas (tests). */
export function measureHeaderText(text: string): number {
  if (headerContext === undefined) {
    headerContext = typeof document === "undefined" ? null : document.createElement("canvas").getContext("2d");
  }
  if (headerContext === null) return text.length * 7.5;
  // The header's own font, in the family the grid paints in.
  headerContext.font = `600 13px ${resolveFontFamily()}`;
  return headerContext.measureText(text).width;
}
