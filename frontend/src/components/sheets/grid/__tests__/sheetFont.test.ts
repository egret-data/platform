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
