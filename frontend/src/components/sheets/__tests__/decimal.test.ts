import { describe, expect, it } from "vitest";

import { averageDecimal, DecimalSum, formatDecimal } from "../decimal";

const sum = (...values: string[]) => {
  const acc = new DecimalSum();
  for (const v of values) acc.add(v);
  return acc;
};

describe("DecimalSum: exact decimal addition on strings", () => {
  it("0.1 + 0.2 is 0.3, not 0.30000000000000004", () => {
    expect(sum("0.1", "0.2").toString()).toBe("0.3");
  });

  it("keeps 20 significant digits", () => {
    expect(sum("12345678901234567890.12", "0.01").toString()).toBe("12345678901234567890.13");
    expect(sum("99999999999999999999", "1").toString()).toBe("100000000000000000000");
  });

  it("mixes signs and scales, and trims trailing zeros", () => {
    expect(sum("1.50", "-0.5").toString()).toBe("1");
    expect(sum("-0.001", "-0.002").toString()).toBe("-0.003");
    expect(sum("-1", "0.25").toString()).toBe("-0.75");
  });

  it("reads exponent notation and a leading dot", () => {
    expect(sum("1e21", "1").toString()).toBe("1000000000000000000001");
    expect(sum("1.5e-3", ".5").toString()).toBe("0.5015");
  });

  it("a sum of negative zeros is 0, never -0", () => {
    expect(sum("-0", "-0.0").toString()).toBe("0");
    expect(sum("-0.5", "0.5").toString()).toBe("0");
  });

  it("refuses what is not a finite decimal and leaves the total alone", () => {
    const acc = sum("1");
    expect(acc.add("abc")).toBe(false);
    expect(acc.add("NaN")).toBe(false);
    expect(acc.add("1e999")).toBe(false);
    expect(acc.add("")).toBe(false);
    expect(acc.add("2")).toBe(true);
    expect(acc.toString()).toBe("3");
  });

  it("averages to two decimals, half away from zero, without a double", () => {
    expect(averageDecimal(sum("0.1", "0.2"), 2)).toBe("0.15");
    expect(averageDecimal(sum("1", "2"), 2)).toBe("1.5");
    expect(averageDecimal(sum("1", "1", "1"), 3)).toBe("1");
    expect(averageDecimal(sum("1", "2"), 3)).toBe("1");
    expect(averageDecimal(sum("-1", "-2"), 3)).toBe("-1");
    expect(averageDecimal(sum("2.005", "0"), 1)).toBe("2.01");
    expect(averageDecimal(sum("12345678901234567890", "1"), 2)).toBe("6172839450617283945.5");
  });
});

describe("formatDecimal: thousands grouping on the integer part only", () => {
  it("groups and keeps every fraction digit", () => {
    expect(formatDecimal("1234567.891")).toBe("1,234,567.891");
    expect(formatDecimal("-12345678901234567890.12")).toBe("-12,345,678,901,234,567,890.12");
    expect(formatDecimal("0.3")).toBe("0.3");
  });
});
