import { describe, it, expect } from "vitest";
import { boxplotRowLimitNotice } from "../BoxplotRowLimitNotice";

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
