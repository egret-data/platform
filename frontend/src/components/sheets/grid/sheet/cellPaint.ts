import { onFontsLoaded, textCanvas } from "../theme/textCanvas";
import { zoomedSize } from "../theme/sheetTheme";
import type { BorderSide, CellRange, CellStyle } from "./types";

import { drawCommentMarker, MARKER_COLOR, type CommentMarks } from "../../collab/comments/commentMarkers";

/** The font a styled cell is drawn in, or null when the style adds nothing to the base font. */
export function cellFontStyle(style: Pick<CellStyle, "b" | "i">, base: string): string | null {
  if (!style.b && !style.i) return null;
  return `${style.i ? "italic " : ""}${style.b ? "bold " : ""}${base}`;
}

/** A comment's marker (S5 F4): in the cell's corner, or in the row header (`col < 0`) for a row comment. */
export function paintCommentMark(ctx: Parameters<typeof drawCommentMarker>[0], rect: { x: number; y: number; width: number; height: number }, row: number, col: number, marks: CommentMarks, zoom = 1): void {
  if (col < 0 ? marks.hasRow(row) : marks.has(row, col)) drawCommentMarker(ctx, rect, MARKER_COLOR, zoom);
}

const PAD = 8;

/** Underlines the text just drawn in a cell: the canvas text has no underline of its own. */
export function drawUnderline(
  ctx: Pick<CanvasRenderingContext2D, "measureText" | "beginPath" | "moveTo" | "lineTo" | "stroke" | "save" | "restore"> & { strokeStyle: unknown; lineWidth: number },
  rect: { x: number; y: number; width: number; height: number },
  text: string,
  align: "left" | "center" | "right",
  color: string,
  zoom = 1,
): void {
  if (text === "") return;
  const pad = PAD * zoom;
  const width = Math.min(ctx.measureText(text).width, Math.max(0, rect.width - 2 * pad));
  const x = align === "left" ? rect.x + pad : align === "right" ? rect.x + rect.width - pad - width : rect.x + (rect.width - width) / 2;
  const y = Math.round(rect.y + rect.height / 2 + 7 * zoom) + 0.5;
  ctx.save();
  ctx.strokeStyle = color;
  ctx.lineWidth = lineAt(1, zoom);
  ctx.beginPath();
  ctx.moveTo(x, y);
  ctx.lineTo(x + width, y);
  ctx.stroke();
  ctx.restore();
}

/** What a right click on `[col, row]` opens: the row marker (col < 0) a row menu, a cell its column's menu. */
export function contextTarget([col, row]: readonly [number, number]): { axis: "row" | "col"; index: number } {
  return col < 0 ? { axis: "row", index: row } : { axis: "col", index: col };
}

// ---- G7a: fonts, fills, borders, wrapping and overflow --------------------------------------------------------------
//
// Glide paints one cell at a time inside the cell's own clip, and draws the grid lines after the cells. What a cell's
// own box cannot hold (a border on the grid line, text that runs into the next cell, a merged area) is painted by
// `paintOverlay`, which the fork calls once every cell and the lines are down (`drawCell.afterGrid`, PATCHES.md).

/** The canvas calls the overlay makes; a `CanvasRenderingContext2D` fits, and so does a recorder in a test. */
export interface PaintCtx {
  fillStyle: unknown;
  strokeStyle: unknown;
  lineWidth: number;
  font: string;
  textAlign: CanvasTextAlign;
  textBaseline: CanvasTextBaseline;
  save(): void;
  restore(): void;
  beginPath(): void;
  rect(x: number, y: number, w: number, h: number): void;
  clip(): void;
  fillRect(x: number, y: number, w: number, h: number): void;
  fillText(text: string, x: number, y: number): void;
  measureText(text: string): { width: number; actualBoundingBoxAscent?: number; actualBoundingBoxDescent?: number };
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  stroke(): void;
  setLineDash(segments: number[]): void;
}

/** What the painter reads from the sheet: styles, text, sizes and merges. */
export interface PaintGrid {
  rows: number;
  cols: number;
  style(row: number, col: number): CellStyle;
  display(row: number, col: number): string;
  /** The cell holds text: numbers, dates and errors never run into their neighbours. */
  isText(row: number, col: number): boolean;
  /** The cell holds a number, a date or a time: a part of it would read as another value. */
  isNumber(row: number, col: number): boolean;
  width(col: number): number;
  height(row: number): number;
  mergeAt(row: number, col: number): CellRange | undefined;
  /** The viewer's zoom (1 is 100 %): `width` and `height` are already zoomed, and padding, lines and fonts are scaled to match. */
  zoom?: number;
}

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** A cell the grid drew in this pass, and the box it drew it in. */
export interface Painted {
  row: number;
  col: number;
  rect: Rect;
}

