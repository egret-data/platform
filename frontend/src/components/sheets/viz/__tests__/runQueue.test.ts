import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { BUSY_TEXT, RETRY_DELAYS_MS, RunQueueBusyError, createRunQueue, type RunPriority } from "../runQueue";

/** A run the test settles by hand; it records when it was called and whether its signal was aborted. */
interface Pending { key: string; signal: AbortSignal; resolve: (v: unknown) => void; reject: (e: unknown) => void }
let calls: Pending[] = [];
function job(key: string) {
  return (signal: AbortSignal) => new Promise<unknown>((resolve, reject) => {
    calls.push({ key, signal, resolve, reject });
    signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
  });
}
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };
const busy = () => new ApiError(429, "Too many runs", "too_many_runs");
const settled = <T,>(p: Promise<T>) => p.then(v => ({ ok: true as const, v }), (e: unknown) => ({ ok: false as const, e }));

beforeEach(() => { calls = []; });
afterEach(() => { vi.useRealTimers(); });

describe("createRunQueue", () => {
  it("thirty_charts_use_three_runs", async () => {
    const q = createRunQueue({ max: 3 });
    const order: string[] = [];
    let inFlight = 0;
    let peak = 0;
    const tracked = (key: string) => async (signal: AbortSignal) => {
      order.push(key);
      inFlight += 1;
      peak = Math.max(peak, inFlight);
      await job(key)(signal).finally(() => { inFlight -= 1; });
    };
    const all: Promise<unknown>[] = [];
    for (let i = 0; i < 30; i++) {
      const p: RunPriority = i % 2 === 0 ? "near" : "visible";
      all.push(q.enqueue(`c${i}`, p, tracked(`c${i}`)));
    }
    all.push(q.enqueue("editor", "editor", tracked("editor")));
    // The first three started at once, in the order they were asked.
    expect(order).toEqual(["c0", "c1", "c2"]);
    while (calls.length > 0) {
      expect(peak).toBeLessThanOrEqual(3);
      calls.shift()!.resolve(null);
      await flush();
    }
    await Promise.all(all);
    expect(peak).toBe(3);
    const rest = order.slice(3);
    // The editor goes first, then every visible chart in order, then the near ones in order.
    expect(rest[0]).toBe("editor");
    const visible = rest.filter(k => Number(k.slice(1)) % 2 === 1);
    const near = rest.filter(k => k !== "editor" && Number(k.slice(1)) % 2 === 0);
    expect(rest).toEqual(["editor", ...visible, ...near]);
    expect(visible).toEqual([...visible].sort((a, b) => Number(a.slice(1)) - Number(b.slice(1))));
    expect(near).toEqual([...near].sort((a, b) => Number(a.slice(1)) - Number(b.slice(1))));
  });

  it("holds the place until the run settles", async () => {
    const q = createRunQueue({ max: 3 });
    for (const k of ["a", "b", "c", "d"]) void q.enqueue(k, "visible", job(k));
    await flush();
    expect(calls.map(c => c.key)).toEqual(["a", "b", "c"]);
    await flush();
    expect(calls).toHaveLength(3);
    calls[1]!.resolve("ok");
    await flush();
    expect(calls.map(c => c.key)).toEqual(["a", "b", "c", "d"]);
  });

  it("a raised priority moves a waiting chart up", async () => {
    const q = createRunQueue({ max: 1 });
    void q.enqueue("a", "visible", job("a"));
    void q.enqueue("b", "near", job("b"));
    void q.enqueue("c", "near", job("c"));
    q.setPriority("c", "visible");
    calls[0]!.resolve(null);
    await flush();
    expect(calls.map(c => c.key)).toEqual(["a", "c"]);
  });

  it("retries a busy server after 1, 2 and 4 s, then says the busy sentence", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const run = vi.fn(async () => { throw busy(); });
    const result = settled(q.enqueue("a", "visible", run));
    await flush();
    expect(run).toHaveBeenCalledTimes(1);
    for (const [i, ms] of RETRY_DELAYS_MS.entries()) {
      await vi.advanceTimersByTimeAsync(ms - 1);
      expect(run).toHaveBeenCalledTimes(i + 1);
      await vi.advanceTimersByTimeAsync(1);
      expect(run).toHaveBeenCalledTimes(i + 2);
    }
    const r = await result;
    expect(RETRY_DELAYS_MS).toEqual([1000, 2000, 4000]);
    expect(r.ok).toBe(false);
    expect((r as { e: unknown }).e).toBeInstanceOf(RunQueueBusyError);
    expect((r as { e: Error }).e.message).toBe(BUSY_TEXT);
    expect(BUSY_TEXT).toBe("Too many charts are loading. Try again.");
  });

  it("a retry that succeeds answers", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const run = vi.fn().mockRejectedValueOnce(busy()).mockResolvedValueOnce("rows");
    const p = q.enqueue("a", "visible", run);
    await vi.advanceTimersByTimeAsync(1000);
    await expect(p).resolves.toBe("rows");
  });

  it("jitter only lengthens the wait, by at most a quarter", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0.999 });
    const run = vi.fn(async () => { throw busy(); });
    void settled(q.enqueue("a", "visible", run));
    await flush();
    await vi.advanceTimersByTimeAsync(1000);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(250);
    expect(run).toHaveBeenCalledTimes(2);
    q.close();
  });

  it.each([
    ["403", new ApiError(403, "No access", "source_forbidden")],
    ["a 429 that is not too_many_runs", new ApiError(429, "Slow down", "rate_limited")],
    ["500", new ApiError(500, "Boom")],
    ["going offline", new TypeError("Failed to fetch")],
  ])("does not retry %s", async (_label, error) => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const run = vi.fn(async () => { throw error; });
    const r = await settled(q.enqueue("a", "visible", run));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(run).toHaveBeenCalledTimes(1);
    expect(r).toEqual({ ok: false, e: error });
  });

  it("a run that throws synchronously fails and frees its place", async () => {
    const q = createRunQueue({ max: 1 });
    const r = settled(q.enqueue("a", "visible", () => { throw new Error("sync"); }));
    void q.enqueue("b", "visible", job("b"));
    expect(await r).toEqual({ ok: false, e: new Error("sync") });
    await flush();
    expect(calls.map(c => c.key)).toEqual(["b"]);
  });

  it("cancelling a waiting chart never calls the server", async () => {
    const q = createRunQueue({ max: 1 });
    void q.enqueue("a", "visible", job("a"));
    const run = vi.fn(job("b"));
    const b = settled(q.enqueue("b", "visible", run));
    q.cancel("b");
    const r = await b;
    expect(r.ok).toBe(false);
    expect((r as { e: Error }).e.name).toBe("AbortError");
    calls[0]!.resolve(null);
    await flush();
    expect(run).not.toHaveBeenCalled();
  });

  it("cancelling a running chart aborts it and frees the place at once", async () => {
    const q = createRunQueue({ max: 1 });
    const a = settled(q.enqueue("a", "visible", job("a")));
    void q.enqueue("b", "visible", job("b"));
    const first = calls[0]!;
    // The aborted run never settles here: the place must not wait for it.
    first.signal.addEventListener("abort", () => undefined);
    q.cancel("a");
    expect(first.signal.aborted).toBe(true);
    expect(calls.map(c => c.key)).toEqual(["a", "b"]);
    expect((await a).ok).toBe(false);
  });

  it("cancelling during a retry wait stops the retries", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const run = vi.fn(async () => { throw busy(); });
    const r = settled(q.enqueue("a", "visible", run));
    await flush();
    q.cancel("a");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(run).toHaveBeenCalledTimes(1);
    expect(((await r) as { e: Error }).e.name).toBe("AbortError");
  });

  it("a run waiting to retry gives its place back while it sleeps", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const a = vi.fn().mockRejectedValueOnce(busy()).mockResolvedValueOnce("a rows");
    const pa = q.enqueue("a", "visible", a);
    void q.enqueue("b", "visible", job("b"));
    await flush();
    // a sleeps 1 s: b takes the place at once instead of waiting about 8.75 s at worst.
    expect(calls.map(c => c.key)).toEqual(["b"]);
    await vi.advanceTimersByTimeAsync(1000);
    // a is awake but b still holds the only place.
    expect(a).toHaveBeenCalledTimes(1);
    calls[0]!.resolve(null);
    await flush();
    expect(a).toHaveBeenCalledTimes(2);
    await expect(pa).resolves.toBe("a rows");
  });

  it("a run back from its retry wait keeps its place by priority", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const order: string[] = [];
    const tracked = (key: string, first?: unknown) => {
      let n = 0;
      return (signal: AbortSignal) => {
        order.push(key);
        if (n++ === 0 && first !== undefined) return Promise.reject(first);
        return job(key)(signal);
      };
    };
    void q.enqueue("a", "visible", tracked("a", busy()));
    void q.enqueue("b", "near", tracked("b"));
    void q.enqueue("c", "visible", tracked("c"));
    void q.enqueue("d", "near", tracked("d"));
    await flush();
    // a sleeps; c (visible) takes the place before the near ones.
    expect(order).toEqual(["a", "c"]);
    // f is asked while a sleeps: a was asked first, so a keeps the earlier spot.
    void q.enqueue("f", "visible", tracked("f"));
    await vi.advanceTimersByTimeAsync(1000);
    void q.enqueue("e", "editor", tracked("e"));
    calls.find(c => c.key === "c")!.resolve(null);
    await flush();
    // The editor first; then a, asked before f at the same priority; then the near ones in order.
    for (const key of ["e", "a", "f", "b", "d"]) {
      expect(order.at(-1)).toBe(key);
      calls.find(c => c.key === key)!.resolve(null);
      await flush();
    }
    expect(order).toEqual(["a", "c", "e", "a", "f", "b", "d"]);
  });

  it("a sleeping run can be moved up while it waits", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const a = vi.fn().mockRejectedValueOnce(busy()).mockImplementationOnce(job("a"));
    void q.enqueue("a", "near", a);
    await flush();
    void q.enqueue("b", "visible", job("b"));
    void q.enqueue("c", "visible", job("c"));
    await flush();
    q.setPriority("a", "editor");
    await vi.advanceTimersByTimeAsync(1000);
    calls[0]!.resolve(null);
    await flush();
    // Near would lose to c; moved up to the editor's priority, a runs first.
    expect(calls.map(c => c.key)).toEqual(["b", "a"]);
  });

  it("a new draft joins a run back from its retry wait: the draft is what runs, and both callers get it", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const old = vi.fn().mockRejectedValueOnce(busy()).mockResolvedValueOnce("old rows");
    const pOld = q.enqueue("a", "visible", old);
    void q.enqueue("b", "visible", job("b"));
    await flush();
    await vi.advanceTimersByTimeAsync(1000);
    const draft = vi.fn(async () => "new rows");
    const pNew = q.enqueue("a", "visible", draft);
    calls[0]!.resolve(null);
    await expect(pOld).resolves.toBe("new rows");
    await expect(pNew).resolves.toBe("new rows");
    expect(old).toHaveBeenCalledOnce();
    expect(draft).toHaveBeenCalledOnce();
  });

  it("asking the same key while its run sleeps before a retry joins it: no second run, the newest draft runs once", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const runs: string[] = [];
    const old = vi.fn(async () => {
      runs.push("old");
      if (runs.length === 1) throw busy();
      return "old rows";
    });
    const pOld = q.enqueue("a", "visible", old);
    await flush();
    // a sleeps 1 s after the busy answer; the same chart is asked again (a new draft) meanwhile.
    const draft = vi.fn(async () => {
      runs.push("new");
      return "new rows";
    });
    const pNew = q.enqueue("a", "visible", draft);
    await flush();
    expect(runs).toEqual(["old"]);
    await vi.advanceTimersByTimeAsync(1000);
    await expect(pOld).resolves.toBe("new rows");
    await expect(pNew).resolves.toBe("new rows");
    expect(runs).toEqual(["old", "new"]);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(runs).toEqual(["old", "new"]);
  });

  it("a caller that drops out of a sleeping run it joined does not cancel the others", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 3, jitter: () => 0 });
    const first = new AbortController();
    const old = vi.fn().mockRejectedValueOnce(busy());
    const pOld = settled(q.enqueue("a", "visible", old, first.signal));
    await flush();
    const draft = vi.fn(async () => "new rows");
    const pNew = q.enqueue("a", "visible", draft);
    first.abort();
    expect(((await pOld) as { e: Error }).e.name).toBe("AbortError");
    await vi.advanceTimersByTimeAsync(1000);
    await expect(pNew).resolves.toBe("new rows");
    expect(draft).toHaveBeenCalledOnce();
  });

  it("joining a sleeping run keeps its place given back: another chart still runs during the sleep", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const old = vi.fn().mockRejectedValueOnce(busy());
    const pOld = q.enqueue("a", "visible", old);
    await flush();
    const draft = vi.fn(async () => "new rows");
    const pNew = q.enqueue("a", "visible", draft);
    void q.enqueue("b", "visible", job("b"));
    await flush();
    // The joined ask did not take the free place back: b runs at once while a sleeps.
    expect(calls.map(c => c.key)).toEqual(["b"]);
    expect(draft).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1000);
    expect(draft).not.toHaveBeenCalled();
    calls[0]!.resolve(null);
    await expect(pOld).resolves.toBe("new rows");
    await expect(pNew).resolves.toBe("new rows");
    expect(draft).toHaveBeenCalledOnce();
  });

  it("cancelling a sleeping run never runs it again and frees no place twice", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const a = vi.fn(async () => { throw busy(); });
    const r = settled(q.enqueue("a", "visible", a));
    await flush();
    q.cancel("a");
    expect(((await r) as { e: Error }).e.name).toBe("AbortError");
    void q.enqueue("b", "visible", job("b"));
    void q.enqueue("c", "visible", job("c"));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(a).toHaveBeenCalledTimes(1);
    // Still one place: c waits for b.
    expect(calls.map(c => c.key)).toEqual(["b"]);
  });

  it("closing while a run sleeps never runs it again", async () => {
    vi.useFakeTimers();
    const q = createRunQueue({ max: 1, jitter: () => 0 });
    const a = vi.fn(async () => { throw busy(); });
    const r = settled(q.enqueue("a", "visible", a));
    await flush();
    q.close();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(a).toHaveBeenCalledTimes(1);
    expect((await r).ok).toBe(false);
  });

  it("a run that settles normally removes its callers' abort listeners", async () => {
    const q = createRunQueue({ max: 1 });
    const c1 = new AbortController();
    const c2 = new AbortController();
    const add1 = vi.spyOn(c1.signal, "addEventListener");
    const remove1 = vi.spyOn(c1.signal, "removeEventListener");
    const remove2 = vi.spyOn(c2.signal, "removeEventListener");
    const p1 = q.enqueue("a", "visible", async () => "ok", c1.signal);
    await expect(p1).resolves.toBe("ok");
    expect(add1).toHaveBeenCalledWith("abort", expect.any(Function), expect.anything());
    expect(remove1).toHaveBeenCalledWith("abort", add1.mock.calls[0]![1]);
    const p2 = q.enqueue("b", "visible", async () => { throw new Error("no"); }, c2.signal);
    await expect(p2).rejects.toThrow("no");
    expect(remove2).toHaveBeenCalledWith("abort", expect.any(Function));
  });

  it("the same key asked twice runs once", async () => {
    const q = createRunQueue({ max: 1 });
    void q.enqueue("busy", "visible", job("busy"));
    const first = vi.fn(job("a"));
    const second = vi.fn(job("a"));
    const p1 = q.enqueue("a", "visible", first);
    const p2 = q.enqueue("a", "visible", second);
    calls[0]!.resolve(null);
    await flush();
    expect(calls.filter(c => c.key === "a")).toHaveLength(1);
    calls[1]!.resolve("answer");
    await expect(p1).resolves.toBe("answer");
    await expect(p2).resolves.toBe("answer");
  });

  it("a new draft of the same chart replaces the waiting one", async () => {
    const q = createRunQueue({ max: 1 });
    void q.enqueue("busy", "visible", job("busy"));
    const oldDraft = vi.fn(job("old"));
    const newDraft = vi.fn(job("new"));
    void q.enqueue("a", "visible", oldDraft);
    void q.enqueue("a", "visible", newDraft);
    calls[0]!.resolve(null);
    await flush();
    expect(oldDraft).not.toHaveBeenCalled();
    expect(newDraft).toHaveBeenCalledOnce();
  });

  it("a caller whose own signal aborts leaves; the run is cancelled when nobody waits for it", async () => {
    const q = createRunQueue({ max: 1 });
    void q.enqueue("busy", "visible", job("busy"));
    const c1 = new AbortController();
    const c2 = new AbortController();
    const run = vi.fn(job("a"));
    const p1 = settled(q.enqueue("a", "visible", run, c1.signal));
    const p2 = settled(q.enqueue("a", "visible", run, c2.signal));
    c1.abort();
    expect(((await p1) as { e: Error }).e.name).toBe("AbortError");
    c2.abort();
    expect(((await p2) as { e: Error }).e.name).toBe("AbortError");
    calls[0]!.resolve(null);
    await flush();
    expect(run).not.toHaveBeenCalled();
  });

  it("closing the workbook empties the queue and aborts what runs", async () => {
    const q = createRunQueue({ max: 1 });
    const a = settled(q.enqueue("a", "visible", job("a")));
    const run = vi.fn(job("b"));
    const b = settled(q.enqueue("b", "visible", run));
    q.close();
    expect(calls[0]!.signal.aborted).toBe(true);
    expect((await a).ok).toBe(false);
    expect((await b).ok).toBe(false);
    const late = await settled(q.enqueue("c", "visible", job("c")));
    expect(late.ok).toBe(false);
    expect(run).not.toHaveBeenCalled();
    expect(calls).toHaveLength(1);
  });
});
