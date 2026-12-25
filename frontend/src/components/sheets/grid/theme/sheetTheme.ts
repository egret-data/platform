import { getDefaultTheme, type Theme } from "@glide-grid";
import type { ColumnType } from "../source/FakeWindowSource.js";
import { ZOOM_LEVELS } from "../../shell/zoom";
import { gridFontFamily } from "./gridFont";
import { textCanvas } from "./textCanvas";

export type SheetThemeMode = "light" | "dark";

export const SHEET_ROW_HEIGHT = 21;
export const SHEET_COLUMN_WIDTH = 100;
export const SHEET_HEADER_HEIGHT = 44;
export const SHEET_FONT_SIZE = "13px";
export const SHEET_CELL_HORIZONTAL_PADDING = 8;
/** Holds "2026-12-22 07:45:00" and the padding at every zoom. */
export const SHEET_MIN_TIMESTAMP_WIDTH = 170;
export const SHEET_ACCENT_COLOR = "#1a73e8";
export const SHEET_DARK_ACCENT_COLOR = "#8ab4f8";

export function columnLetter(col: number): string {
  const index = Math.floor(col);
  if (!Number.isFinite(index) || index < 0) return "";
  let n = index;
  let letters = "";
  do {
    letters = String.fromCharCode(65 + (n % 26)) + letters;
    n = Math.floor(n / 26) - 1;
  } while (n >= 0);
  return letters;
}

export function cellName(row: number, col: number): string {
  const safeRow = Number.isFinite(row) ? Math.max(0, Math.floor(row)) : 0;
  return `${columnLetter(col)}${safeRow + 1}`;
}

const LIGHT_PALETTE: Partial<Theme> = {
  accentColor: SHEET_ACCENT_COLOR,
  accentFg: "#ffffff",
  accentLight: "rgba(26, 115, 232, 0.12)",
  textDark: "#202124",
  textMedium: "#5f6368",
  textLight: "#80868b",
  textBubble: "#202124",
  textHeader: "#3c4043",
  textHeaderSelected: "#ffffff",
  bgIconHeader: "#5f6368",
  fgIconHeader: "#ffffff",
  bgCell: "#ffffff",
  bgCellMedium: "#f8f9fa",
  bgHeader: "#f8f9fa",
  bgHeaderHasFocus: "#e8f0fe",
  bgHeaderHovered: "#eef1f4",
  bgBubble: "#f1f3f4",
  bgBubbleSelected: "#ffffff",
  bgSearchResult: "#fef7e0",
  borderColor: "#dadce0",
  horizontalBorderColor: "#e0e3e7",
  headerBottomBorderColor: "#c4c7c5",
  drilldownBorder: "rgba(0, 0, 0, 0)",
  linkColor: "#1a73e8",
  cellHorizontalPadding: SHEET_CELL_HORIZONTAL_PADDING,
  cellVerticalPadding: 2,
  headerIconSize: 16,
  headerFontStyle: "600 13px",
  baseFontStyle: SHEET_FONT_SIZE,
  markerFontStyle: "12px",
  editorFontSize: SHEET_FONT_SIZE,
  lineHeight: 1.25,
  checkboxMaxSize: 16,
};

const DARK_PALETTE: Partial<Theme> = {
  accentColor: SHEET_DARK_ACCENT_COLOR,
  accentFg: "#0b1729",
  accentLight: "rgba(138, 180, 248, 0.18)",
  textDark: "#e8eaed",
  textMedium: "#bdc1c6",
  textLight: "#9aa0a6",
  textBubble: "#e8eaed",
  textHeader: "#e8eaed",
  textHeaderSelected: "#0b1729",
  bgIconHeader: "#bdc1c6",
  fgIconHeader: "#0b1729",
  bgCell: "#1f2023",
  bgCellMedium: "#25272b",
  bgHeader: "#282b30",
  bgHeaderHasFocus: "#2f4768",
  bgHeaderHovered: "#30343a",
  bgBubble: "#30343a",
  bgBubbleSelected: "#1f2023",
  bgSearchResult: "#3b3525",
  borderColor: "#3c4043",
  horizontalBorderColor: "#35373b",
  headerBottomBorderColor: "#4a4d52",
  drilldownBorder: "rgba(0, 0, 0, 0)",
  linkColor: "#8ab4f8",
  cellHorizontalPadding: SHEET_CELL_HORIZONTAL_PADDING,
  cellVerticalPadding: 2,
  headerIconSize: 16,
  headerFontStyle: "600 13px",
  baseFontStyle: SHEET_FONT_SIZE,
  markerFontStyle: "12px",
  editorFontSize: SHEET_FONT_SIZE,
  lineHeight: 1.25,
  checkboxMaxSize: 16,
};

