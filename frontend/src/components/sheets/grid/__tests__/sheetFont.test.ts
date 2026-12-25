import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The grid paints and measures in the app's font (`--font-sans`), whatever that is: a font painted but not measured cuts text.
const app = vi.hoisted(() => ({ font: '"App Face", serif' }));
vi.mock("@/components/chart/echarts/palette", async load => ({ ...(await load<object>()), resolveFontFamily: () => app.font }));

/** Every canvas made by the page writes the font it measures in here. */
let measuredIn: string[] = [];

beforeEach(() => {
  vi.resetModules();
  app.font = '"App Face", serif';
  measuredIn = [];
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation((() => {
    let font = "";
    return {
      set font(v: string) {
        font = v;
      },
      get font() {
        return font;
      },
      measureText: (t: string) => (measuredIn.push(font), { width: t.length * 7 }),
    };
  }) as never);
});
afterEach(() => vi.restoreAllMocks());

describe("the grid's font is the app's", () => {
  it("is what the theme paints in and what cells, headers and sheet-tab text are measured in", async () => {
    const { sheetTheme, measureSheetText } = await import("../theme/sheetTheme");
    const { measureHeaderText } = await import("../autoFit");
    const { canvasMeasure } = await import("../sheet/cellPaint");
    for (const mode of ["light", "dark"] as const) expect(sheetTheme(mode).fontFamily).toBe(app.font);

    measureSheetText("1111.10");
    measureHeaderText("Revenue");
    const plain = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };
    const measure = canvasMeasure({ baseFontPx: 13, zoom: 2, fontFamily: sheetTheme("light").fontFamily, fallback: t => t.length });
    measure("1111.10", plain);
    // A font a person picked for the cell wins.
    measure("1111.10", { ...plain, font: "Georgia" });
    expect(measuredIn).toEqual(['13px "App Face", serif', '600 13px "App Face", serif', '26px "App Face", serif', expect.stringMatching(/^26px Georgia/)]);
  });

  it("measures a cell's text in the size its zoom paints it in, and fits a column to the widest of them", async () => {
    // A browser that rounds glyph widths at small sizes: 7 px a character at 13 px, 15 at 26 px.
    vi.mocked(HTMLCanvasElement.prototype.getContext).mockImplementation((() => {
      const ctx = { font: "", measureText: (t: string) => ({ width: t.length * (parseFloat(ctx.font) >= 26 ? 15 : (parseFloat(ctx.font) * 7) / 13) }) };
      return ctx;
    }) as never);
    const { measureSheetText, measureSheetTextToFit } = await import("../theme/sheetTheme");
    expect(measureSheetText("1234567890")).toBeCloseTo(70);
    expect(measureSheetText("1234567890", 2)).toBeCloseTo(75);
    expect(measureSheetTextToFit("1234567890")).toBeCloseTo(75);
    // 72 px of room: whole at 100 %, and marked as cut at 200 %, where it does not fit.
    const { toGridCell } = await import("../cellMapping");
    const column = { id: "n", title: "n", label: null, hidden: false, width: 88, widthStored: true, format: undefined, type: "n", masked: false, calc: false, formula: null, error: null, index: 0 } as never;
    expect(toGridCell({ t: "n", v: "1234567890" }, column, 1)).toMatchObject({ displayData: "1234567890" });
    expect(toGridCell({ t: "n", v: "1234567890" }, column, 2)).toMatchObject({ displayData: expect.stringContaining("…") });
  });

  it("takes digits from the tabular face while the app's font is Inter, with the app's whole stack behind it", async () => {
    const { gridFontFamily } = await import("../theme/gridFont");
    for (const inter of ['Inter, "Segoe UI", sans-serif', '"Inter", "Segoe UI", sans-serif', "Inter"]) {
      app.font = inter;
      expect(gridFontFamily()).toBe(`"Inter Tabular Digits", ${inter}`);
    }
    // Another font, also one that only starts like it or has Inter further down, is used as it is.
    for (const other of ['"Inter Tight", sans-serif', "Interstate, sans-serif", "Lato, Inter, sans-serif"]) {
      app.font = other;
      expect(gridFontFamily()).toBe(other);
    }
  });

  it("follows the app's font when a theme changes it", async () => {
    const { sheetTheme, measureSheetText } = await import("../theme/sheetTheme");
    const { measureHeaderText } = await import("../autoFit");
    measureSheetText("a");
    measureHeaderText("a");
    app.font = "Other, sans-serif";
    measureSheetText("a");
    measureHeaderText("a");
    expect(measuredIn.slice(2)).toEqual(["13px Other, sans-serif", "600 13px Other, sans-serif"]);
    expect(sheetTheme("light").fontFamily).toBe("Other, sans-serif");
  });
});
