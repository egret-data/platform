import { describe, it, expect } from "vitest";
import { boxplotOutliersNotShownNotice, boxplotRowLimitNotice } from "../BoxplotRowLimitNotice";

describe("boxplotRowLimitNotice", () => {
  it("is silent below the limit", () => {
    expect(boxplotRowLimitNotice(4999, 5000)).toBeNull();
    expect(boxplotRowLimitNotice(0, 1000)).toBeNull();
  });
  it("speaks when the result reaches the limit", () => {
    expect(boxplotRowLimitNotice(10000, 10000)).toMatch(/first 10,000 rows only.*Raise the Row limit or filter/);
  });
  it("is silent when there is no usable limit", () => {
    expect(boxplotRowLimitNotice(100, undefined)).toBeNull();
    expect(boxplotRowLimitNotice(100, 0)).toBeNull();
  });
});

describe("boxplotOutliersNotShownNotice", () => {
  it("is silent when nothing was dropped", () => {
    expect(boxplotOutliersNotShownNotice(0)).toBeNull();
    expect(boxplotOutliersNotShownNotice(null)).toBeNull();
    expect(boxplotOutliersNotShownNotice(undefined)).toBeNull();
  });

  it("names the number of outliers the Row limit dropped", () => {
    expect(boxplotOutliersNotShownNotice(3)).toMatch(/^3 outliers not shown\./);
    expect(boxplotOutliersNotShownNotice(1200)).toMatch(/^1,200 outliers not shown\./);
  });
});
