import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CellRange } from "@/api/generated/model";
import type { FormatViewRequest, FormatViewResponse } from "./condTypes";
import { FORMAT_MAX_CELLS, SETTLE_MS, splitArea, useFormatView, type UseFormatViewOptions } from "./useFormatView";

interface Call { body: FormatViewRequest; signal: AbortSignal; answer: (r: FormatViewResponse) => void; refuse: (e: unknown) => void }
let calls: Call[] = [];
const post: UseFormatViewOptions["post"] = (body, signal) => new Promise((answer, refuse) => calls.push({ body, signal, answer, refuse }));
const area = (r0: number, r1 = r0 + 19, c1 = 9): CellRange => ({ r0, c0: 0, r1, c1 });
const red = (rev: number, r = 0, c = 0): FormatViewResponse => ({ rev, styles: [{ fill: "#ff0000" }], cells: [[r, c, 0]], skipped: [] });
const base = { post, session: "s1", rev: 5, layout: 1, hasRules: true, area: area(0) as CellRange | null };
const mount = (more: Partial<typeof base> = {}) => renderHook((p: typeof base) => useFormatView(p), { initialProps: { ...base, ...more } });
const pass = (ms = SETTLE_MS) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const answer = (i: number, r: FormatViewResponse) => act(async () => calls[i]!.answer(r));

beforeEach(() => {
  calls = [];
  vi.useFakeTimers();
});
afterEach(() => vi.useRealTimers());

describe("useFormatView", () => {
  it("asks for the area on screen and gives each matched cell its style", async () => {
    const { result } = mount();
    await pass();
    expect(calls.map(c => c.body)).toEqual([{ session: "s1", range: area(0) }]);
    await answer(0, { rev: 5, styles: [{ fill: "#ff0000" }, { b: true }], cells: [[0, 3, 0], [4, 3, 1], [5, 3, 9]], skipped: [{ rule: "cf_1", reason: "masked" }] });
    expect(result.current.styleAt(0, 3)).toEqual({ fill: "#ff0000" });
    expect(result.current.styleAt(4, 3)).toEqual({ b: true });
    expect([result.current.styleAt(1, 1), result.current.styleAt(5, 3)]).toEqual([undefined, undefined]);
    expect(result.current.skipped).toEqual([{ rule: "cf_1", reason: "masked" }]);
  });

  it("no rules, or no area yet: nothing is asked; rules taken away take their colours with them", async () => {
    mount({ hasRules: false });
    mount({ area: null });
    await pass(1000);
    expect(calls).toHaveLength(0);
    const { result, rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, hasRules: false });
    expect(result.current.styleAt(0, 0)).toBeUndefined();
  });

  it("a fast scroll asks once, for where it ends", async () => {
    const { rerender } = mount();
    for (let r = 10; r <= 200; r += 10) {
      rerender({ ...base, area: area(r) });
      await pass(20);
    }
    await pass();
    expect(calls.map(c => c.body.range.r0)).toEqual([200]);
  });

  it("rendered again, or scrolled within what is known, it asks for nothing", async () => {
    const { rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, area: { ...area(0) }, post: (b, s) => post(b, s) });
    rerender({ ...base, area: area(5, 15) });
    await pass(1000);
    expect(calls).toHaveLength(1);
  });

  it("an answer of another revision is dropped, and the colours of before go with it", async () => {
    const { result, rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, rev: 6 });
    await pass();
    await answer(1, red(5, 1, 1));
    expect([result.current.styleAt(1, 1), result.current.styleAt(0, 0), result.current.failed]).toEqual([undefined, undefined, false]);
  });

  it("an edit asks again; the colours of before stay until the answer, and the late answer of before is not used", async () => {
    const { result, rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, rev: 6 });
    expect(result.current.styleAt(0, 0)).toBeDefined();
    await pass();
    rerender({ ...base, rev: 7 });
    expect(calls[1]!.signal.aborted).toBe(true);
    await pass();
    await answer(1, red(7, 9, 9));
    expect(result.current.styleAt(9, 9)).toBeUndefined();
    await answer(2, red(7, 2, 2));
    expect([result.current.styleAt(0, 0), result.current.styleAt(2, 2)]).toEqual([undefined, { fill: "#ff0000" }]);
  });

  it("an error leaves no colour of before, says so, and the next area asks again", async () => {
    const { result, rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, rev: 6 });
    await pass();
    await act(async () => calls[1]!.refuse(new Error("boom")));
    expect([result.current.styleAt(0, 0), result.current.failed]).toEqual([undefined, true]);
    rerender({ ...base, rev: 6, area: area(1) });
    await pass();
    await answer(2, red(6));
    expect([result.current.styleAt(0, 0) !== undefined, result.current.failed]).toEqual([true, false]);
  });

  it.each([["a new session", { session: "s2" }], ["moved rows or rules", { layout: 2 }]])("%s: the colours go at once, before any answer", async (_name, more) => {
    const { result, rerender } = mount();
    await pass();
    await answer(0, red(5));
    rerender({ ...base, ...more });
    expect(result.current.styleAt(0, 0)).toBeUndefined();
    await pass();
    expect(calls).toHaveLength(2);
  });

  it("an area over 5,000 cells is asked in parts, shown when all are there; one that fails fails the whole", async () => {
    const wide = { r0: 0, c0: 0, r1: 99, c1: 99 };
    const { result, rerender } = mount({ area: wide });
    await pass();
    expect(calls.map(c => c.body.range)).toEqual([{ r0: 0, c0: 0, r1: 49, c1: 99 }, { r0: 50, c0: 0, r1: 99, c1: 99 }]);
    await answer(0, red(5));
    expect(result.current.styleAt(0, 0)).toBeUndefined();
    await answer(1, red(5, 60, 1));
    expect([result.current.styleAt(0, 0), result.current.styleAt(60, 1)].every(s => s?.fill === "#ff0000")).toBe(true);
    rerender({ ...base, area: wide, rev: 6 });
    await pass();
    await act(async () => calls[2]!.refuse(new Error("boom")));
    expect(result.current.failed).toBe(true);
    expect(calls[3]!.signal.aborted).toBe(true);
    await answer(3, red(6, 60, 1));
    expect(result.current.styleAt(60, 1)).toBeUndefined();
  });

  it("leaving lets the call go", async () => {
    const { unmount } = mount();
    await pass();
    unmount();
    expect(calls[0]!.signal.aborted).toBe(true);
  });
});

