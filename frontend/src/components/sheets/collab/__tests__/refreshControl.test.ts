import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRefreshControl, type RefreshKind } from "../refreshControl";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

function setup(opts: { readMs?: number; minMs?: number; random?: () => number } = {}) {
  const calls: { kind: RefreshKind; at: number }[] = [];
  const t0 = Date.now();
  const control = createRefreshControl({
    run: async kind => {
      calls.push({ kind, at: Date.now() - t0 });
      if (opts.readMs) await new Promise(r => setTimeout(r, opts.readMs));
    },
    minMs: () => opts.minMs ?? 1000,
    random: opts.random ?? (() => 0.5),
  });
  return { calls, control };
}

describe("refresh control (spec §6.2 cost control)", () => {
  it("20 events in one second give one read at once and one last read, never twenty", async () => {
    const { calls, control } = setup();
    for (let i = 0; i < 20; i++) {
      control.request("cells");
      await vi.advanceTimersByTimeAsync(45);
    }
    expect(calls).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(5000);
    expect(calls).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(calls).toHaveLength(2);
  });

  it("a quiet control reads once for one event and not again", async () => {
    const { calls, control } = setup();
    control.request("cells");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(calls).toHaveLength(1);
  });

  it("a read that took 2 s keeps the next one at least 8 s (4× the last) after it ended", async () => {
    const { calls, control } = setup({ readMs: 2000 });
    control.request("cells");
    await vi.advanceTimersByTimeAsync(10);
    control.request("cells");
    await vi.advanceTimersByTimeAsync(2000); // the first read ends at 2000
    await vi.advanceTimersByTimeAsync(7900);
    expect(calls).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(200);
    expect(calls).toHaveLength(2);
    expect(calls[1]!.at).toBeGreaterThanOrEqual(2000 + 8000);
  });

  it("the pause of a fast read is refresh_min_ms with up to 20% jitter, from the server's value of that moment", async () => {
    const low = setup({ random: () => 0 });
    low.control.request("cells");
    await vi.advanceTimersByTimeAsync(0);
    low.control.request("cells");
    await vi.advanceTimersByTimeAsync(799);
    expect(low.calls).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(2);
    expect(low.calls).toHaveLength(2);

    const high = setup({ random: () => 1, minMs: 3000 });
    high.control.request("cells");
    await vi.advanceTimersByTimeAsync(0);
    high.control.request("cells");
    await vi.advanceTimersByTimeAsync(3599);
    expect(high.calls).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(2);
    expect(high.calls).toHaveLength(2);
  });

  it("the newest need wins: a reopen asked while a cells read runs or waits is the one that runs last", async () => {
    const { calls, control } = setup({ readMs: 100 });
    control.request("cells");
    await vi.advanceTimersByTimeAsync(10);
    control.request("reopen");
    control.request("cells");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(calls.map(c => c.kind)).toEqual(["cells", "reopen"]);
  });

  it("a failed read does not stop the next one", async () => {
    const calls: number[] = [];
    const control = createRefreshControl({
      run: async () => {
        calls.push(calls.length);
        if (calls.length === 1) throw new Error("network");
      },
      minMs: () => 1000,
      random: () => 0.5,
    });
    control.request("cells");
    await vi.advanceTimersByTimeAsync(0);
    control.request("cells");
    await vi.advanceTimersByTimeAsync(5000);
    expect(calls).toHaveLength(2);
  });

  it("dispose drops what waits and reads nothing more", async () => {
    const { calls, control } = setup();
    control.request("cells");
    await vi.advanceTimersByTimeAsync(0);
    control.request("cells");
    control.dispose();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(calls).toHaveLength(1);
    control.request("cells");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(calls).toHaveLength(1);
  });
});