export interface OverlayOptions {
  /** The cell background, for a merged area that covers the grid lines inside it. */
  bg?: string;
  text?: string;
  /** Painted over a merged area that is inside the selection. */
  tint?: (merge: CellRange) => string | undefined;
  baseFontPx?: number;
  fontFamily?: string;
  /** The viewer's zoom: fonts are drawn this many times larger. */
  zoom?: number;
}

/** A line `px` wide at 100 %, at a zoom: whole pixels, never under one. */
const lineAt = (px: number, zoom: number) => Math.max(1, Math.round(px * zoom));

/** The width of `text` in the font of `style`. */
export type Measure = (text: string, style: CellStyle) => number;

const FONT_STACKS: Record<string, string> = {
  Arial: 'Arial, "Helvetica Neue", Helvetica, sans-serif',
  Calibri: 'Calibri, Carlito, "Segoe UI", sans-serif',
  "Courier New": '"Courier New", Courier, monospace',
  Georgia: 'Georgia, "Times New Roman", serif',
  "Roboto Mono": '"Roboto Mono", ui-monospace, Menlo, monospace',
  "Times New Roman": '"Times New Roman", Times, serif',
  Verdana: "Verdana, Geneva, sans-serif",
};

/** Points (the size a person picks) to canvas pixels. */
export const pointsToPx = (pt: number): number => Math.round((pt * 96) / 72);

/** The CSS font stack of a style's font family, or null for the grid's own font (the theme's, which is the app's). */
export function fontStack(font: string | null | undefined): string | null {
  // Own keys only: `__proto__` and `constructor` are on the object too, and must not pass as a font.
  return font != null && Object.hasOwn(FONT_STACKS, font) ? FONT_STACKS[font]! : null;
}

const DARK_INK = "#202124";

