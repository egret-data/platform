import { afterEach, describe, expect, it, vi } from "vitest";
import { cellTheme, fontStack, paintOverlay, textPlan, type PaintCtx, type PaintGrid } from "./cellPaint";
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

  it("strikes planned text (overflow or wrap) in the text colour with a horizontal line, and a plain neighbour has none", () => {
    const long = "x".repeat(30); // 210 px: planned, runs into the empty cells on its right
    const struck = grid({ "0:0": { text: long, style: { strike: true, color: "#445566" } } });
    expect(textPlan(struck, 0, 0, measure)).not.toBeNull();
    const a = recorder();
    paintOverlay(a.ctx, struck, [rectOf(0, 0)], measure);
    expect(strokes(a.log)).toEqual(["stroke:#445566:1"]);
    const y = (tag: string) => a.log.filter(l => l.startsWith(`${tag}:`)).map(l => l.split(",")[1]);
    expect(y("move"), "one horizontal line").toHaveLength(1);
    expect(y("move")).toEqual(y("line"));
    const wrapped = grid({ "0:0": { text: "alpha beta gamma", style: { strike: true, wrap: "wrap", color: "#445566" } } });
    const b = recorder();
    paintOverlay(b.ctx, wrapped, [rectOf(0, 0)], measure);
    expect(strokes(b.log).length, "one line per wrapped line").toBeGreaterThanOrEqual(2);
    const plain = grid({ "0:0": { text: long, style: { color: "#445566" } } });
    const c = recorder();
    paintOverlay(c.ctx, plain, [rectOf(0, 0)], measure);
    expect(strokes(c.log)).toEqual([]);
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

describe("border and strike geometry", () => {
  /** The calls of a recorder between each `stroke`, as "width colour x1,y1>x2,y2". */
  const segments = (log: string[]) => {
    const out: string[] = [];
    let from = "";
    let span = "";
    for (const l of log) {
      if (l.startsWith("move:")) from = l.slice(5);
      else if (l.startsWith("line:")) span = `${from}>${l.slice(5)}`;
      else if (l.startsWith("stroke:")) {
        const [, color, width] = l.split(":");
        out.push(`${width} ${color} ${span}`);
      }
    }
    return out;
  };
  const right = (style: "thin" | "medium" | "thick" | "double") => {
    const g = grid({ "1:1": { style: { borders: { top: null, right: { style, color: "#123456" }, bottom: null, left: null } } } });
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(1, 1)], measure);
    return segments(log);
  };

  it("a thin, medium and thick border are 1, 2 and 3 px wide, each centred on its edge at x = 160", () => {
    expect(right("thin")).toEqual(["1 #123456 160.5,21>160.5,42"]);
    expect(right("medium")).toEqual(["2 #123456 160,21>160,42"]);
    expect(right("thick")).toEqual(["3 #123456 160.5,21>160.5,42"]);
  });

  it("a double border is two 1 px lines, one on each side of the edge, not one line", () => {
    expect(right("double")).toEqual(["1 #123456 159.5,21>159.5,42", "1 #123456 161.5,21>161.5,42"]);
  });

  it("the strike line is one pixel row at the middle of the text, and an underline sits below it", () => {
    const at = (style: Partial<CellStyle>) => {
      const g = grid({ "1:0": { text: "abc", style: { v: "middle", ...style } } });
      const { ctx, log } = recorder();
      paintOverlay(ctx, g, [rectOf(1, 0)], measure);
      const text = log.find(l => l.startsWith("text:abc"))!;
      const cy = Number(/@[\d.]+,([\d.]+)/.exec(text)![1]);
      return { cy, segs: segments(log) };
    };
    const { cy, segs } = at({ strike: true });
    // "abc" is 21 px wide and starts at the cell's left padding; the line spans exactly the text, at the text's middle.
    const y = Math.round(cy) + 0.5;
    expect(segs).toHaveLength(1);
    expect(segs[0]).toMatch(new RegExp(`^1 #[0-9a-f]+ [\\d.]+,${y}>[\\d.]+,${y}$`));
    const [x1, x2] = segs[0]!.split(" ")[2]!.split(">").map(p => Number(p.split(",")[0]));
    expect(x2! - x1!).toBe(21);
    expect(at({ u: true }).segs[0]).toContain(`,${Math.round(cy + 7) + 0.5}>`);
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
    expect(textPlan(g, 0, 0, measure)).toMatchObject({ from: 0, to: 0 });
  });

  it("clip never overflows, wrap is the cell's lines, a number never overflows", () => {
    const long = "x".repeat(30);
    expect(textPlan(grid({ "0:0": { text: long, style: { wrap: "clip" } } }), 0, 0, measure)).toMatchObject({ from: 0, to: 0, v: "bottom" });
    expect(textPlan(grid({ "0:0": { text: long, style: { wrap: "clip", v: "top" } } }), 0, 0, measure)).toMatchObject({ from: 0, to: 0 });
    expect(textPlan(grid({ "0:0": { text: long, num: true } }), 0, 0, measure)).toMatchObject({ from: 0, to: 0 });
    const wrapped = textPlan(grid({ "0:0": { text: "aaaaa bbbbb ccccc", style: { wrap: "wrap" } } }), 0, 0, measure);
    expect(wrapped?.lines).toEqual(["aaaaa", "bbbbb", "ccccc"]);
    expect(wrapped).toMatchObject({ from: 0, to: 0 });
  });

  it("a number its column cuts is ###, however it wraps or stands; one that only runs into its padding is itself", () => {
    // Cells are 80 px: 71 px are free of the padding on the side the digits end at, so 10 digits of 7 px fit and 11 do not.
    const lines = (text: string, style: Partial<CellStyle> = {}) => textPlan(grid({ "0:1": { text, num: true, style } }), 0, 1, measure)!;
    expect(lines("1234567890").lines).toEqual(["1234567890"]);
    for (const style of [{}, { wrap: "wrap" }, { wrap: "clip" }, { h: "left" }, { h: "center" }] as Partial<CellStyle>[]) expect(lines("12345678901", style).lines).toEqual(["###"]);
    // It keeps its side, and takes no room of its empty neighbours.
    expect(lines("12345678901")).toMatchObject({ from: 1, to: 1, align: "right" });
    expect(textPlan({ ...grid({ "0:1": { text: "12345678901", num: true } }), width: () => 90 }, 0, 1, measure)!.lines).toEqual(["12345678901"]);
  });

  describe("a number without a format drops the decimals its column has no room for", () => {
    // 80 px: 64 px between the paddings, so 9 characters of 7 px.
    const shown = (text: string, num_fmt: string | null = null, width = 80, style: Partial<CellStyle> = {}) =>
      textPlan({ ...grid({ "0:1": { text, num: true, style: { ...style, num_fmt } } }), width: () => width }, 0, 1, measure)!.lines;

    it.each([
      ["411522.630333333", 80, "411522.63"],
      ["411522.630333333", 120, "411522.6303333"],
      ["3141592.653589793", 80, "3141592.7"],
      ["-411522.630333333", 80, "-411522.6"],
      ["0.333333333333", 80, "0.3333333"],
      // Rounded, not cut; the zeros rounding leaves are dropped, and a carry may take a digit more.
      ["1.99999999999", 80, "2"],
      ["99999999.99", 80, "100000000"],
      ["12345678.5", 74, "12345679"],
      ["-0.0000000000612345", 110, "-0.0000000001"],
      // More digits than a double holds stay exact.
      ["12345678901234567890.123456789", 180, "12345678901234567890.12"],
      ["1.23456789012E+20", 80, "1.235E+20"],
    ])("%s at %d px is %s", (text, width, want) => expect(shown(text, null, width)).toEqual([want]));

    it("it is ### only when the whole part does not fit", () => {
      expect(shown("12345678901.5")).toEqual(["###"]);
      expect(shown("1234567890.5")).toEqual(["1234567891"]);
      expect(shown("9999999999.5")).toEqual(["###"]);
      expect(shown("1.5E+20", null, 40)).toEqual(["###"]);
    });

    it("one that is not 0 never reads 0: it is ### when no digit of it fits", () => {
      for (const text of ["0.0000000001234", "-0.00000000004", "0.4000000000001"]) expect(shown(text, null, text.startsWith("0.4") ? 25 : 80)).toEqual(["###"]);
      expect(shown("0.6000000000001", null, 25)).toEqual(["1"]);
      for (const zero of ["0.00000000000000", "-0.00000000000000"]) expect(shown(zero)).toEqual(["0"]);
    });

    it("one that fits keeps every digit, and the look of the cell changes nothing", () => {
      expect(shown("1.50000000")).toEqual(["1.50000000"]);
      for (const style of [{ wrap: "wrap" }, { wrap: "clip" }, { h: "left" }, { h: "center" }] as Partial<CellStyle>[]) expect(shown("411522.630333333", null, 80, style)).toEqual(["411522.63"]);
      expect(shown("411522.630333333", "General")).toEqual(["411522.63"]);
    });

    it("a format keeps its decimals: ###, also one the server reads from what was typed", () => {
      expect(shown("411522.630333", "0.000000")).toEqual(["###"]);
      for (const text of ["$411522.630333", "411,522.630333", "41.152263033%", "2026-12-27 10:00"]) expect(shown(text)).toEqual(["###"]);
    });

    it("the number of a pivot's group keeps the mark before it", () => {
      expect(shown("▾ 411522.630333333", null, 90)).toEqual(["▾ 411522.6"]);
    });

    it("in a proportional font it keeps as many decimals as fit", () => {
      const width = (t: string) => [...t].reduce((w, c) => w + (c === "1" || c === "." ? 3 : 8), 0);
      const plan = textPlan(grid({ "0:0": { text: "1.111111111111111111111111", num: true } }), 0, 0, width)!;
      // 64 px hold 21 of these.
      expect(plan.lines).toEqual([`1.${"1".repeat(19)}`]);
    });

    it("in a font whose 0 is its narrowest digit it still stays between the paddings", () => {
      const width = (t: string) => [...t].reduce((w, c) => w + (c === "0" || c === "." ? 3 : 8), 0);
      // 64 px hold "1." and 6 digits of 8 px.
      expect(textPlan(grid({ "0:0": { text: "1.88888888888888", num: true } }), 0, 0, width)!.lines).toEqual(["1.888889"]);
    });

    it("in a merged area too, by the width of all its columns", () => {
      const { ctx, log } = recorder();
      paintOverlay(ctx, grid({ "0:0": { text: "411522.630333333333333333", num: true } }, [{ r0: 0, c0: 0, r1: 0, c1: 1 }]), [rectOf(0, 0), rectOf(0, 1)], measure);
      expect(log.filter(l => l.startsWith("text:")).map(l => l.slice(5, l.indexOf("@")))).toEqual(["411522.6303333333333"]);
    });
  });

  it("text, and an error, are never ###", () => {
    const long = "1".repeat(30);
    expect(textPlan(grid({ "0:0": { text: long }, "0:1": { text: "x" } }), 0, 0, measure)!.lines).toEqual([long]);
    const g = grid({ "0:0": { text: "#CIRCULAR-REF!", num: true } });
    expect(textPlan({ ...g, isNumber: () => false }, 0, 0, measure)!.lines).toEqual(["#CIRCULAR-REF!"]);
  });

  it("a merged area has the width of its columns: a number is ### only when all of it is too narrow", () => {
    const merge = { r0: 0, c0: 0, r1: 0, c1: 1 };
    const texts = (text: string) => {
      const { ctx, log } = recorder();
      paintOverlay(ctx, grid({ "0:0": { text, num: true } }, [merge]), [rectOf(0, 0), rectOf(0, 1)], measure);
      return log.filter(l => l.startsWith("text:")).map(l => l.slice(5, l.indexOf("@")));
    };
    expect(texts("1".repeat(20))).toEqual(["1".repeat(20)]);
    expect(texts("1".repeat(25))).toEqual(["###"]);
  });

  it("right-aligned text runs into empty left neighbours", () => {
    const long = "x".repeat(30);
    const plan = textPlan(grid({ "0:2": { text: long, style: { h: "right" } } }), 0, 2, measure);
    expect(plan).toMatchObject({ from: 0, to: 2, align: "right" });
  });

  it("a plain short cell is planned at the bottom, and v moves it", () => {
    expect(textPlan(grid({ "0:0": { text: "hi" } }), 0, 0, measure)).toMatchObject({ v: "bottom", from: 0, to: 0 });
    expect(textPlan(grid({}), 0, 0, measure)).toBeNull();
    expect(textPlan(grid({ "0:0": { text: "hi", style: { v: "top" } } }), 0, 0, measure)).toMatchObject({ v: "top" });
  });

  it("a number without v sits at the bottom of a tall row, like a wrapped or merged one beside it", () => {
    const rect = (col: number) => ({ row: 2, col, rect: { x: col * 80, y: 42, width: 80, height: 60 } });
    const g = { ...grid({ "2:0": { text: "42", num: true }, "2:1": { text: "42", num: true, style: { wrap: "wrap" } }, "2:2": { text: "42", num: true } }, [{ r0: 2, c0: 2, r1: 2, c1: 3 }]), height: () => 60 };
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rect(0), rect(1), rect(2)], measure);
    const ys = log.filter(l => l.startsWith("text:42")).map(l => Number(/@[\d.]+,([\d.]+)/.exec(l)![1]));
    expect(ys).toHaveLength(3);
    expect(new Set(ys).size).toBe(1);
    expect(ys[0]).toBeGreaterThan(42 + 30);
    expect(textPlan(g, 2, 0, measure)).toMatchObject({ v: "bottom" });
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

describe("merged areas", () => {
  it("a merge of a million rows measures a bounded number of rows per frame", () => {
    let calls = 0;
    const merge = { r0: 0, c0: 0, r1: 999_999, c1: 2 };
    const g: PaintGrid = {
      ...grid({ "0:0": { text: "banner" } }, [merge]),
      rows: 1_000_000,
      height: () => {
        calls++;
        return 21;
      },
      width: () => {
        calls++;
        return 80;
      },
    };
    const { ctx, log } = recorder();
    // The window shows rows 500000..500009 of columns 0..2.
    const cells = [];
    for (let r = 500_000; r < 500_010; r++) for (let c = 0; c < 3; c++) cells.push({ row: r, col: c, rect: { x: c * 80, y: (r - 500_000) * 21, width: 80, height: 21 } });
    paintOverlay(ctx, g, cells, measure);
    expect(calls).toBeLessThan(5_000);
    // It still paints the area over the window.
    expect(log.some(l => l.startsWith("fill:"))).toBe(true);
  });

  it("a merge scrolled far below its anchor does not walk the rows above the window one by one", () => {
    let calls = 0;
    const merge = { r0: 0, c0: 0, r1: 200_000, c1: 0 };
    const g: PaintGrid = { ...grid({}, [merge]), rows: 300_000, height: () => (calls++, 21) };
    const { ctx } = recorder();
    paintOverlay(ctx, g, [{ row: 150_000, col: 0, rect: { x: 0, y: 0, width: 80, height: 21 } }], measure);
    expect(calls).toBeLessThan(5_000);
  });

  describe("a merge of a million columns", () => {
    const merge = { r0: 0, c0: 0, r1: 1, c1: 999_999 };
    // The window shows columns 500000..500002 of rows 0..1, at x 0..240.
    const window = [0, 1].flatMap(row => [500_000, 500_001, 500_002].map((col, i) => ({ row, col, rect: { x: i * 80, y: row * 21, width: 80, height: 21 } })));
    const wide = (counter: { n: number }): PaintGrid => ({
      ...grid({ "0:0": { text: "banner" } }, [merge]),
      cols: 1_000_000,
      width: () => (counter.n++, 80),
    });

    it("measures a bounded number of columns on both sides of the window", () => {
      const counter = { n: 0 };
      const { ctx } = recorder();
      paintOverlay(ctx, wide(counter), window, measure);
      expect(counter.n).toBeLessThan(5_000);
    });

    it("still fills the area across the whole window, from far left of it to far right", () => {
      const { ctx, log } = recorder();
      paintOverlay(ctx, wide({ n: 0 }), window, measure);
      const fill = log.find(l => l.startsWith("fill:"))!.split(":")[2]!.split(",").map(Number) as [number, number, number, number];
      const [x, , width] = fill;
      expect(x).toBeLessThanOrEqual(-16_000);
      expect(x + width).toBeGreaterThanOrEqual(240 + 16_000);
    });

    it("keeps the area's left edge the merge's own: a window at the anchor starts the fill one pixel in", () => {
      const { ctx, log } = recorder();
      const cells = [0, 1, 2].map(col => ({ row: 0, col, rect: { x: col * 80, y: 0, width: 80, height: 21 } }));
      paintOverlay(ctx, wide({ n: 0 }), cells, measure);
      expect(log.find(l => l.startsWith("fill:"))!.split(":")[2]!.split(",")[0]).toBe("1");
    });
  });

  it("paints a small merge exactly as before: the area is the sum of its rows and columns", () => {
    const merge = { r0: 1, c0: 1, r1: 2, c1: 3 };
    const g = grid({ "1:1": { text: "hi" } }, [merge]);
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(1, 1), rectOf(1, 2), rectOf(1, 3), rectOf(2, 1), rectOf(2, 2), rectOf(2, 3)], measure);
    // 3 columns of 80 and 2 rows of 21, one pixel in from the top and left.
    expect(log).toContain("fill:#ffffff:81,22,239,41");
  });

  it("does not paint the text of a cell a merge covers", () => {
    const merge = { r0: 0, c0: 0, r1: 1, c1: 1 };
    const g = grid({ "0:0": { text: "kept" }, "0:1": { text: "ghost1" }, "1:0": { text: "ghost2" }, "1:1": { text: "ghost3" } }, [merge]);
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0), rectOf(0, 1), rectOf(1, 0), rectOf(1, 1)], measure);
    expect(log.filter(l => l.startsWith("text:")).map(l => l.split("@")[0])).toEqual(["text:kept"]);
    expect(log.join("\n")).not.toContain("ghost");
  });

  it("strikes nothing through a covered cell: only the merge's own text can carry a strike", () => {
    const merge = { r0: 0, c0: 0, r1: 1, c1: 1 };
    const g = grid({ "0:0": { text: "kept" }, "0:1": { text: "ghost", style: { strike: true } }, "1:1": { text: "ghost", style: { strike: true } } }, [merge]);
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0), rectOf(0, 1), rectOf(1, 0), rectOf(1, 1)], measure);
    expect(strokes(log)).toEqual([]);
  });

  it("paints no text for covered cells even when the anchor is scrolled out of the window", () => {
    const merge = { r0: 0, c0: 0, r1: 5, c1: 1 };
    const g = grid({ "0:0": { text: "kept" }, "3:1": { text: "ghost" } }, [merge]);
    const { ctx, log } = recorder();
    paintOverlay(ctx, g, [rectOf(3, 0), rectOf(3, 1)], measure);
    expect(log.join("\n")).not.toContain("ghost");
  });
});

