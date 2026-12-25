import { describe, expect, it } from "vitest";
import { canvasMeasure } from "./cellPaint";
import type { CellStyle } from "./types";

const st = (s: object): CellStyle => s as CellStyle;

// A canvas that counts its measureText calls; the cache must make the second pass over the same text free.
function fakeCanvas() {
  const ctx = { font: "", calls: 0, measureText(t: string) { ctx.calls += 1; return { width: t.length * 7 }; } };
  return ctx;
}
const opts = (ctx: ReturnType<typeof fakeCanvas>, extra: object = {}) => ({ baseFontPx: 13, fontFamily: "Inter", fallback: (t: string) => t.length, ctx: ctx as unknown as CanvasRenderingContext2D, ...extra });

describe("canvasMeasure cache", () => {
  it("measures a text once per font, however many frames ask", () => {
    const ctx = fakeCanvas();
    const m = canvasMeasure(opts(ctx));
    for (let frame = 0; frame < 50; frame++) for (const t of ["alpha", "beta", "gamma"]) m(t, st({}));
    expect(ctx.calls).toBe(3);
  });

  it("keeps the font apart: bold is a different measure", () => {
    const ctx = fakeCanvas();
    const m = canvasMeasure(opts(ctx));
    m("alpha", st({}));
    m("alpha", st({ b: true }));
    m("alpha", st({}));
    m("alpha", st({ b: true }));
    expect(ctx.calls).toBe(2);
  });

  it("is bounded: past the limit it drops entries instead of growing", () => {
    const ctx = fakeCanvas();
    const m = canvasMeasure(opts(ctx, { limit: 10 }));
    for (let i = 0; i < 25; i++) m(`t${i}`, st({}));
    expect(ctx.calls).toBe(25);
    ctx.calls = 0;
    m("t24", st({})); // the newest is still held
    expect(ctx.calls).toBe(0);
    m("t0", st({})); // the oldest went out with the clear
    expect(ctx.calls).toBe(1);
  });

  it("forgets everything when fonts finish loading", () => {
    const ctx = fakeCanvas();
    const target = new EventTarget();
    const m = canvasMeasure(opts(ctx, { fonts: target }));
    m("alpha", st({}));
    m("alpha", st({}));
    expect(ctx.calls).toBe(1);
    target.dispatchEvent(new Event("loadingdone"));
    m("alpha", st({}));
    expect(ctx.calls).toBe(2);
  });
});
