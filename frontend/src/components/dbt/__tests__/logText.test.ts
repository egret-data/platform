import { describe, expect, it } from "vitest";
import { capTail, MAX_LOG_LINES, stripAnsi } from "../logText";
import { retryDelay } from "../studio/useInvocationLogs";

describe("log text", () => {
  it("strips ANSI colour codes", () => {
    expect(stripAnsi("\u001b[32mOK\u001b[0m created \u001b[1;31mview\u001b[0m")).toBe("OK created view");
    expect(stripAnsi("plain")).toBe("plain");
  });
  it("keeps the newest lines", () => {
    const lines = Array.from({ length: MAX_LOG_LINES + 10 }, (_, i) => i);
    const kept = capTail(lines);
    expect(kept).toHaveLength(MAX_LOG_LINES);
    expect(kept[0]).toBe(10);
    expect(capTail([1, 2, 3], 5)).toEqual([1, 2, 3]);
  });
  it("backs off from 1s and stops growing at 30s", () => {
    expect([0, 1, 2, 3].map(retryDelay)).toEqual([1000, 2000, 4000, 8000]);
    expect(retryDelay(10)).toBe(30_000);
  });
});
