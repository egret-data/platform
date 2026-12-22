import { describe, expect, it } from "vitest";
import { marqueeRegion, reduceMarquee, type Marquee } from "./marquee";

const range = { r0: 1, c0: 1, r1: 2, c1: 3 };

describe("copy and cut marquee", () => {
  it("Ctrl+X draws a cut marquee that ends after one paste", () => {
    let m: Marquee = reduceMarquee(null, { type: "cut", tab: "plan", range });
    expect(m).toEqual({ kind: "cut", tab: "plan", range });
    m = reduceMarquee(m, { type: "pasted" });
    expect(m).toBeNull();
  });

  it("a copy marquee stays for repeated pastes", () => {
    let m: Marquee = reduceMarquee(null, { type: "copy", tab: "plan", range });
    m = reduceMarquee(m, { type: "pasted" });
    m = reduceMarquee(m, { type: "pasted" });
    expect(m).toEqual({ kind: "copy", tab: "plan", range });
  });

  it("Esc clears either marquee", () => {
    expect(reduceMarquee({ kind: "copy", tab: "plan", range }, { type: "escape" })).toBeNull();
    expect(reduceMarquee({ kind: "cut", tab: "plan", range }, { type: "escape" })).toBeNull();
  });

  it("typing into a cell clears it", () => {
    expect(reduceMarquee({ kind: "copy", tab: "plan", range }, { type: "edited" })).toBeNull();
  });

  it("draws a dashed region only on its own tab", () => {
    expect(marqueeRegion({ kind: "copy", tab: "plan", range }, "plan", "#1a73e8")).toEqual({
      color: "#1a73e8",
      range: { x: 1, y: 1, width: 3, height: 2 },
      style: "dashed",
    });
    expect(marqueeRegion({ kind: "copy", tab: "plan", range }, "other", "#1a73e8")).toBeUndefined();
    expect(marqueeRegion(null, "plan", "#1a73e8")).toBeUndefined();
  });
});
