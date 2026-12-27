import { describe, expect, it } from "vitest";
import { canvasMeasure, cellTheme, gridOf, paintOverlay, textPlan, type PaintCtx, type PaintGrid } from "./cellPaint";
import type { CellRange, CellStyle } from "./types";

const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

interface Spec {
  text?: string;
  num?: boolean;
  style?: Partial<CellStyle>;
}

/** A 10 × 6 grid of 80 px wide, 21 px high cells; `specs` is keyed "row:col". */
function grid(specs: Record<string, Spec> = {}, merges: CellRange[] = []): PaintGrid {
  const at = (r: number, c: number) => specs[`${r}:${c}`];
  return {
    rows: 10,
    cols: 6,
    style: (r, c) => ({ ...PLAIN, ...at(r, c)?.style }),
    display: (r, c) => at(r, c)?.text ?? "",
    isText: (r, c) => at(r, c)?.text !== undefined && at(r, c)?.num !== true,
    isNumber: (r, c) => at(r, c)?.num === true,
    width: () => 80,
    height: () => 21,
    mergeAt: (r, c) => merges.find(m => r >= m.r0 && r <= m.r1 && c >= m.c0 && c <= m.c1),
  };
}

/** A canvas that writes every call it gets into `log`; 7 px per character. */
function recorder() {
  const log: string[] = [];
  const fonts: string[] = [];
  const ctx = {
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    set font(value: string) {
      fonts.push(value);
    },
    get font() {
      return fonts.at(-1) ?? "";
    },
    textAlign: "left",
    textBaseline: "middle",
    save: () => log.push("save"),
    restore: () => log.push("restore"),
    beginPath: () => undefined,
    rect: (x: number, y: number, w: number, h: number) => log.push(`rect:${x},${y},${w},${h}`),
    clip: () => log.push("clip"),
    fillRect: (x: number, y: number, w: number, h: number) => log.push(`fill:${ctx.fillStyle}:${x},${y},${w},${h}`),
    fillText: (t: string, x: number, y: number) => log.push(`text:${t}@${x},${y}:${ctx.textAlign}`),
    measureText: (t: string) => ({ width: t.length * 7 }),
    moveTo: (x: number, y: number) => log.push(`move:${x},${y}`),
    lineTo: (x: number, y: number) => log.push(`line:${x},${y}`),
    stroke: () => log.push(`stroke:${ctx.strokeStyle}:${ctx.lineWidth}`),
    setLineDash: (d: number[]) => log.push(`dash:${d.join(",")}`),
  };
  return { ctx: ctx as unknown as PaintCtx, log, fonts };
}

const strokes = (log: string[]) => log.filter(l => l.startsWith("stroke:"));
const measure = (t: string) => t.length * 7;

// Zoom (per viewer) scales what the sheet tab paints: the grid hands the painter zoomed sizes (`gridOf(source, zoom)`),
// and the painter scales its own fonts, padding and line widths to match. Proven here on merges, borders and text.

const zoomed = (g: PaintGrid, z: number): PaintGrid => ({ ...g, width: c => g.width(c) * z, height: r => g.height(r) * z, zoom: z });
const rectAt = (row: number, col: number, z: number) => ({ row, col, rect: { x: col * 80 * z, y: row * 21 * z, width: 80 * z, height: 21 * z } });