describe("font whitelist", () => {
  const EVIL = 'Evil"; } body { display:none } /*';
  const known = ["Arial", "Calibri", "Courier New", "Georgia", "Roboto Mono", "Times New Roman", "Verdana"];

  afterEach(() => {
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it("a font outside the list has no stack, and the grid's own font stays", () => {
    expect(fontStack(EVIL)).toBeNull();
    expect(fontStack("Comic Sans MS")).toBeNull();
    expect(fontStack("__proto__")).toBeNull();
    expect(fontStack("constructor")).toBeNull();
    expect(fontStack("toString")).toBeNull();
    expect(fontStack(null)).toBeNull();
    expect(fontStack(undefined)).toBeNull();
    for (const name of known) expect(fontStack(name)).toContain(name.split(" ")[0]);
    const theme = cellTheme({ ...PLAIN, font: EVIL }, { baseFontStyle: "13px", fontFamily: "Inter" }, false);
    expect(theme).not.toHaveProperty("fontFamily");
    expect(cellTheme({ ...PLAIN, font: "Georgia" }, { baseFontStyle: "13px", fontFamily: "Inter" }, false).fontFamily).toContain("Georgia");
  });

  it("canvas.font is never set from a font outside the list, in the overlay", () => {
    const g = grid({ "0:0": { text: "struck", style: { font: EVIL, strike: true } }, "1:0": { text: "x".repeat(30), style: { font: EVIL, v: "top" } }, "2:0": { text: "legit", style: { font: "Georgia", strike: true } } });
    const { ctx, fonts } = recorder();
    paintOverlay(ctx, g, [rectOf(0, 0), rectOf(1, 0), rectOf(2, 0)], measure, { fontFamily: "Inter" });
    expect(fonts.length).toBeGreaterThan(0);
    expect(fonts.filter(f => f.includes("Evil") || f.includes("display"))).toEqual([]);
    expect(fonts.some(f => f.includes("Inter"))).toBe(true);
    expect(fonts.some(f => f.includes("Georgia"))).toBe(true);
  });

  it("canvas.font is never set from a font outside the list, when measuring", async () => {
    const set: string[] = [];
    const fake = {
      set font(v: string) {
        set.push(v);
      },
      measureText: (t: string) => ({ width: t.length }),
    };
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(fake as unknown as null);
    const mod = await import("./cellPaint");
    const m = mod.canvasMeasure({ baseFontPx: 13, fontFamily: "Inter", fallback: t => t.length });
    m("abc", { ...PLAIN, font: EVIL });
    m("abc", { ...PLAIN, font: "Verdana", b: true });
    expect(set).toHaveLength(2);
    expect(set[0]).toContain("Inter");
    expect(set[0]).not.toContain("Evil");
    expect(set[1]).toContain("Verdana");
  });
});
