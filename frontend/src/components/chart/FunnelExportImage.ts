import type { FunnelStep } from "./echarts/options/funnel";
import { stepOpacity } from "./echarts/options/funnel";
import {
  COLOR_FALLBACK, SERIES_PALETTE, resolveColor, resolveFontFamily, toHexColor,
} from "./echarts/palette";

/**
 * THE FUNNEL'S ONE-CHART IMAGE, built for export only (KI-258).
 *
 * The default trapezoid funnel on screen is HTML columns with one `<svg>` per band, which is what
 * lets its step names, values and shares stay real markup (and, when drillable, real buttons). A
 * PNG needs ONE image, so this rebuilds the same funnel from the same `funnelSteps`: the same band
 * geometry (each step's edge centred and scaled by its fraction of the largest), the same falling
 * opacity, and the same typography (`isNarrow` from the measured card).
 *
 * It is not inserted into the page. The chart registers a builder that the export menu calls when
 * it opens or downloads, and the returned markup is parsed into a detached `<svg>` for the
 * rasteriser — so the on-screen funnel's DOM and behaviour do not change.
 *
 * A detached image has no CSS around it: colours are resolved from the theme tokens into concrete
 * hexes (a `var()` would not resolve inside an SVG loaded into an `<img>`), and the card background
 * is drawn into the image so a dark-theme card exports dark rather than light text on white.
 */
export interface FunnelExportOptions {
  width?: number;
  height?: number;
  metricTitle?: string;
  isNarrow?: boolean;
  isShort?: boolean;
}

const DEFAULT_WIDTH = 640;
const DEFAULT_HEIGHT = 360;
/** Root `text-sm` in index.css. */
const ROOT_FONT_PX = 13;

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function round(n: number): string {
  return (Math.round(n * 100) / 100).toString();
}

/**
 * An honest approximation of a string's width, since an export at menu-open time has no layout to
 * measure against. Used only to size the first column and truncate long labels in narrow columns;
 * the band geometry and numbers are exact.
 */
function approxTextWidth(text: string, fontSize: number, bold = false): number {
  return text.length * fontSize * (bold ? 0.6 : 0.56);
}

function fitText(text: string, maxWidth: number, fontSize: number, bold = false): string {
  if (maxWidth <= 0) return "";
  if (approxTextWidth(text, fontSize, bold) <= maxWidth) return text;
  const ellipsis = "…";
  if (approxTextWidth(ellipsis, fontSize, bold) > maxWidth) return "";
  let out = text;
  while (out.length > 0 && approxTextWidth(out + ellipsis, fontSize, bold) > maxWidth) out = out.slice(0, -1);
  return out + ellipsis;
}

