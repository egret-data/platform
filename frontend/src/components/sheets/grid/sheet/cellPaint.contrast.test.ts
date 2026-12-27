import { describe, expect, it } from "vitest";
import { cellTheme, contrastRatio, paintOverlay, textOnFill, type PaintCtx, type PaintGrid } from "./cellPaint";
import type { CellStyle } from "./types";

const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
const DARK_THEME = "#e8eaed";
const LIGHT_THEME = "#202124";
const FILLS = ["#ffffff", "#e0e0e0", "#fff59d", "#c8e6c9", "#ffeb3b", "#9e9e9e", "#808080", "#757575", "#1f3a68", "#c62828", "#000000", "#0f0"];

describe("textOnFill", () => {
  it("reads dark on light fills and the theme's light text on dark fills, in the dark theme", () => {
    expect(textOnFill("#e0e0e0", DARK_THEME)).toBe("#202124");
    expect(textOnFill("#ffffff", DARK_THEME)).toBe("#202124");
    expect(textOnFill("#fff59d", DARK_THEME)).toBe("#202124");
    expect(textOnFill("#1f3a68", DARK_THEME)).toBe(DARK_THEME);
    expect(textOnFill("#000000", DARK_THEME)).toBe(DARK_THEME);
  });

  it("reads white, not the theme's dark text, on a dark fill in the light theme", () => {
    expect(textOnFill("#1f3a68", LIGHT_THEME)).toBe("#ffffff");
    expect(textOnFill("#e0e0e0", LIGHT_THEME)).toBe("#202124");
  });

  it("reaches 4.5:1 on every fill in both themes", () => {
    for (const theme of [DARK_THEME, LIGHT_THEME]) {
      for (const fill of FILLS) expect(contrastRatio(textOnFill(fill, theme)!, fill), `${fill} on ${theme}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("knows the WCAG ratio of black on white", () => {
    expect(contrastRatio("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(contrastRatio("#fff", "#000")).toBeCloseTo(21, 5);
    // A mid tone (c = 0.4) sits on the curve's gamma branch: the published ratio of #666666 on white is 5.74.
    expect(contrastRatio("#666666", "#ffffff")).toBeCloseTo(5.74, 2);
  });

  it("leaves a fill it cannot read to the theme", () => {
    expect(textOnFill("red", DARK_THEME)).toBeNull();
    expect(textOnFill("#12", DARK_THEME)).toBeNull();
  });
});

describe("cellTheme text colour on a fill", () => {
  const base = { baseFontStyle: "13px", fontFamily: "Inter", textDark: DARK_THEME };

  it("picks dark text for a light fill without a colour, in the dark theme", () => {
    expect(cellTheme({ ...PLAIN, fill: "#e0e0e0" }, base, false).textDark).toBe("#202124");
  });

  it("an explicit colour always wins", () => {
    expect(cellTheme({ ...PLAIN, fill: "#e0e0e0", color: "#ff0000" }, base, false).textDark).toBe("#ff0000");
    expect(cellTheme({ ...PLAIN, fill: "#000000", color: "#202124" }, base, false).textDark).toBe("#202124");
  });

  it("leaves the theme's text alone when there is no fill", () => {
    expect(cellTheme(PLAIN, base, false).textDark).toBeUndefined();
  });

  it("an error keeps its red", () => {
    expect(cellTheme({ ...PLAIN, fill: "#e0e0e0" }, base, true).textDark).toBe("#d93025");
  });
});

describe("overlay text colour on a fill", () => {
  function inkOf(style: Partial<CellStyle>, themeText: string): string[] {
    const inks: string[] = [];
    const ctx = {
      fillStyle: "",
      strokeStyle: "",
      lineWidth: 1,
      font: "",
      textAlign: "left",
      textBaseline: "middle",
      save: () => undefined,
      restore: () => undefined,
      beginPath: () => undefined,
      rect: () => undefined,
      clip: () => undefined,
      fillRect: () => undefined,
      fillText: () => inks.push(String(ctx.fillStyle)),
      measureText: (t: string) => ({ width: t.length * 7 }),
      moveTo: () => undefined,
      lineTo: () => undefined,
      stroke: () => undefined,
      setLineDash: () => undefined,
    };
    const merge = { r0: 0, c0: 0, r1: 1, c1: 1 };
    const g: PaintGrid = {
      rows: 4,
      cols: 4,
      style: () => ({ ...PLAIN, ...style }),
      display: (r, c) => (r === 0 && c === 0 ? "banner" : ""),
      isText: () => true,
      isNumber: () => false,
      width: () => 80,
      height: () => 21,
      mergeAt: (r, c) => (r <= 1 && c <= 1 ? merge : undefined),
    };
    const cells = [0, 1].flatMap(row => [0, 1].map(col => ({ row, col, rect: { x: col * 80, y: row * 21, width: 80, height: 21 } })));
    paintOverlay(ctx as unknown as PaintCtx, g, cells, t => t.length * 7, { text: themeText });
    return inks;
  }

  it("a merge filled light without a colour reads dark in the dark theme", () => {
    expect(inkOf({ fill: "#e0e0e0" }, DARK_THEME)).toEqual(["#202124"]);
  });

  it("a merge with an explicit colour keeps it", () => {
    expect(inkOf({ fill: "#e0e0e0", color: "#123456" }, DARK_THEME)).toEqual(["#123456"]);
  });

  it("a merge without a fill reads in the theme's text", () => {
    expect(inkOf({}, DARK_THEME)).toEqual([DARK_THEME]);
  });
});
