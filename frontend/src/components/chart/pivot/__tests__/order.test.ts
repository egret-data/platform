import { describe, it, expect, vi, afterEach } from "vitest";
import { buildPivot, type PivotInput } from "../engine";

/**
 * One order for pivot labels, whatever language the browser runs in (G4 T1). The Rust layout
 * (G4 T2) sorts the same labels and must agree with this, so the rule cannot depend on the
 * runtime's default locale: null first, numbers (and numeric-looking text) by value, then text
 * by the Unicode root collation, ties broken by code point.
 */
const LABELS: (string | number | null)[] = [
  "Đà Nẵng", "Da Nang", "Dz", "Zurich", "apple", "Örebro", "Apple", null, "10", "9", 2,
];
const ROOT_ORDER = [null, 2, "9", "10", "apple", "Apple", "Da Nang", "Đà Nẵng", "Dz", "Örebro", "Zurich"];

const OrigCollator = Intl.Collator;
const origLocaleCompare = String.prototype.localeCompare;

/** Make `lang` the runtime's default locale for collation, as a browser in that language has. */
function defaultLocale(lang: string) {
  const pick = (l?: Intl.LocalesArgument) => (l === undefined || l === "und" ? lang : l);
  function Collator(locales?: Intl.LocalesArgument, options?: Intl.CollatorOptions) {
    return new OrigCollator(pick(locales), options);
  }
  Collator.supportedLocalesOf = OrigCollator.supportedLocalesOf;
  (Intl as { Collator: unknown }).Collator = Collator;
  vi.spyOn(String.prototype, "localeCompare").mockImplementation(function (
    this: string, that: string, locales?: Intl.LocalesArgument, options?: Intl.CollatorOptions,
  ) {
    return origLocaleCompare.call(this, that, pick(locales), options);
  });
}

afterEach(() => {
  (Intl as { Collator: unknown }).Collator = OrigCollator;
  vi.restoreAllMocks();
  vi.resetModules();
});

function pivotOf(labels: unknown[], build: typeof buildPivot) {
  const input: PivotInput = {
    columns: ["city", "n", "__grp_0"],
    rows: [...labels.map((l) => [l, 1, 0]), [null, labels.length, 1]],
    rowDims: ["city"], colDims: [], metrics: ["n"],
    showRowTotals: false, showColTotals: false, condense: false, collapsed: new Set(),
  };
  return build(input).bodyRows.map((b) => b.headerCells[0].raw);
}

describe("pivot label order", () => {
  it.each(["en", "vi", "sv"])("is the root order when the browser runs in %s", async (lang) => {
    defaultLocale(lang);
    // A fresh module, so anything the engine builds at load time sees this locale too.
    const engine = await import("../engine");
    expect(pivotOf(LABELS, engine.buildPivot)).toEqual(ROOT_ORDER);
    expect([...LABELS].sort(engine.comparePivotValues)).toEqual(ROOT_ORDER);
  });

  it("puts null first, then numbers by value, then text", async () => {
    const { comparePivotValues: cmp } = await import("../engine");
    expect(cmp(null, -5)).toBeLessThan(0);
    expect(cmp(-5, "abc")).toBeLessThan(0);
    expect(cmp("9", "10")).toBeLessThan(0);
    expect(cmp(9, "10")).toBeLessThan(0);
    expect(cmp(null, null)).toBe(0);
    expect(cmp("abc", "abc")).toBe(0);
  });

  it("counts only decimal text as a number: not hex, binary or octal", async () => {
    const { comparePivotValues: cmp } = await import("../engine");
    // "0x10" is 16 to JS Number(), but to a reader it is a code, not a number.
    for (const code of ["0x10", "0X1f", "0b11", "0o7", "Infinity", "-Infinity"]) {
      expect(cmp(1e9, code), code).toBeLessThan(0);
    }
    expect(["0x10", "0b11", 17, "3"].sort(cmp)).toEqual(["3", 17, "0b11", "0x10"]);
  });

  it("counts signed, dot-led and space-padded decimals as numbers", async () => {
    const { comparePivotValues: cmp } = await import("../engine");
    const nbsp = "\u00a05\u00a0";
    expect(["10", nbsp, "+5", ".5", "5.", "-1e1", "\ufeff7"].sort(cmp))
      .toEqual(["-1e1", ".5", "+5", "5.", nbsp, "\ufeff7", "10"]);
  });

  it("orders an empty string after null and before other text", async () => {
    const { comparePivotValues: cmp } = await import("../engine");
    expect([" x", "a", "", null].sort(cmp)).toEqual([null, "", " x", "a"]);
  });

  it("breaks ties between equal-looking labels by code point, so the order is total", async () => {
    const { comparePivotValues: cmp } = await import("../engine");
    const composed = "\u00e9";       // é
    const decomposed = "e\u0301";   // e + combining acute
    expect(cmp(composed, decomposed)).toBe(-cmp(decomposed, composed));
    expect(cmp(composed, decomposed)).not.toBe(0);
    expect(cmp(1, "1.0")).not.toBe(0);
    expect(cmp(1, "1")).toBe(0);
  });

  it("keeps an equal pair in the same order under every browser language", async () => {
    const orders: unknown[][] = [];
    for (const lang of ["en", "vi", "sv"]) {
      defaultLocale(lang);
      const { comparePivotValues } = await import("../engine");
      orders.push(["e\u0301", "\u00e9", "E", "e", "1.0", 1].sort(comparePivotValues));
      (Intl as { Collator: unknown }).Collator = OrigCollator;
      vi.restoreAllMocks();
      vi.resetModules();
    }
    expect(orders[1]).toEqual(orders[0]);
    expect(orders[2]).toEqual(orders[0]);
  });
});