function parseHex(color: string): [number, number, number] | null {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(color);
  if (m === null) return null;
  const h = m[1]!.length === 3 ? [...m[1]!].map(c => c + c).join("") : m[1]!;
  return [0, 2, 4].map(i => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
}

/** WCAG relative luminance of a hex colour, or null when it is not one. */
function luminance(color: string): number | null {
  const rgb = parseHex(color);
  if (rgb === null) return null;
  const [r, g, b] = rgb.map(v => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** The WCAG contrast ratio (1 to 21) of two hex colours; 1 when either is not a hex colour. */
export function contrastRatio(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  if (la === null || lb === null) return 1;
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/**
 * The text colour of a cell that has a fill but no colour of its own: dark ink on a light fill, the theme's light text
 * (white when the theme's own text is dark) on a dark one, whichever reads better; pure black or white on a mid tone. Null when the fill is not a hex colour.
 */
export function textOnFill(fill: string, themeText: string | undefined): string | null {
  if (luminance(fill) === null) return null;
  const themeLum = themeText === undefined ? null : luminance(themeText);
  const light = themeText !== undefined && themeLum !== null && themeLum > 0.5 ? themeText : "#ffffff";
  const best = contrastRatio(DARK_INK, fill) >= contrastRatio(light, fill) ? DARK_INK : light;
  if (contrastRatio(best, fill) >= 4.5) return best;
  // A mid-tone fill neither ink reaches 4.5:1 on: pure black or white does (black on any mid grey).
  return contrastRatio("#000000", fill) >= contrastRatio("#ffffff", fill) ? "#000000" : "#ffffff";
}

/** The colour a cell's text is painted in: its own, else the one that reads on its fill, else the theme's. */
function inkOf(style: CellStyle, opts: OverlayOptions): string {
  if (style.color != null) return style.color;
  return (style.fill != null ? textOnFill(style.fill, opts.text) : null) ?? opts.text ?? DARK_INK;
}

const WIDTHS = { thin: 1, medium: 2, thick: 3, dashed: 1, dotted: 1, double: 3 } as const;

/** The theme keys one cell's style changes: fill, text colour, font size, family, bold and italic. */
export function cellTheme(style: CellStyle, base: { baseFontStyle: string; fontFamily: string; textDark?: string }, error: boolean, zoom = 1): Record<string, string> {
  const out: Record<string, string> = {};
  if (style.fill != null) out.bgCell = style.fill;
  if (style.color != null) out.textDark = style.color;
  else if (error) out.textDark = "#d93025";
  else if (style.fill != null) {
    const ink = textOnFill(style.fill, base.textDark);
    if (ink !== null) out.textDark = ink;
  }
  // The base style is already zoomed (`zoomTheme`); a cell's own size is scaled here.
  const size = style.size == null ? base.baseFontStyle : `${pointsToPx(style.size) * zoom}px`;
  const font = cellFontStyle(style, size) ?? (style.size == null ? null : size);
  if (font !== null) out.baseFontStyle = font;
  const stack = fontStack(style.font);
  if (stack !== null) out.fontFamily = stack;
  return out;
}

function fontPx(style: CellStyle, opts: OverlayOptions): number {
  return (style.size == null ? (opts.baseFontPx ?? 13) : pointsToPx(style.size)) * (opts.zoom ?? 1);
}

function fontOf(style: CellStyle, opts: OverlayOptions): string {
  const family = fontStack(style.font) ?? opts.fontFamily ?? "sans-serif";
  return `${style.i ? "italic " : ""}${style.b ? "bold " : ""}${fontPx(style, opts)}px ${family}`;
}

/** A line's height at a zoom: rounded at 100 % and then scaled, so text keeps its place in the row at every zoom. */
const lineHeight = (px: number, zoom: number) => Math.round((px / zoom) * 1.25) * zoom;

/**
 * How far below a line's middle to draw so that its capitals and digits are centred on it: the canvas "middle" baseline
 * is the middle of the em box, which sits lower than theirs. Glide shifts its own text (the row numbers) the same way.
 */
function middleShift(ctx: PaintCtx): number {
  const m = ctx.measureText("H");
  return ((m.actualBoundingBoxAscent ?? 0) - (m.actualBoundingBoxDescent ?? 0)) / 2;
}

/** The edge between a cell and its neighbour on one side: the top or left cell's side wins, the other's is the fallback. */
function resolveEdge(grid: PaintGrid, row: number, col: number, side: "top" | "right" | "bottom" | "left"): BorderSide | null {
  const own = (r: number, c: number, s: typeof side) => (r < 0 || c < 0 || r >= grid.rows || c >= grid.cols ? null : (grid.style(r, c).borders?.[s] ?? null));
  switch (side) {
    case "right":
      return own(row, col, "right") ?? own(row, col + 1, "left");
    case "bottom":
      return own(row, col, "bottom") ?? own(row + 1, col, "top");
    case "left":
      return col === 0 ? own(row, col, "left") : null;
    case "top":
      return row === 0 ? own(row, col, "top") : null;
  }
}

function strokeEdge(ctx: PaintCtx, side: BorderSide, x1: number, y1: number, x2: number, y2: number, vertical: boolean, zoom: number): void {
  const width = lineAt(WIDTHS[side.style], zoom);
  const one = lineAt(1, zoom);
  const lines = side.style === "double" ? [-one, one] : [0];
  ctx.strokeStyle = side.color;
  ctx.lineWidth = side.style === "double" ? one : width;
  ctx.setLineDash(side.style === "dashed" ? [4 * one, 3 * one] : side.style === "dotted" ? [one, 2 * one] : []);
  for (const shift of lines) {
    // A 1 px or 3 px line sits on the middle of a pixel, a 2 px line on the pixel boundary.
    const nudge = ((side.style === "double" ? one : width) % 2 === 1 ? 0.5 : 0) + shift;
    ctx.beginPath();
    if (vertical) {
      ctx.moveTo(x1 + nudge, y1);
      ctx.lineTo(x2 + nudge, y2);
    } else {
      ctx.moveTo(x1, y1 + nudge);
      ctx.lineTo(x2, y2 + nudge);
    }
    ctx.stroke();
  }
  ctx.setLineDash([]);
}

/** Splits text into lines no wider than `avail`: at spaces, and inside a word only when the word alone is too wide. */
export function wrapLines(text: string, avail: number, measure: (text: string) => number): string[] {
  const lines: string[] = [];
  for (const paragraph of text.split("\n")) {
    let line = "";
    for (const word of paragraph.split(" ")) {
      const next = line === "" ? word : `${line} ${word}`;
      if (measure(next) <= avail || line === "") {
        line = next;
        continue;
      }
      if (line !== "") lines.push(line);
      line = word;
      while (measure(line) > avail && line.length > 1) {
        let cut = line.length - 1;
        while (cut > 1 && measure(line.slice(0, cut)) > avail) cut -= 1;
        lines.push(line.slice(0, cut));
        line = line.slice(cut);
      }
    }
    lines.push(line);
  }
  return lines;
}

/** What stands for a number its cell has no room for, as in Excel and Google Sheets. */
const TOO_NARROW = "###";

/**
 * Whether a number of `width` would lose a digit in a cell of `room` pixels: it may run into the padding on one side, which also
 * takes in what is rounded at a zoom.
 */
const isCut = (width: number, room: number, zoom: number) => width > room - PAD * zoom - 1;

/** A number as the server writes it without a format: digits, a point and an exponent (after a pivot group's mark), nothing else. */
const BARE_NUMBER = /^([▸▾] )?(-?)(\d+)\.(\d+)(e[+-]?\d+)?$/i;

/** `whole.frac` rounded half away from zero to `places` decimals, without the zeros that leaves at the end. */
function rounded(whole: string, frac: string, places: number): string {
  const digits = (BigInt(whole + frac.slice(0, places)) + (frac[places]! >= "5" ? 1n : 0n)).toString().padStart(places + 1, "0");
  const point = digits.length - places;
  const rest = digits.slice(point).replace(/0+$/, "");
  return rest === "" ? digits.slice(0, point) : `${digits.slice(0, point)}.${rest}`;
}

/**
 * What a number shows in `room` pixels: all of it, or, when it has no format, as many decimals as fit (rounded), as in Excel and
 * Google Sheets; null when not even its whole part fits, or only zeros of it do. A format says how many decimals there are, so those stay.
 */
function fitNumber(text: string, format: string | null, room: number, zoom: number, measure: (text: string) => number): string | null {
  if (!isCut(measure(text), room, zoom)) return text;
  const m = format === null || /^general$/i.test(format) ? BARE_NUMBER.exec(text) : null;
  if (m === null) return null;
  const [, mark = "", sign = "", whole = "", frac = "", exponent = ""] = m;
  const at = (places: number) => {
    const n = rounded(whole, frac, places);
    return `${mark}${n === "0" ? "" : sign}${n}${exponent}`;
  };
  // Between the paddings: a number that is shortened anyway need not run into one.
  const free = room - 2 * PAD * zoom;
  const fits = (places: number) => measure(at(places)) <= free;
  // Guessed from the width of a digit and then corrected: every text measured is one more in the width cache, on every frame.
  const left = free - measure(`${mark}${sign}${whole}.${exponent}`);
  let places = Math.max(0, Math.min(frac.length - 1, Math.floor(left / Math.max(1, measure("0")))));
  while (places < frac.length - 1 && fits(places + 1)) places += 1;
  while (places > 0 && !fits(places)) places -= 1;
  const shown = at(places);
  // A number that is not 0 must not read as one.
  if (!/[1-9]/.test(shown) && /[1-9]/.test(whole + frac)) return null;
  return places > 0 || !isCut(measure(shown), room, zoom) ? shown : null;
}

/** How a cell's text is laid out when Glide's own one-line paint is not enough. */
export interface TextPlan {
  lines: string[];
  /** The first and last column the text is drawn over (more than the cell's own when it runs into empty neighbours). */
  from: number;
  to: number;
  align: "left" | "center" | "right";
  v: "top" | "middle" | "bottom";
}

/** The plan for a cell outside any merge: every non-empty one, so an unset `v` lands at the bottom whatever else the cell has; null for an empty cell. */
export function textPlan(grid: PaintGrid, row: number, col: number, measure: Measure): TextPlan | null {
  if (grid.mergeAt(row, col) !== undefined) return null;
  const text = grid.display(row, col);
  if (text === "") return null;
  const style = grid.style(row, col);
  const wrap = style.wrap ?? "overflow";
  const isText = grid.isText(row, col);
  const align = style.h ?? (isText ? "left" : "right");
  const v = style.v ?? null; // unset is bottom, as in Excel and Google Sheets (Glide's own paint would centre it)
  const avail = grid.width(col) - 2 * PAD * (grid.zoom ?? 1);
  const width = (t: string) => measure(t, style);
  if (grid.isNumber(row, col)) {
    const shown = fitNumber(text, style.num_fmt, grid.width(col), grid.zoom ?? 1, width);
    if (shown !== text) return { lines: [shown ?? TOO_NARROW], from: col, to: col, align, v: v ?? "bottom" };
  }
  if (wrap === "wrap") return { lines: wrapLines(text, avail, width), from: col, to: col, align, v: v ?? "bottom" };
  const one = text.replace(/\n/g, " ");
  let from = col;
  let to = col;
  if (wrap === "overflow" && isText && align !== "center" && width(one) > avail) {
    const need = width(one);
    let have = avail;
    const free = (c: number) => c >= 0 && c < grid.cols && grid.display(row, c) === "" && grid.mergeAt(row, c) === undefined;
    if (align === "left") {
      while (have < need && free(to + 1)) {
        to += 1;
        have += grid.width(to);
      }
    } else {
      while (have < need && free(from - 1)) {
        from -= 1;
        have += grid.width(from);
      }
    }
  }
  return { lines: [one], from, to, align, v: v ?? "bottom" };
}

function paintLines(ctx: PaintCtx, lines: string[], area: Rect, style: CellStyle, align: TextPlan["align"], v: TextPlan["v"], opts: OverlayOptions, clip: Rect): void {
  const z = opts.zoom ?? 1;
  const lh = lineHeight(fontPx(style, opts), z);
  const color = inkOf(style, opts);
  ctx.save();
  ctx.beginPath();
  ctx.rect(clip.x, clip.y, clip.width, clip.height);
  ctx.clip();
  ctx.font = fontOf(style, opts);
  ctx.fillStyle = color;
  ctx.textAlign = align;
  ctx.textBaseline = "middle";
  const block = lines.length * lh;
  const shift = middleShift(ctx);
  const top = v === "top" ? area.y + 3 * z : v === "middle" ? area.y + (area.height - block) / 2 : area.y + area.height - 3 * z - block;
  const x = align === "left" ? area.x + PAD * z : align === "right" ? area.x + area.width - PAD * z : area.x + area.width / 2;
  lines.forEach((line, i) => {
    const cy = top + i * lh + lh / 2;
    ctx.fillText(line, x, cy + shift);
    if (style.strike || style.u) paintDecorations(ctx, line, x, cy, align, style, color, z);
  });
  ctx.restore();
}

function paintDecorations(ctx: PaintCtx, line: string, x: number, cy: number, align: TextPlan["align"], style: CellStyle, color: string, zoom: number): void {
  const width = ctx.measureText(line).width;
  const left = align === "left" ? x : align === "right" ? x - width : x - width / 2;
  ctx.strokeStyle = color;
  ctx.lineWidth = lineAt(1, zoom);
  ctx.setLineDash([]);
  const draw = (y: number) => {
    ctx.beginPath();
    ctx.moveTo(left, y);
    ctx.lineTo(left + width, y);
    ctx.stroke();
  };
  if (style.strike) draw(Math.round(cy) + 0.5);
  if (style.u) draw(Math.round(cy + 7 * zoom) + 0.5);
}

const sum = (from: number, to: number, size: (i: number) => number) => {
  let total = 0;
  for (let i = from; i <= to; i++) total += size(i);
  return total;
};

/** Most pixels of a merged area measured on one side of the window: far beyond any screen, and the paint is clipped to it. */
const NEAR_PX = 16_384;

/** `sum`, stopped once it passes `NEAR_PX` (the rest lies outside any window the area is painted in). */
function sumNear(from: number, to: number, size: (i: number) => number): number {
  let total = 0;
  for (let i = from; i <= to && total < NEAR_PX; i++) total += size(i);
  return total;
}

function paintEdges(ctx: PaintCtx, grid: PaintGrid, { row, col, rect }: Painted): void {
  const merge = grid.mergeAt(row, col);
  const inside = (r: number, c: number) => merge !== undefined && r >= merge.r0 && r <= merge.r1 && c >= merge.c0 && c <= merge.c1;
  const right = inside(row, col + 1) ? null : resolveEdge(grid, row, col, "right");
  const bottom = inside(row + 1, col) ? null : resolveEdge(grid, row, col, "bottom");
  const left = inside(row, col - 1) ? null : resolveEdge(grid, row, col, "left");
  const top = inside(row - 1, col) ? null : resolveEdge(grid, row, col, "top");
  const { x, y, width, height } = rect;
  const z = grid.zoom ?? 1;
  if (right !== null) strokeEdge(ctx, right, x + width, y, x + width, y + height, true, z);
  if (bottom !== null) strokeEdge(ctx, bottom, x, y + height, x + width, y + height, false, z);
  if (left !== null) strokeEdge(ctx, left, x, y, x, y + height, true, z);
  if (top !== null) strokeEdge(ctx, top, x, y, x + width, y, false, z);
}

/**
 * Everything a cell's box cannot hold, painted after the grid lines: merged areas, text with a plan (wrap, vertical
 * alignment, overflow), strike and underline of planned text, and borders. `cells` are the cells the grid just drew.
 */
export function paintOverlay(ctx: PaintCtx, grid: PaintGrid, cells: readonly Painted[], measure: Measure, given: OverlayOptions = {}): void {
  const opts = grid.zoom === undefined ? given : { ...given, zoom: grid.zoom };
  const merges = new Map<string, { merge: CellRange; first: Painted; clip: Rect }>();
  ctx.save();
  for (const cell of cells) {
    const merge = grid.mergeAt(cell.row, cell.col);
    if (merge !== undefined) {
      const key = `${merge.r0}:${merge.c0}`;
      const seen = merges.get(key);
      const { x, y, width, height } = cell.rect;
      if (seen === undefined) merges.set(key, { merge, first: cell, clip: { x, y, width, height } });
      else {
        const x0 = Math.min(seen.clip.x, x);
        const y0 = Math.min(seen.clip.y, y);
        seen.clip = { x: x0, y: y0, width: Math.max(seen.clip.x + seen.clip.width, x + width) - x0, height: Math.max(seen.clip.y + seen.clip.height, y + height) - y0 };
      }
      continue;
    }
    const plan = textPlan(grid, cell.row, cell.col, measure);
    const style = grid.style(cell.row, cell.col);
    if (plan !== null) {
      const left = cell.rect.x - sum(plan.from, cell.col - 1, grid.width);
      const area = { x: left, y: cell.rect.y, width: sum(plan.from, plan.to, grid.width), height: cell.rect.height };
      const clip = { x: left + 1, y: cell.rect.y + 1, width: area.width - 1, height: area.height - 1 };
      paintLines(ctx, plan.lines, area, style, plan.align, plan.v, opts, clip);
    }
  }
  for (const { merge, first, clip } of merges.values()) paintMerge(ctx, grid, merge, first, clip, measure, opts);
  for (const cell of cells) paintEdges(ctx, grid, cell);
  ctx.restore();
}

function paintMerge(ctx: PaintCtx, grid: PaintGrid, merge: CellRange, first: Painted, clip: Rect, measure: Measure, opts: OverlayOptions): void {
  const style = grid.style(merge.r0, merge.c0);
  // A merge can span a million rows: only the part near the window is measured (the paint is clipped to it anyway), so a
  // frame costs a bounded number of `size()` calls however large the merge or far the scroll.
  const left = sumNear(merge.c0, first.col - 1, grid.width);
  const top = sumNear(merge.r0, first.row - 1, grid.height);
  const area: Rect = {
    x: first.rect.x - left,
    y: first.rect.y - top,
    width: left + sumNear(first.col, merge.c1, grid.width),
    height: top + sumNear(first.row, merge.r1, grid.height),
  };
  ctx.save();
  ctx.beginPath();
  ctx.rect(clip.x, clip.y, clip.width, clip.height);
  ctx.clip();
  // One pixel in from the top and left: those are the lines of the area's own border, the ones inside are covered.
  ctx.fillStyle = style.fill ?? opts.bg ?? "#ffffff";
  ctx.fillRect(area.x + 1, area.y + 1, area.width - 1, area.height - 1);
  const tint = opts.tint?.(merge);
  if (tint !== undefined) {
    ctx.fillStyle = tint;
    ctx.fillRect(area.x + 1, area.y + 1, area.width - 1, area.height - 1);
  }
  ctx.restore();
  const text = grid.display(merge.r0, merge.c0);
  if (text === "") return;
  const isText = grid.isText(merge.r0, merge.c0);
  const align = style.h ?? (isText ? "left" : "right");
  const avail = area.width - 2 * PAD * (grid.zoom ?? 1);
  const width = (t: string) => measure(t, style);
  const shown = grid.isNumber(merge.r0, merge.c0) ? fitNumber(text, style.num_fmt, area.width, grid.zoom ?? 1, width) : text;
  const lines = shown !== text ? [shown ?? TOO_NARROW] : style.wrap === "wrap" ? wrapLines(text, avail, width) : [text.replace(/\n/g, " ")];
  paintLines(ctx, lines, area, style, align, style.v ?? "bottom", opts, { x: Math.max(clip.x, area.x + 1), y: Math.max(clip.y, area.y + 1), width: Math.min(clip.width, area.width), height: Math.min(clip.height, area.height) });
}

/** The painter's view of a sheet tab's source. */
export function gridOf(source: {
  rowCount(): number;
  colCount(): number;
  style(row: number, col: number): CellStyle;
  display(row: number, col: number): string;
  peek(row: number, col: number): { t: string } | undefined;
  size(axis: "row" | "col", index: number): number;
  mergeAt(row: number, col: number): CellRange | undefined;
}, zoom = 1): PaintGrid {
  return {
    zoom,
    get rows() {
      return source.rowCount();
    },
    get cols() {
      return source.colCount();
    },
    style: (r, c) => source.style(r, c),
    display: (r, c) => source.display(r, c),
    isText: (r, c) => source.peek(r, c)?.t === "s",
    isNumber: (r, c) => ["n", "d", "ts"].includes(source.peek(r, c)?.t ?? ""),
    width: c => zoomedSize(source.size("col", c), zoom),
    height: r => zoomedSize(source.size("row", r), zoom),
    mergeAt: (r, c) => source.mergeAt(r, c),
  };
}

/** Most widths one measure holds: a viewport of wrapped text is some thousands, so this is many screens and a bounded few MB. */
const MEASURE_CACHE_LIMIT = 20000;

const NO_FONTS = {};
const caches = new WeakMap<object, Map<string, number>>();

/**
 * One width cache per font source with one listener for loaded fonts, however many measures are made: a measure is made per
 * grid mount, and a listener per measure would stay on `document.fonts` (holding its widths) after the tab is closed.
 * The key carries the font, so measures of different fonts share the map without mixing.
 */
function widthCache(fonts: EventTarget | undefined): Map<string, number> {
  const owner = fonts ?? NO_FONTS;
  let cache = caches.get(owner);
  if (cache === undefined) {
    const made = new Map<string, number>();
    cache = made;
    caches.set(owner, made);
    if (fonts !== undefined) onFontsLoaded(fonts, () => made.clear());
  }
  return cache;
}

/**
 * Measures text on one shared canvas in the style's font; without a canvas (a test) it scales the default measure by size.
 * A width depends only on text and font, and wrapping asks for the same text again every frame, so widths are kept per
 * font (bounded, and forgotten when fonts finish loading, as a width measured in the fallback font is wrong after).
 */
export function canvasMeasure(opts: {
  baseFontPx: number;
  /** The viewer's zoom: widths are of text this many times larger. */
  zoom?: number;
  fontFamily: string;
  fallback: (text: string) => number;
  /** A canvas to measure on, for a test. */
  ctx?: CanvasRenderingContext2D;
  limit?: number;
  /** Whose loads are listened to: `document.fonts` unless a test passes its own. */
  fonts?: EventTarget;
}): Measure {
  const limit = opts.limit ?? MEASURE_CACHE_LIMIT;
  const fonts = opts.fonts ?? (typeof document === "undefined" ? undefined : (document.fonts as EventTarget | undefined));
  const cache = widthCache(fonts);
  return (text, style) => {
    const ctx = opts.ctx ?? textCanvas();
    if (ctx === null) return (opts.fallback(text) * fontPx(style, opts)) / opts.baseFontPx;
    const font = fontOf(style, opts);
    const key = `${font}\n${text}`;
    const hit = cache.get(key);
    if (hit !== undefined) return hit;
    ctx.font = font;
    const width = ctx.measureText(text).width;
    if (cache.size >= limit) cache.clear();
    cache.set(key, width);
    return width;
  };
}

/** The width at 100 % that holds a text of a style at each of `zooms`: glyph widths are rounded, so some zooms need a little more. */
export function measureToFit(zooms: readonly number[], opts: Omit<Parameters<typeof canvasMeasure>[0], "zoom">): Measure {
  const measures = zooms.map(zoom => ({ zoom, of: canvasMeasure({ ...opts, zoom }) }));
  return (text, style) => Math.max(...measures.map(m => m.of(text, style) / m.zoom));
}
