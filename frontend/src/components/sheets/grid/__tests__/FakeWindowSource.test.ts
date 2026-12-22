import { describe, expect, it, vi } from "vitest";
import {
  COLUMNS,
  FakeWindowSource,
  MAX_LATENCY_MS,
  MIN_LATENCY_MS,
  TOTAL_ROWS,
  fakeCell,
} from "../source/FakeWindowSource.js";

const fastSource = () => new FakeWindowSource({ minLatencyMs: 5, maxLatencyMs: 10 });

describe("FakeWindowSource", () => {
  it("exposes 12 columns for 100,000,000 rows and the 50-300 ms latency defaults", () => {
    expect(TOTAL_ROWS).toBe(100_000_000);
    expect(COLUMNS).toHaveLength(12);
    expect(MIN_LATENCY_MS).toBe(50);
    expect(MAX_LATENCY_MS).toBe(300);
    const source = new FakeWindowSource();
    expect(source.rowCount()).toBe(TOTAL_ROWS);
    expect(source.columns).toEqual(COLUMNS);
    expect(source.columns.map(c => c.id)).toContain("l_orderkey");
    expect(source.columns.map(c => c.id)).toContain("l_comment");
  });

  it("returns undefined until a window loads, then derives cells from the row number", async () => {
    const source = fastSource();
    expect(source.peek(1234, 0)).toBeUndefined();
    await source.ensure(1200, 200);
    for (const row of [1200, 1201, 1234, 1399]) {
      for (let col = 0; col < COLUMNS.length; col++) {
        expect(source.peek(row, col)).toEqual(fakeCell(row, col));
      }
    }
    expect(source.peek(1199, 0)).toBeUndefined();
    expect(source.peek(1400, 0)).toBeUndefined();
    expect(source.peek(1200, 0)).not.toEqual(source.peek(1201, 0));
    expect(fakeCell(1200, 0)).toEqual(fakeCell(1200, 0));
  });

  it("never returns or emits rows outside [0, total)", async () => {
    const source = fastSource();
    const events: { from: number; to: number }[] = [];
    source.subscribe(e => events.push(e));

    expect(source.peek(-1, 0)).toBeUndefined();
    expect(source.peek(TOTAL_ROWS, 0)).toBeUndefined();
    expect(source.peek(0, -1)).toBeUndefined();
    expect(source.peek(0, COLUMNS.length)).toBeUndefined();

    await source.ensure(-5, 10);
    expect(source.peek(0, 0)).toEqual(fakeCell(0, 0));
    expect(source.peek(4, 0)).toEqual(fakeCell(4, 0));
    expect(source.peek(5, 0)).toBeUndefined();

    await source.ensure(TOTAL_ROWS - 5, 200);
    expect(source.peek(TOTAL_ROWS - 1, 0)).toEqual(fakeCell(TOTAL_ROWS - 1, 0));
    expect(source.peek(TOTAL_ROWS, 0)).toBeUndefined();

    const eventCount = events.length;
    await source.ensure(TOTAL_ROWS + 50, 10);
    await source.ensure(0, 0);
    expect(events.length).toBe(eventCount);

    for (const event of events) {
      expect(event.from).toBeGreaterThanOrEqual(0);
      expect(event.to).toBeLessThanOrEqual(TOTAL_ROWS);
      expect(event.to).toBeGreaterThan(event.from);
    }
  });

  it("drops aborted requests: rejects with AbortError, caches nothing, notifies nobody", async () => {
    const source = new FakeWindowSource({ minLatencyMs: 40, maxLatencyMs: 40 });
    const onChange = vi.fn();
    source.subscribe(onChange);

    const controller = new AbortController();
    const pending = source.ensure(500, 200, controller.signal);
    controller.abort();
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
    await new Promise(resolve => setTimeout(resolve, 60));
    expect(source.peek(500, 0)).toBeUndefined();
    expect(onChange).not.toHaveBeenCalled();

    const alreadyAborted = new AbortController();
    alreadyAborted.abort();
    await expect(source.ensure(800, 200, alreadyAborted.signal)).rejects.toMatchObject({ name: "AbortError" });
    await new Promise(resolve => setTimeout(resolve, 60));
    expect(source.peek(800, 0)).toBeUndefined();
    expect(onChange).not.toHaveBeenCalled();
  });

  it("notifies subscribers with half-open row ranges and stops after unsubscribe", async () => {
    const source = fastSource();
    const onChange = vi.fn();
    const unsubscribe = source.subscribe(onChange);

    await source.ensure(100, 200);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ from: 100, to: 300 });

    unsubscribe();
    await source.ensure(1000, 200);
    expect(onChange).toHaveBeenCalledTimes(1);
  });

  it("honours injected latency between the configured bounds", async () => {
    const source = new FakeWindowSource({ minLatencyMs: 20, maxLatencyMs: 25 });
    const started = performance.now();
    await source.ensure(0, 10);
    expect(performance.now() - started).toBeGreaterThanOrEqual(18);
    expect(performance.now() - started).toBeLessThan(1000);
  });

  it("records actual elapsed latency for each batch rather than the configured delay", async () => {
    const originalSetTimeout = globalThis.setTimeout;
    try {
      vi.stubGlobal("setTimeout", ((handler: TimerHandler) => {
        if (typeof handler === "function") handler();
        return 0 as unknown as ReturnType<typeof setTimeout>;
      }) as unknown as typeof setTimeout);
      const source = new FakeWindowSource({ minLatencyMs: 100, maxLatencyMs: 100, random: () => 0 });
      await source.ensure(0, 10);
      const stats = source.latencyStats();
      expect(stats.samples).toBe(1);
      expect(stats.observedMinMs).not.toBeNull();
      expect(stats.observedMinMs ?? Infinity).toBeLessThan(50);
      expect(stats.observedMaxMs ?? Infinity).toBeLessThan(50);
    } finally {
      vi.unstubAllGlobals();
      globalThis.setTimeout = originalSetTimeout;
    }
  });

  it("serves concurrent overlapping ensures without emitting twice for the same window", async () => {
    const source = new FakeWindowSource({ minLatencyMs: 10, maxLatencyMs: 10 });
    const onChange = vi.fn();
    source.subscribe(onChange);
    await Promise.all([source.ensure(0, 200), source.ensure(0, 200), source.ensure(100, 100)]);
    expect(source.peek(0, 0)).toEqual(fakeCell(0, 0));
    expect(source.peek(199, 0)).toEqual(fakeCell(199, 0));
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ from: 0, to: 200 });
  });
});
