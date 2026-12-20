import { measureText, type TextMeasurer } from "@/components/chart/measure-text";
import type { EChartsSize } from "./EChartsRenderer";
import { TOOLTIP_WEIGHT } from "./base";
import { CHART_THEME, resolveFontFamily } from "./palette";

/** Truncation mark ECharts uses for short axis labels; kept identical so titles match. */
export const AXIS_TITLE_ELLIPSIS = "…";

export interface AxisTitleFit {
  /** The string drawn on the axis: the title, or its prefix plus an ellipsis. */
  name: string;
  /** The full title, preserved for the tooltip when `truncated`. */
  fullName: string;
  /** True when the axis title had to be shortened. */
  truncated: boolean;
}

export interface AxisTitleExtents {
  horizontal: number | undefined;
  vertical: number | undefined;
}

const titleFont = () => ({
  size: `${CHART_THEME.axisFontSize}px`,
  family: resolveFontFamily(),
  weight: CHART_THEME.axisWeight,
});

/**
 * The plot space available to an axis title, from the measured container and the builder's own
 * grid. Undefined when the size is unmeasured (absent or zero), so callers decline to truncate
 * rather than guess against a width nobody saw — the same rule the label fit keeps.
 */
export function axisTitleExtents(
  size: EChartsSize | undefined,
  grid: { left?: number; right?: number; top?: number; bottom?: number },
): AxisTitleExtents {
  if (size == null || size.width <= 0 || size.height <= 0) {
    return { horizontal: undefined, vertical: undefined };
  }
  const n = (v: number | undefined) => (typeof v === "number" && Number.isFinite(v) ? v : 0);
  return {
    horizontal: Math.max(0, size.width - n(grid.left) - n(grid.right)),
    vertical: Math.max(0, size.height - n(grid.top) - n(grid.bottom)),
  };
}

/**
 * Cuts `title` to `maxWidth` with an ellipsis, preserving the full name alongside it. Binary-searches
 * over CODE POINTS (`Array.from`) so a truncation never splits a surrogate pair such as an emoji.
 * Exactly-as-is when the title fits, or when no width is known (the jsdom measurer reports 0, and
 * an unmeasured card has no width at all) — a guessed cut is worse than a long title.
 */
export function fitAxisTitle(
  title: string | undefined,
  maxWidth: number | undefined,
  measurer: TextMeasurer = measureText,
): AxisTitleFit | undefined {
  if (title == null) return undefined;
  const asIs = (name: string): AxisTitleFit => ({ name, fullName: title, truncated: false });
  if (title === "" || maxWidth == null || !Number.isFinite(maxWidth) || maxWidth <= 0) return asIs(title);

  const font = titleFont();
  const widthOf = (text: string) => measurer(text, font).width;
  if (widthOf(title) <= maxWidth) return asIs(title);

  if (widthOf(AXIS_TITLE_ELLIPSIS) > maxWidth) {
    return { name: AXIS_TITLE_ELLIPSIS, fullName: title, truncated: true };
  }

  const chars = Array.from(title);
  let lo = 0;
  let hi = chars.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    const width = widthOf(chars.slice(0, mid).join("") + AXIS_TITLE_ELLIPSIS);
    if (width <= maxWidth) lo = mid;
    else hi = mid - 1;
  }
  const prefix = chars.slice(0, lo).join("").trimEnd();
  return { name: `${prefix}${AXIS_TITLE_ELLIPSIS}`, fullName: title, truncated: true };
}

/**
 * How much horizontal plot a rotated category axis loses to `containLabel` keeping its outermost
 * labels inside the card. Upright labels that fit (`fitsUpright`) overhang nothing; otherwise the
 * whole widest label is charged. This is the same sideways shrink `intervalThatFits` documents.
 */
export function categoryOverhangPx({
  rotate,
  widestLabel,
  fitsUpright = false,
  fontSize = CHART_THEME.axisFontSize,
}: {
  rotate: 0 | 45 | 90;
  widestLabel: number;
  fitsUpright?: boolean;
  fontSize?: number;
}): number {
  if (rotate === 45) return (widestLabel + fontSize) / Math.SQRT2;
  if (rotate === 90) return fontSize;
  return fitsUpright ? 0 : widestLabel;
}

const HTML_ESCAPES: Record<string, string> = {
  "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
};

function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (ch) => HTML_ESCAPES[ch] ?? ch);
}

/**
 * Tooltip rows naming the full title(s) that an axis had to shorten. Empty when nothing was cut,
 * so existing charts' tooltips stay byte-identical. Returned as HTML fragments prefixed with
 * `<br/>`, ready to append to an ECharts tooltip formatter's output.
 */
export function axisTitleTooltip(
  entries: { axis: "X" | "Y"; fit: AxisTitleFit | undefined }[],
): string {
  return entries
    .filter((e) => e.fit?.truncated)
    .map((e) => `<br/><div style="font-weight:${TOOLTIP_WEIGHT.name};white-space:normal;overflow-wrap:anywhere;max-width:260px">${e.axis} axis: ${escapeHtml(e.fit!.fullName)}</div>`)
    .join("");
}
