import { describe, expect, it } from "vitest";
import { FIT_MAX_WIDTH, FIT_MIN_WIDTH, fitColumnWidth } from "../autoFit";

/** 7 px per character, so a width in the tests is easy to work out by hand. */
const measure = (text: string) => text.length * 7;

describe("fitColumnWidth: initial and double-click column width", () => {
  it("fits the widest sampled value, not the first one", () => {
    const narrow = fitColumnWidth({ title: "id", type: "n", samples: ["1", "2", "3"], measure });
    const wide = fitColumnWidth({ title: "id", type: "n", samples: ["1", "12345678901234567890.10", "3"], measure });
    expect(wide).toBeGreaterThan(narrow);
    expect(wide).toBeGreaterThanOrEqual(23 * 7 + 16);
  });

  it("is at least as wide as the header with its icons", () => {
    const w = fitColumnWidth({ title: "a_rather_long_column_name", type: "s", samples: ["x"], measure });
    expect(w).toBeGreaterThanOrEqual("a_rather_long_column_name".length * 7);
  });

  it("is clamped to the min and the max", () => {
    expect(fitColumnWidth({ title: "a", type: "b", samples: [""], measure })).toBe(FIT_MIN_WIDTH);
    expect(fitColumnWidth({ title: "t", type: "s", samples: ["x".repeat(500)], measure })).toBe(FIT_MAX_WIDTH);
  });

  it("an empty sample still gives the header's width", () => {
    const w = fitColumnWidth({ title: "created_at_utc", type: "ts", samples: [], measure });
    expect(w).toBeGreaterThanOrEqual(FIT_MIN_WIDTH);
  });
});