/** The app's colours the grid takes over its own palette, so gridlines and chrome follow the theme tokens. */
export interface SheetTokens {
  border: string;
  header: string;
  cell: string;
  ink: string;
  inkMuted: string;
}

export function sheetTheme(mode: SheetThemeMode, tokens?: SheetTokens | null): Theme {
  const base = { ...getDefaultTheme(), ...(mode === "dark" ? DARK_PALETTE : LIGHT_PALETTE), fontFamily: gridFontFamily() };
  if (tokens === undefined || tokens === null) return base;
  return {
    ...base,
    borderColor: tokens.border,
    horizontalBorderColor: tokens.border,
    headerBottomBorderColor: tokens.border,
    bgHeader: tokens.header,
    bgCell: tokens.cell,
    bgCellMedium: tokens.header,
    textDark: tokens.ink,
    textHeader: tokens.ink,
    textMedium: tokens.inkMuted,
  };
}

export function effectiveColumnWidth(width: number, type: ColumnType): number {
  const base = Number.isFinite(width) && width > 0 ? width : SHEET_COLUMN_WIDTH;
  return type === "ts" ? Math.max(base, SHEET_MIN_TIMESTAMP_WIDTH) : base;
}

export function formatTimestampDisplay(value: string): string {
  return value.includes("T") ? value.replace("T", " ") : value;
}

export function fitTextWithTailEllipsis(
  text: string,
  maxWidth: number,
  measure: (text: string) => number
): string {
  if (text.length === 0) return text;
  if (maxWidth <= 0) return "";
  if (measure(text) <= maxWidth) return text;
  const ellipsis = "…";
  if (measure(ellipsis) > maxWidth) return "";
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    const candidate = `${text.slice(0, mid).trimEnd()}${ellipsis}`;
    if (measure(candidate) <= maxWidth) lo = mid;
    else hi = mid - 1;
  }
  return `${text.slice(0, lo).trimEnd()}${ellipsis}`;
}

/**
 * Width of a cell's text at a viewer's zoom (1 is 100 %), brought back to 100 %. Browsers round glyph widths at small
 * sizes, so text at 200 % can be some 7 % wider than twice its width at 100 %: measure in the size it is painted in.
 */
export function measureSheetText(text: string, zoom = 1): number {
  const context = textCanvas();
  if (context === null) return text.length * 7;
  // Set on each call: the font the grid paints in can change with the theme, and the two must be the same.
  context.font = `${scalePx(SHEET_FONT_SIZE, zoom)} ${gridFontFamily()}`;
  return context.measureText(text).width / zoom;
}

/** The width that holds a cell's text at every zoom, for fitting a column: its one width serves them all. */
export function measureSheetTextToFit(text: string): number {
  return Math.max(...ZOOM_LEVELS.map(percent => measureSheetText(text, percent / 100)));
}

export function fitCellText(
  text: string,
  columnWidth: number,
  measure: (text: string) => number = measureSheetText
): string {
  const maxWidth = Math.max(0, columnWidth - SHEET_CELL_HORIZONTAL_PADDING * 2);
  return fitTextWithTailEllipsis(text, maxWidth, measure);
}

/**
 * A row's or column's size on screen at a zoom, in whole pixels as the grid lays it out. Everything placed over the grid
 * (merged areas, the frozen line) adds these up: sums of unrounded sizes drift from the rows, a pixel every few rows.
 */
export function zoomedSize(px: number, zoom: number): number {
  return Math.round(px * zoom);
}

/** `px` sizes in a CSS font or size string, times `zoom` ("600 13px" at 2 is "600 26px"). */
export function scalePx(value: string, zoom: number): string {
  return value.replace(/(\d+(?:\.\d+)?)px/g, (_m, n: string) => `${Math.round(Number(n) * zoom * 10) / 10}px`);
}

/**
 * The theme at a viewer's zoom: the fonts, padding and icon sizes the grid draws with, scaled. Row heights, column
 * widths, the header and the gutter are scaled where they are handed to the grid.
 */
export function zoomTheme(theme: Theme, zoom: number): Theme {
  if (zoom === 1) return theme;
  return {
    ...theme,
    headerFontStyle: scalePx(theme.headerFontStyle, zoom),
    baseFontStyle: scalePx(theme.baseFontStyle, zoom),
    markerFontStyle: scalePx(theme.markerFontStyle, zoom),
    editorFontSize: scalePx(theme.editorFontSize, zoom),
    cellHorizontalPadding: Math.round(theme.cellHorizontalPadding * zoom),
    cellVerticalPadding: Math.round(theme.cellVerticalPadding * zoom),
    headerIconSize: Math.round(theme.headerIconSize * zoom),
    checkboxMaxSize: Math.round(theme.checkboxMaxSize * zoom),
  };
}