/** Markup for the export menu's `[data-chart-image] svg` contract: one wrapper, one `<svg>`. */
export function buildFunnelExportSvg(steps: FunnelStep[], opts: FunnelExportOptions = {}): string {
  if (steps.length === 0) return "";
  const width = Math.max(120, Math.round(opts.width && opts.width > 0 ? opts.width : DEFAULT_WIDTH));
  const height = Math.max(80, Math.round(opts.height && opts.height > 0 ? opts.height : DEFAULT_HEIGHT));
  const isNarrow = opts.isNarrow === true;
  const isShort = opts.isShort === true;

  const card = toHexColor(resolveColor("var(--card)", COLOR_FALLBACK.card));
  const ink = toHexColor(resolveColor("var(--foreground)", COLOR_FALLBACK.text));
  const muted = toHexColor(resolveColor("var(--muted-foreground)", COLOR_FALLBACK.axisLabel));
  const border = toHexColor(resolveColor("var(--border)", COLOR_FALLBACK.gridLine));
  const fontFamily = resolveFontFamily();
  const funnelColor = SERIES_PALETTE[0];

  // The same em multipliers FunnelChart's `font` table applies to its 13px root.
  const startBlockFont = ROOT_FONT_PX * 1.72;
  const nameFont = ROOT_FONT_PX;
  const startValueFont = isNarrow ? startBlockFont * 0.75 : startBlockFont;
  const startMetricFont = startBlockFont * (isNarrow ? 0.5 : 0.6875);
  const infoFont = ROOT_FONT_PX * (isNarrow ? 0.85 : 1.15);
  const pad = isNarrow || isShort ? 8 : 16;

  const namePad = nameFont * 0.5;
  const nameHeaderH = nameFont * 1.2 + 2 * namePad;
  const infoPad = infoFont * 0.5;
  const shareLineH = infoFont * 1.2;
  const valueLineH = infoFont * 1.2;
  const infoH = infoPad + shareLineH + infoFont + valueLineH;

  const innerW = Math.max(1, width - 2 * pad);
  const innerH = Math.max(1, height - 2 * pad);
  const bandTop = pad + nameHeaderH;
  const bandH = Math.max(2, innerH - nameHeaderH - infoH);
  const bandBottom = bandTop + bandH;

  const [first, ...rest] = steps;
  const firstValuePad = startBlockFont * 0.5;
  const firstW = Math.min(innerW * 0.65, Math.max(
    namePad * 2 + approxTextWidth(first.name, nameFont) + 1,
    firstValuePad + approxTextWidth(first.label, startValueFont, true) + 1,
    opts.metricTitle ? firstValuePad + approxTextWidth(opts.metricTitle, startMetricFont) + 1 : 0,
    Math.min(64, innerW * 0.25),
  ));
  const restW = rest.length > 0 ? Math.max(1, (innerW - firstW) / rest.length) : 0;
  const nameBaseline = pad + namePad + nameFont * 0.9;

  const parts: string[] = [];
  parts.push(`<div data-chart-image=""><svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" font-family="${escapeXml(fontFamily)}">`);
  parts.push(`<rect width="${width}" height="${height}" fill="${card}"/>`);

  // Column separators (`border-r` on every step column on screen).
  parts.push(`<line x1="${round(pad + firstW)}" y1="${round(pad)}" x2="${round(pad + firstW)}" y2="${round(pad + innerH)}" stroke="${border}" stroke-width="1"/>`);
  for (let i = 0; i < rest.length; i++) {
    const x = pad + firstW + (i + 1) * restW;
    parts.push(`<line x1="${round(x)}" y1="${round(pad)}" x2="${round(x)}" y2="${round(pad + innerH)}" stroke="${border}" stroke-width="1"/>`);
  }

  // First step: an info column — name at top, value and metric centred, no band.
  const firstRight = pad + firstW;
  parts.push(`<text x="${round(firstRight - namePad)}" y="${round(nameBaseline)}" text-anchor="end" font-size="${round(nameFont)}" fill="${muted}">${escapeXml(fitText(first.name, firstW - 2 * namePad, nameFont))}</text>`);
  const startValueLineH = startValueFont * 1.2;
  const startMetricLineH = startMetricFont * 1.2;
  const blockH = startValueLineH + (opts.metricTitle ? startMetricLineH : 0);
  const blockTop = bandTop + (bandH - blockH) / 2;
  const valueX = firstRight - firstValuePad;
  parts.push(`<text x="${round(valueX)}" y="${round(blockTop + startValueFont * 0.95)}" text-anchor="end" font-size="${round(startValueFont)}" font-weight="700" fill="${ink}">${escapeXml(fitText(first.label, firstW - firstValuePad, startValueFont, true))}</text>`);
  if (opts.metricTitle) {
    parts.push(`<text x="${round(valueX)}" y="${round(blockTop + startValueLineH + startMetricFont * 0.95)}" text-anchor="end" font-size="${round(startMetricFont)}" fill="${muted}">${escapeXml(fitText(opts.metricTitle, firstW - firstValuePad, startMetricFont))}</text>`);
  }

  // Each later step: header, the band arriving at it, then its share and value.
  const shareBaseline = bandBottom + infoPad + infoFont * 0.95;
  const stepValueBaseline = bandBottom + infoPad + shareLineH + infoFont + infoFont * 0.95;
  for (let i = 0; i < rest.length; i++) {
    const step = rest[i];
    const prev = steps[i];
    const x0 = pad + firstW + i * restW;
    const x1 = x0 + restW;
    const topFrom = bandTop + ((1 - prev.fraction) / 2) * bandH;
    const botFrom = bandTop + (1 - (1 - prev.fraction) / 2) * bandH;
    const topTo = bandTop + ((1 - step.fraction) / 2) * bandH;
    const botTo = bandTop + (1 - (1 - step.fraction) / 2) * bandH;
    const opacity = stepOpacity(i, rest.length);
    parts.push(`<text x="${round(x1 - namePad)}" y="${round(nameBaseline)}" text-anchor="end" font-size="${round(nameFont)}" fill="${muted}">${escapeXml(fitText(step.name, restW - 2 * namePad, nameFont))}</text>`);
    parts.push(`<path data-funnel-export-band="" d="M ${round(x0)},${round(topFrom)} L ${round(x1)},${round(topTo)} L ${round(x1)},${round(botTo)} L ${round(x0)},${round(botFrom)} Z" fill="${funnelColor}" opacity="${round(opacity)}"/>`);
    parts.push(`<text x="${round(x1 - infoPad)}" y="${round(shareBaseline)}" text-anchor="end" font-size="${round(infoFont)}" fill="${muted}">${escapeXml(fitText(step.share, restW - 2 * infoPad, infoFont))}</text>`);
    parts.push(`<text x="${round(x1 - infoPad)}" y="${round(stepValueBaseline)}" text-anchor="end" font-size="${round(infoFont)}" fill="${muted}">${escapeXml(fitText(step.label, restW - 2 * infoPad, infoFont))}</text>`);
  }

  parts.push("</svg></div>");
  return parts.join("");
}
