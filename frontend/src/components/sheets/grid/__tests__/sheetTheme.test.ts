import { describe, expect, it } from "vitest";
import { resolveFontFamily } from "@/components/chart/echarts/palette";
import {
  cellName,
  columnLetter,
  effectiveColumnWidth,
  fitCellText,
  formatTimestampDisplay,
  SHEET_COLUMN_WIDTH,
  SHEET_HEADER_HEIGHT,
  SHEET_MIN_TIMESTAMP_WIDTH,
  SHEET_ROW_HEIGHT,
  sheetTheme,
} from "../theme/sheetTheme.js";

function relativeLuminance(hex: string): number {
  const value = hex.trim().replace(/^#/, "");
  const channels = [0, 2, 4].map(index => Number.parseInt(value.slice(index, index + 2), 16) / 255);
  const linear = channels.map(channel => (channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4));
  return 0.2126 * (linear[0] ?? 0) + 0.7152 * (linear[1] ?? 0) + 0.0722 * (linear[2] ?? 0);
}

function contrastRatio(a: string, b: string): number {
  const luminanceA = relativeLuminance(a);
  const luminanceB = relativeLuminance(b);
  const lighter = Math.max(luminanceA, luminanceB);
  const darker = Math.min(luminanceA, luminanceB);
  return (lighter + 0.05) / (darker + 0.05);
}

describe("sheet geometry and name box", () => {
  it("uses 21 px rows, 100 px columns and a 44 px header", () => {
    expect(SHEET_ROW_HEIGHT).toBe(21);
    expect(SHEET_COLUMN_WIDTH).toBe(100);
    expect(SHEET_HEADER_HEIGHT).toBe(44);
  });

  it("maps zero-based columns to A/B/C labels", () => {
    expect(columnLetter(0)).toBe("A");
    expect(columnLetter(1)).toBe("B");
    expect(columnLetter(11)).toBe("L");
    expect(columnLetter(26)).toBe("AA");
    expect(columnLetter(27)).toBe("AB");
  });

  it("formats the name box with 1-based rows and column letters", () => {
    expect(cellName(0, 0)).toBe("A1");
    expect(cellName(49_999_999, 0)).toBe("A50000000");
    expect(cellName(50_000_000, 11)).toBe("L50000001");
  });
});

describe("sheet theme", () => {
  it("uses 13 px in the app's font and distinct light/dark palettes with one accent colour each", () => {
    const light = sheetTheme("light");
    const dark = sheetTheme("dark");
    for (const theme of [light, dark]) {
      expect(theme.baseFontStyle).toBe("13px");
      expect(theme.editorFontSize).toBe("13px");
      expect(theme.fontFamily).toBe(resolveFontFamily());
      expect(theme.accentColor).toMatch(/^#[0-9a-f]{6}$/i);
      expect(theme.borderColor).toBeTruthy();
      expect(theme.bgHeader).toBeTruthy();
    }
    expect(light.bgCell).not.toBe(dark.bgCell);
    expect(light.textDark).not.toBe(dark.textDark);
    expect(light.bgHeader).not.toBe(dark.bgHeader);
  });

  it("keeps gridlines distinctly visible against the cell background in light and dark", () => {
    for (const mode of ["light", "dark"] as const) {
      const theme = sheetTheme(mode);
      expect(theme.borderColor.toLowerCase()).not.toBe(theme.bgCell.toLowerCase());
      expect(contrastRatio(theme.borderColor, theme.bgCell)).toBeGreaterThanOrEqual(1.25);
      const horizontalBorder = theme.horizontalBorderColor ?? theme.borderColor;
      expect(contrastRatio(horizontalBorder, theme.bgCell)).toBeGreaterThanOrEqual(1.2);
    }
  });
});

describe("cell text fitting", () => {
  it("formats timestamps with a space between date and time", () => {
    expect(formatTimestampDisplay("2024-01-01T00:00:00")).toBe("2024-01-01 00:00:00");
    expect(formatTimestampDisplay("2024-01-01 00:00:00")).toBe("2024-01-01 00:00:00");
    expect(formatTimestampDisplay("2024-01-01")).toBe("2024-01-01");
  });

  it("honours source widths and enforces a minimum width for timestamp columns", () => {
    expect(SHEET_MIN_TIMESTAMP_WIDTH).toBe(170);
    expect(effectiveColumnWidth(110, "ts")).toBe(170);
    expect(effectiveColumnWidth(180, "ts")).toBe(180);
    expect(effectiveColumnWidth(100, "d")).toBe(100);
    expect(effectiveColumnWidth(80, "n")).toBe(80);
    expect(effectiveColumnWidth(0, "s")).toBe(SHEET_COLUMN_WIDTH);
  });

  it("leaves short values intact and truncates the tail with an ellipsis when text does not fit", () => {
    const measure = (text: string) => text.length * 5;
    expect(fitCellText("N", 100, measure)).toBe("N");
    expect(fitCellText("comment 0", 100, measure)).toBe("comment 0");
    const fitted = fitCellText("2024-01-01T00:00:00", 100, measure);
    expect(fitted).not.toBe("2024-01-01T00:00:00");
    expect(fitted.startsWith("2024-01-01")).toBe(true);
    expect(fitted.endsWith("…")).toBe(true);
    expect(measure(fitted)).toBeLessThanOrEqual(100 - 8 * 2);
  });
});

describe("sheetTheme: app tokens", () => {
  it("takes gridline and header colours from the app tokens when given", async () => {
    const { sheetTheme } = await import("../theme/sheetTheme");
    const theme = sheetTheme("light", { border: "#112233", header: "#445566", cell: "#ffffff", ink: "#000000", inkMuted: "#777777" });
    expect(theme.borderColor).toBe("#112233");
    expect(theme.horizontalBorderColor).toBe("#112233");
    expect(theme.bgHeader).toBe("#445566");
    expect(theme.bgCell).toBe("#ffffff");
    expect(theme.textDark).toBe("#000000");
  });
});

describe("ticked checkbox contrast", () => {
  const lum = (hex: string) => {
    const [r, g, b] = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16) / 255).map(c => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
  };
  const ratio = (a: string, b: string) => {
    const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
    return (hi! + 0.05) / (lo! + 0.05);
  };
  it("the drawn tick box (textMedium) is at least 4.5:1 against the cell in light mode, and 3:1 in dark", () => {
    const light = sheetTheme("light");
    const dark = sheetTheme("dark");
    expect(ratio(light.textMedium, light.bgCell)).toBeGreaterThanOrEqual(4.5);
    expect(ratio(dark.textMedium, dark.bgCell)).toBeGreaterThanOrEqual(3);
  });
});
