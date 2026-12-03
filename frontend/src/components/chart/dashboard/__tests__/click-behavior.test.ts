import { describe, it, expect } from "vitest";
import { resolveClick } from "../click-behavior";
import type { DashboardParameter } from "@/api/dashboards";
import type { DrillContext } from "@/components/chart/drill";

const ctx: DrillContext = { dims: [{ col: "region", value: "EU" }, { col: "status", value: "paid" }] };
const params: DashboardParameter[] = [
  { id: "pr", name: "Region", slug: "region", type: "text", operator: "is" },
  { id: "ps", name: "Status", slug: "stat", type: "category", operator: "is" },
];

describe("resolveClick", () => {
  it("menu when no click behaviour", () => {
    expect(resolveClick(undefined, ctx, params, {})).toEqual({ kind: "menu", ctx });
    expect(resolveClick({ type: "menu" }, ctx, params, {})).toEqual({ kind: "menu", ctx });
  });

  it("crossfilter resolves each mapped column to its parameter slug", () => {
    const cb = { type: "crossfilter" as const, parameterMapping: { pr: "region", ps: "status" } };
    expect(resolveClick(cb, ctx, params, {}).kind).toBe("crossfilter");
    const r = resolveClick(cb, ctx, params, {}) as { kind: "crossfilter"; sets: { slug: string; value: unknown }[] };
    expect(r.sets).toEqual([{ slug: "region", value: "EU" }, { slug: "stat", value: "paid" }]);
  });

  it("crossfilter skips a parameter whose mapped column was not clicked", () => {
    const cb = { type: "crossfilter" as const, parameterMapping: { pr: "missing" } };
    const r = resolveClick(cb, ctx, params, {}) as { kind: "crossfilter"; sets: unknown[] };
    expect(r.sets).toEqual([]);
  });

  it("url interpolates {{column}}, {{value}}, and {{slug}}, then guards http(s)", () => {
    const cb = { type: "url" as const, template: "https://x.com/{{region}}?v={{value}}&from={{stat}}" };
    const r = resolveClick(cb, ctx, params, { stat: "open" }) as { kind: "url"; href: string | null };
    expect(r.href).toBe("https://x.com/EU?v=EU&from=open");
  });

  it("url rejects a non-http(s) result (XSS guard)", () => {
    const cb = { type: "url" as const, template: "javascript:alert({{region}})" };
    const r = resolveClick(cb, ctx, params, {}) as { kind: "url"; href: string | null };
    expect(r.href).toBeNull();
  });

  describe("url encoding (KI-071)", () => {
    const tricky = "a b&c=d#e";
    const enc = encodeURIComponent(tricky);
    const href = (template: string, c: DrillContext, values: Record<string, unknown> = {}, ps = params) =>
      (resolveClick({ type: "url", template }, c, ps, values) as { kind: "url"; href: string | null }).href;

    it("encodes {{value}} and {{column}}", () => {
      const c: DrillContext = { dims: [{ col: "region", value: tricky }] };
      expect(href("https://x.com/s?a={{value}}&b={{region}}", c)).toBe(`https://x.com/s?a=${enc}&b=${enc}`);
    });

    it("encodes / ? % and unicode", () => {
      const c: DrillContext = { dims: [{ col: "region", value: "a/b?c%d é" }] };
      expect(href("https://x.com/{{value}}", c)).toBe("https://x.com/a%2Fb%3Fc%25d%20%C3%A9");
    });

    it("encodes dashboard parameter values", () => {
      expect(href("https://x.com/?s={{stat}}", ctx, { stat: tricky })).toBe(`https://x.com/?s=${enc}`);
    });

    it("encodes an array parameter value as its comma-joined text", () => {
      expect(href("https://x.com/?s={{stat}}", ctx, { stat: ["a b", "c&d"] })).toBe(
        `https://x.com/?s=${encodeURIComponent("a b, c&d")}`,
      );
    });

    it("an inserted value cannot change the scheme or smuggle a placeholder", () => {
      const c: DrillContext = { dims: [{ col: "region", value: "https://evil.com" }, { col: "x", value: "{{stat}}" }] };
      expect(href("{{value}}", c)).toBeNull();
      expect(href("https://x.com/?q={{x}}", c, { stat: "SECRET" })).toBe("https://x.com/?q=%7B%7Bstat%7D%7D");
    });
  });
});