describe("splitArea", () => {
  it.each([[{ r0: 0, c0: 0, r1: 49, c1: 99 }, 1], [{ r0: 0, c0: 0, r1: 50, c1: 99 }, 2], [{ r0: 10, c0: 3, r1: 900, c1: 701 }, 128]])("%j: every cell once, no part over the limit", (range, parts) => {
    const out = splitArea(range);
    const size = (a: CellRange) => (a.r1 - a.r0 + 1) * (a.c1 - a.c0 + 1);
    expect(out).toHaveLength(parts);
    expect(Math.max(...out.map(size))).toBeLessThanOrEqual(FORMAT_MAX_CELLS);
    expect(out.reduce((n, a) => n + size(a), 0)).toBe(size(range));
    expect(out.every((a, i) => i === 0 || a.r0 === out[i - 1]!.r1 + 1)).toBe(true);
  });

  it("values read without their revision: a later answer is theirs, an older one is not, and two that differ are neither", async () => {
    const wide = area(0, 999);
    const { result, rerender } = mount({ atLeast: true } as never);
    await pass();
    await answer(0, red(9));
    expect(result.current.styleAt(0, 0)).toEqual({ fill: "#ff0000" });
    rerender({ ...base, atLeast: true, read: 1 } as never);
    await pass();
    await answer(1, red(4));
    expect(result.current.styleAt(0, 0)).toBeUndefined();
    rerender({ ...base, atLeast: true, read: 2, area: wide } as never);
    await pass();
    expect(calls).toHaveLength(4);
    await answer(2, red(6));
    await answer(3, red(7));
    expect(result.current.styleAt(0, 0)).toBeUndefined();
  });

  it("cells beside the area are asked for with it, and again when they change", async () => {
    const beside = { r0: 0, c0: 0, r1: 19, c1: 1 };
    const right = { r0: 0, c0: 12, r1: 19, c1: 20 };
    const { result, rerender } = mount({ area: right, also: [beside] } as never);
    await pass();
    expect(calls.map(c => c.body.range)).toEqual([right, beside]);
    await answer(0, red(5, 0, 12));
    await answer(1, red(5));
    expect([result.current.styleAt(0, 0), result.current.styleAt(0, 12)]).toEqual([{ fill: "#ff0000" }, { fill: "#ff0000" }]);
    rerender({ ...base, area: right, also: [{ ...beside }] } as never);
    await pass();
    expect(calls).toHaveLength(2);
    rerender({ ...base, area: right, also: [{ ...beside, c1: 3 }] } as never);
    await pass();
    expect(calls).toHaveLength(4);
  });

  it("Retry asks again after a failure, for the same cells", async () => {
    const { result } = mount();
    await pass();
    await act(async () => calls[0]!.refuse(new Error("no")));
    expect(result.current.failed).toBe(true);
    act(() => result.current.retry());
    await pass();
    await answer(1, red(5));
    expect([result.current.failed, result.current.styleAt(0, 0)]).toEqual([false, { fill: "#ff0000" }]);
  });
});
