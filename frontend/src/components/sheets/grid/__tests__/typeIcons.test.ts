import { describe, expect, it } from "vitest";
import type { ColumnType } from "@/api/generated/model";
import { drawTypeIcon, TYPE_ICON_WIDTH } from "../typeIcons";

function recorder() {
  const calls: string[] = [];
  const ctx = new Proxy(
    {},
    {
      get: (_t, name: string) => (name === "measureText" ? () => ({ width: 8 }) : (...args: unknown[]) => void calls.push(`${name}(${args.join(",")})`)),
      set: () => true,
    },
  ) as unknown as CanvasRenderingContext2D;
  return { ctx, calls };
}

describe("drawTypeIcon", () => {
  it("draws text glyphs for numbers and text", () => {
    const n = recorder();
    drawTypeIcon(n.ctx, "n", 10, 30);
    expect(n.calls.some(c => c.startsWith("fillText(#"))).toBe(true);
    const s = recorder();
    drawTypeIcon(s.ctx, "s", 10, 30);
    expect(s.calls.some(c => c.startsWith("fillText(Aa"))).toBe(true);
  });

  it.each<ColumnType>(["b", "d", "ts"])("draws %s as strokes, never as a text glyph", type => {
    const r = recorder();
    drawTypeIcon(r.ctx, type, 10, 30);
    expect(r.calls.some(c => c.startsWith("stroke("))).toBe(true);
    expect(r.calls.some(c => c.startsWith("fillText("))).toBe(false);
  });

  it("date and timestamp draw differently", () => {
    const d = recorder();
    const ts = recorder();
    drawTypeIcon(d.ctx, "d", 10, 30);
    drawTypeIcon(ts.ctx, "ts", 10, 30);
    expect(d.calls.join("|")).not.toBe(ts.calls.join("|"));
    expect(ts.calls.some(c => c.startsWith("arc("))).toBe(true);
  });

  it("reports one width for every type so titles line up", () => {
    expect(TYPE_ICON_WIDTH).toBeGreaterThanOrEqual(14);
  });
});
