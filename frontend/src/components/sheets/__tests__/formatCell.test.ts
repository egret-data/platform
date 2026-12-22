import { describe, expect, it } from "vitest";
import { formatCell } from "../doc/formatCell";

describe("formatCell", () => {
  it("shows a number as the server sent it with the general format", () => {
    expect(formatCell({ t: "n", v: "12345678901234567890.10" }, undefined)).toBe("12345678901234567890.10");
  });

  it("applies decimals and thousands to a number", () => {
    expect(formatCell({ t: "n", v: "1234567.891" }, { kind: "number", decimals: 2, thousands: true })).toBe("1,234,567.89");
    expect(formatCell({ t: "n", v: "-0.10" }, { kind: "number", decimals: 1, thousands: false })).toBe("-0.1");
  });

  it("formats a number beyond 2^53 without going through a double", () => {
    expect(formatCell({ t: "n", v: "12345678901234567890.10" }, { kind: "number", decimals: 2, thousands: true })).toBe(
      "12,345,678,901,234,567,890.10",
    );
  });

  it("formats percent and currency", () => {
    expect(formatCell({ t: "n", v: "0.256" }, { kind: "percent", decimals: 1 })).toBe("25.6%");
    expect(formatCell({ t: "n", v: "1234.5" }, { kind: "currency", code: "USD", decimals: 2 })).toMatch(/\$1,234\.50/);
  });

  it("formats dates and timestamps with a pattern", () => {
    expect(formatCell({ t: "d", v: "2026-01-09" }, { kind: "date", pattern: "DD/MM/YYYY" })).toBe("09/01/2026");
    expect(formatCell({ t: "ts", v: "2026-12-22T07:45:00Z" }, { kind: "date", pattern: "YYYY-MM-DD" })).toBe("2026-12-22");
  });

  it("text shows the raw value, and a format that does not fit a type falls back to the plain text", () => {
    expect(formatCell({ t: "n", v: "007" }, { kind: "text" })).toBe("007");
    expect(formatCell({ t: "s", v: "abc" }, { kind: "number", decimals: 2, thousands: true })).toBe("abc");
    expect(formatCell({ t: "b", v: true }, undefined)).toBe("TRUE");
    expect(formatCell({ t: "null" }, { kind: "number", decimals: 2, thousands: true })).toBe("");
  });
});
