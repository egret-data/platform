import { describe, expect, it } from "vitest";
import { readZoom, writeZoom, ZOOM_KEY } from "../zoom";

const store = (value: string | null) => ({ getItem: (k: string) => (k === ZOOM_KEY ? value : null) });

describe("zoom storage", () => {
  it("reads a stored level", () => {
    expect(readZoom(store("150"))).toBe(150);
    expect(readZoom(store("50"))).toBe(50);
  });

  it.each([null, "", "abc", "110", "0", "-100", "1e3"])("falls back to 100 for %j", value => {
    expect(readZoom(store(value))).toBe(100);
  });

  it("falls back to 100 when storage throws", () => {
    expect(readZoom({ getItem: () => { throw new Error("blocked"); } })).toBe(100);
  });

  it("writes the level, and a blocked storage does not throw", () => {
    const saved = new Map<string, string>();
    writeZoom(200, { setItem: (k, v) => saved.set(k, v) });
    expect(saved.get(ZOOM_KEY)).toBe("200");
    expect(() => writeZoom(75, { setItem: () => { throw new Error("full"); } })).not.toThrow();
  });
});
