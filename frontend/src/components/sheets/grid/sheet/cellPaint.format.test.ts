import { describe, expect, it } from "vitest";
import { cellTheme, paintOverlay, textPlan, type PaintCtx, type PaintGrid } from "./cellPaint";
import type { CellRange, CellStyle } from "./types";

const PLAIN: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
const thin = (color: string) => ({ style: "thin" as const, color });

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
    width: () => 80,
    height: () => 21,
    mergeAt: (r, c) => merges.find(m => r >= m.r0 && r <= m.r1 && c >= m.c0 && c <= m.c1),
  };
}

/** A canvas that writes every call it gets into `log`; 7 px per character. */
function recorder() {
  const log: string[] = [];
  const ctx = {
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    font: "",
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
  return { ctx: ctx as unknown as PaintCtx, log };
}

const rectOf = (row: number, col: number) => ({ row, col, rect: { x: col * 80, y: row * 21, width: 80, height: 21 } });
const strokes = (log: string[]) => log.filter(l => l.startsWith("stroke:"));
const measure = (t: string) => t.length * 7;

describe("cell style paint", () => {
  it("draws a fill, a right border and a strike for one styled cell", () => {
    const g = grid({ "1:1": { text: "abc", style: { fill: "#ffeb3b", strike: true, color: "#112233", borders: { top: null, right: thin("#ff0000"), bottom: null, left: null } } } });
    expect(cellTheme(g.style(1, 1), { baseFontStyle: "13px", fontFamily: "Inter" }, false)).toMatchObject({ bgCell: "#ffeb3b", textDark: "#112233" });
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(1, 1)], measure);
    // The right edge of cell (1,1) is x = 160, from the cell's top to its bottom.
    expect(log).toContain("move:160.5,21");
    expect(log).toContain("line:160.5,42");
    expect(strokes(log)).toContain("stroke:#ff0000:1");
    // The strike runs through the text in the text colour.
    expect(strokes(log)).toContain("stroke:#112233:1");
    expect(strokes(log)).toHaveLength(2);
  });

  it("draws an edge both cells ask for once, the top or left cell's side winning", () => {
    const g = grid({
      "0:0": { text: "a", style: { borders: { top: null, right: thin("#ff0000"), bottom: null, left: null } } },
      "0:1": { text: "b", style: { borders: { top: null, right: null, bottom: null, left: thin("#0000ff") } } },
    });
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0), rectOf(0, 1)], measure);
    expect(strokes(log)).toEqual(["stroke:#ff0000:1"]);
  });

  it("draws the left side of the right cell when the left cell has none", () => {
    const g = grid({ "0:1": { text: "b", style: { borders: { top: null, right: null, bottom: null, left: thin("#0000ff") } } } });
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0), rectOf(0, 1)], measure);
    expect(strokes(log)).toEqual(["stroke:#0000ff:1"]);
    expect(log).toContain("move:80.5,0");
  });

  it("dashes a dashed border and doubles a double one", () => {
    const g = grid({ "0:0": { style: { borders: { top: null, right: { style: "dashed", color: "#111111" }, bottom: { style: "double", color: "#222222" }, left: null } } } });
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0)], measure);
    expect(log).toContain("dash:4,3");
    expect(strokes(log).filter(s => s === "stroke:#222222:1")).toHaveLength(2);
  });
});

describe("text plan", () => {
  it("lets text run into empty right neighbours and stops at the next non-empty cell", () => {
    const long = "x".repeat(30); // 210 px
    const g = grid({ "0:0": { text: long }, "0:2": { text: "stop" } });
    const plan = textPlan(g, 0, 0, measure);
    expect(plan).not.toBeNull();
    expect(plan).toMatchObject({ from: 0, to: 1 });
    const free = textPlan(grid({ "0:0": { text: long } }), 0, 0, measure);
    expect(free).toMatchObject({ from: 0, to: 2 });
  });

  it("never runs over a non-empty neighbour even when the text is wider", () => {
    const g = grid({ "0:0": { text: "x".repeat(30) }, "0:1": { text: "next" } });
    expect(textPlan(g, 0, 0, measure)).toBeNull();
  });

  it("clip never overflows, wrap is the cell's lines, a number never overflows", () => {
    const long = "x".repeat(30);
    expect(textPlan(grid({ "0:0": { text: long, style: { wrap: "clip" } } }), 0, 0, measure)).toBeNull();
    expect(textPlan(grid({ "0:0": { text: long, style: { wrap: "clip", v: "top" } } }), 0, 0, measure)).toMatchObject({ from: 0, to: 0 });
    expect(textPlan(grid({ "0:0": { text: long, num: true } }), 0, 0, measure)).toBeNull();
    const wrapped = textPlan(grid({ "0:0": { text: "aaaaa bbbbb ccccc", style: { wrap: "wrap" } } }), 0, 0, measure);
    expect(wrapped?.lines).toEqual(["aaaaa", "bbbbb", "ccccc"]);
    expect(wrapped).toMatchObject({ from: 0, to: 0 });
  });

  it("right-aligned text runs into empty left neighbours", () => {
    const long = "x".repeat(30);
    const plan = textPlan(grid({ "0:2": { text: long, style: { h: "right" } } }), 0, 2, measure);
    expect(plan).toMatchObject({ from: 0, to: 2, align: "right" });
  });

  it("a plain short cell has no plan, and v alone makes one", () => {
    expect(textPlan(grid({ "0:0": { text: "hi" } }), 0, 0, measure)).toBeNull();
    expect(textPlan(grid({ "0:0": { text: "hi", style: { v: "top" } } }), 0, 0, measure)).toMatchObject({ v: "top" });
  });

  it("paints a planned text at the top, the middle or the bottom of the cell", () => {
    const at = (v: "top" | "middle" | "bottom") => {
      const g = grid({ "2:0": { text: "hi", style: { v } } });
      const { ctx, log } = recorder();
      paintOverlay(ctx, g, [{ row: 2, col: 0, rect: { x: 0, y: 42, width: 80, height: 60 } }], measure);
      const text = log.find(l => l.startsWith("text:hi"))!;
      return Number(/@[\d.]+,([\d.]+)/.exec(text)![1]);
    };
    expect(at("top")).toBeLessThan(at("middle"));
    expect(at("middle")).toBeLessThan(at("bottom"));
  });
});