describe("sheet paint at a zoom", () => {
  it("a merged area covers twice the pixels at 200 %, and its text is drawn twice as large", () => {
    const merge = { r0: 0, c0: 0, r1: 1, c1: 1 };
    const g = zoomed(grid({ "0:0": { text: "Hi", style: { size: 10 } } }, [merge]), 2);
    const { ctx, log, fonts } = recorder();
    paintOverlay(ctx, g, [rectAt(0, 0, 2), rectAt(0, 1, 2), rectAt(1, 0, 2), rectAt(1, 1, 2)], measure, { bg: "#fff", baseFontPx: 13 });
    expect(log).toContain("fill:#fff:1,1,319,83");
    expect(fonts.at(-1)).toMatch(/^26px /);
    // The left padding is 8 px at 100 %, so 16 at 200 %.
    expect(log.find(l => l.startsWith("text:Hi@"))).toMatch(/^text:Hi@16,/);
  });

  it("a thin border is 2 px and a thick one 6 px at 200 %; at 50 % neither goes under 1 px", () => {
    const g = grid({ "0:0": { style: { borders: { top: null, left: null, right: { style: "thin", color: "#000" }, bottom: { style: "thick", color: "#111" } } } } });
    const big = recorder();
    paintOverlay(big.ctx, zoomed(g, 2), [rectAt(0, 0, 2)], measure);
    expect(strokes(big.log)).toEqual(["stroke:#000:2", "stroke:#111:6"]);
    const small = recorder();
    paintOverlay(small.ctx, zoomed(g, 0.5), [rectAt(0, 0, 0.5)], measure);
    expect(strokes(small.log)).toEqual(["stroke:#000:1", "stroke:#111:2"]);
  });

  it("the default text and a sized cell's font scale with the zoom; 100 % paints as before", () => {
    const theme = { baseFontStyle: "26px", fontFamily: "x" };
    expect(cellTheme({ ...PLAIN, size: 12 }, theme, false, 2).baseFontStyle).toBe("32px");
    expect(cellTheme({ ...PLAIN, size: 12 }, theme, false).baseFontStyle).toBe("16px");
    const m = canvasMeasure({ baseFontPx: 13, zoom: 2, fontFamily: "x", fallback: t => t.length * 7, ctx: undefined, fonts: new EventTarget() });
    // Without a canvas the measure scales the fallback by the font: twice the size, twice the width.
    expect(m("ab", PLAIN)).toBe(28);
  });

  it.each([0.5, 0.75, 1, 1.5, 2])("at %s a number that fits its column unzoomed is itself, also where the width is rounded, and one that does not is ###", z => {
    const wide = (px: number, text: string, t = "n") => {
      const source = { rowCount: () => 1, colCount: () => 1, style: () => PLAIN, display: () => text, peek: () => ({ t }), size: (axis: "row" | "col") => (axis === "row" ? 21 : px), mergeAt: () => undefined };
      return textPlan(gridOf(source, z), 0, 0, s => s.length * 7 * z)!.lines[0];
    };
    // As wide as autofit makes the column: the digits and 8 px on each side.
    for (const digits of [3, 7, 10, 13]) expect(wide(digits * 7 + 16, "1".repeat(digits))).toBe("1".repeat(digits));
    // Without a format it drops the same decimals at every zoom.
    expect(wide(120, "411522.630333333")).toBe("411522.6303333");
    for (const type of ["n", "d", "ts"]) expect(wide(60, "2026-12-27", type)).toBe("###");
    for (const type of ["s", "b", "e"]) expect(wide(60, "2026-12-27", type)).toBe("2026-12-27");
  });

  it("gridOf hands the painter sizes times the zoom", () => {
    const source = { rowCount: () => 5, colCount: () => 5, style: () => PLAIN, display: () => "", peek: () => undefined, size: (axis: "row" | "col") => (axis === "row" ? 21 : 120), mergeAt: () => undefined };
    const g = gridOf(source, 1.5);
    expect(g.width(0)).toBe(180);
    // Whole pixels, as the grid lays a row out.
    expect(g.height(0)).toBe(32);
    expect(g.zoom).toBe(1.5);
    expect(gridOf(source).width(0)).toBe(120);
  });

  it.each([0.5, 0.75, 1.25])("a merge of 20 rows ends where its last row does at %s, from whichever row is drawn first", z => {
    const source = { rowCount: () => 40, colCount: () => 5, style: () => PLAIN, display: () => "", peek: () => undefined, size: (axis: "row" | "col") => (axis === "row" ? 21 : 120), mergeAt: (r: number, c: number) => (r < 20 && c === 0 ? { r0: 0, c0: 0, r1: 19, c1: 0 } : undefined) };
    // The grid's own rows: whole pixels each.
    const row = Math.round(21 * z);
    for (const first of [0, 12]) {
      const { ctx, log } = recorder();
      const top = 100;
      paintOverlay(ctx, gridOf(source, z), [{ row: first, col: 0, rect: { x: 0, y: top, width: 120 * z, height: row } }], measure, { bg: "#fff" });
      const [, y, , h] = /^fill:#fff:([\d.-]+,[\d.-]+,[\d.-]+,[\d.-]+)$/.exec(log.find(l => l.startsWith("fill:#fff:"))!)![1]!.split(",").map(Number) as [number, number, number, number];
      expect(y - 1).toBe(top - first * row);
      expect(h + 1).toBe(20 * row);
    }
  });

  it("unset, middle and top text keep their place in the row at every zoom, with capitals centred on the line", () => {
    // Capitals 0.7 em high whose middle is 0.1 em above the em box's: what "H" measures from the "middle" baseline.
    const paintAt = (v: CellStyle["v"], z: number) => {
      const { ctx, log, fonts } = recorder();
      const em = () => Number(/([\d.]+)px/.exec(fonts.at(-1) ?? "")![1]);
      ctx.measureText = t => ({ width: t.length * 7, actualBoundingBoxAscent: 0.45 * em(), actualBoundingBoxDescent: 0.25 * em() });
      paintOverlay(ctx, zoomed(grid({ "0:0": { text: "Hi", style: { v } } }), z), [rectAt(0, 0, z)], measure, { baseFontPx: 13 });
      const y = Number(/^text:Hi@[\d.]+,([\d.]+):/.exec(log.find(l => l.startsWith("text:Hi@"))!)![1]);
      return y / z; // where the em box's middle is drawn, at 100 %
    };
    for (const z of [0.5, 0.75, 1, 1.25, 1.5, 2]) {
      // A 21 px row, 16 px line and 3 px padding: the line's middle is at 10 (bottom), 10.5 (middle) and 11 (top); + 0.1 em.
      expect(paintAt(null, z), `unset at ${z}`).toBeCloseTo(11.3, 5);
      expect(paintAt("bottom", z), `bottom at ${z}`).toBeCloseTo(11.3, 5);
      expect(paintAt("middle", z), `middle at ${z}`).toBeCloseTo(11.8, 5);
      expect(paintAt("top", z), `top at ${z}`).toBeCloseTo(12.3, 5);
    }
  });
});
