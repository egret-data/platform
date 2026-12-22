import { afterEach, describe, expect, it, vi } from "vitest";
import { MAX_BUILD_ATTEMPTS, MIN_RETRY_AFTER_MS, ServerWindowSource } from "../source/ServerWindowSource.js";
import { COLUMNS, FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer.js";

function newSource(server: FakeSheetsServer, overrides: Partial<ConstructorParameters<typeof ServerWindowSource>[0]> = {}) {
  server.installFetch(vi.stubGlobal);
  return new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB, ...overrides });
}

afterEach(() => vi.unstubAllGlobals());

describe("ServerWindowSource: columns and totals", () => {
  it("takes its columns, total and data-as-of from the open and window replies", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    expect(source.columns).toEqual([]);
    expect(source.rowCount()).toBeNull();

    await source.ensure(0, 20);

    expect(server.opens).toBe(1);
    expect(source.columns.map(c => c.id)).toEqual(COLUMNS.map(c => c.id));
    expect(source.columns.every(c => c.title.length > 0 && c.width > 0)).toBe(true);
    expect(source.rowCount()).toBe(1000);
    expect(source.dataAsOf()).toBe(server.dataAsOf);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
    expect(source.peek(20, 0)).toBeUndefined();
  });

  it("leaves the row count unknown while the server is still counting", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    const source = newSource(server);
    await source.ensure(0, 10);
    expect(source.rowCount()).toBeNull();
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
  });
});

describe("ServerWindowSource: batching", () => {
  it("merges contiguous requests into one window", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await Promise.all([source.ensure(0, 200), source.ensure(200, 200)]);

    expect(server.windows).toHaveLength(1);
    expect(server.windows[0]).toMatchObject({ offset: 0, limit: 400 });
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
    expect(source.peek(399, 0)).toEqual(server.cellAt(399, 0));
  });

  it("keeps a gap between requests as two windows", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await Promise.all([source.ensure(0, 100), source.ensure(600, 100)]);

    expect(server.windows.map(w => [w.offset, w.limit])).toEqual([[0, 100], [600, 100]]);
    expect(source.peek(50, 0)).toEqual(server.cellAt(50, 0));
    expect(source.peek(650, 0)).toEqual(server.cellAt(650, 0));
    expect(source.peek(300, 0)).toBeUndefined();
  });

  it("never asks for more than 500 rows in one window", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);

    await source.ensure(0, 1200);

    expect(server.windows.length).toBeGreaterThan(1);
    expect(server.windows.every(w => w.limit <= 500)).toBe(true);
    expect(server.windows.reduce((sum, w) => sum + w.limit, 0)).toBe(1200);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
    expect(source.peek(1199, 0)).toEqual(server.cellAt(1199, 0));
  });
});

describe("ServerWindowSource: cells", () => {
  it("keeps a numeric cell a decimal string, never a double", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await source.ensure(0, 10);

    const cell = source.peek(0, 0);
    expect(cell).toEqual({ t: "n", v: "12345678901234567890.10" });
    expect(typeof (cell as { v: unknown }).v).toBe("string");
  });
});

describe("ServerWindowSource: building windows", () => {
  it("honours Retry-After and reports progress while a window builds", async () => {
    const server = new FakeSheetsServer();
    server.onWindow = (call) => call === 1
      ? { status: 202, body: { building: true, progress: 0.42 }, headers: { "retry-after": "1" } }
      : null;
    const sleeps: number[] = [];
    const progress = vi.fn();
    const source = newSource(server, {
      sleep: async (ms) => { sleeps.push(ms); },
      onProgress: progress,
    });

    await source.ensure(0, 100);

    expect(progress).toHaveBeenCalledWith({ building: true, progress: 0.42 });
    expect(sleeps).toEqual([1000]);
    expect(server.windows).toHaveLength(2);
    expect(server.windows[1]).toMatchObject({ offset: 0, limit: 100 });
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
  });
});

describe("ServerWindowSource: a Retry-After that asks for no wait", () => {
  it.each([
    ["0", "zero seconds"],
    [new Date(Date.now() - 60_000).toUTCString(), "an HTTP date in the past"],
  ])("Retry-After %s (%s) still waits the floor between attempts", async (retryAfter) => {
    const server = new FakeSheetsServer();
    server.onWindow = (call) => call <= 3
      ? { status: 202, body: { building: true, progress: 0.5 }, headers: { "retry-after": retryAfter } }
      : null;
    const sleeps: number[] = [];
    const source = newSource(server, { sleep: async (ms) => { sleeps.push(ms); } });

    await source.ensure(0, 100);

    expect(MIN_RETRY_AFTER_MS).toBe(250);
    expect(sleeps).toEqual([250, 250, 250]);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
  });

  it("gives up after a bounded number of attempts when every reply says Retry-After: 0", async () => {
    const server = new FakeSheetsServer();
    server.onWindow = () => ({ status: 202, body: { building: true, progress: 0.1 }, headers: { "retry-after": "0" } });
    const source = newSource(server, { sleep: async () => {} });

    await expect(source.ensure(0, 100)).rejects.toThrow(/still building/i);

    expect(server.windows).toHaveLength(MAX_BUILD_ATTEMPTS);
    expect(MAX_BUILD_ATTEMPTS).toBeLessThanOrEqual(120);
  });

  it("the attempt cap applies to the summary route too", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server, { sleep: async () => {} });
    await source.ensure(0, 10);
    server.onSummary = () => ({ status: 202, body: { building: true, progress: 0.1 }, headers: { "retry-after": "0" } });

    await expect(source.summary("order_id", "all")).rejects.toThrow(/still building/i);

    expect(server.summaries).toHaveLength(MAX_BUILD_ATTEMPTS);
  });
});

describe("ServerWindowSource: a window that never finishes building", () => {
  it("gives up after about a minute of waiting with a clear error", async () => {
    const server = new FakeSheetsServer();
    server.maxWindowCalls = 40;
    server.onWindow = () => ({ status: 202, body: { building: true, progress: 0.1 }, headers: { "retry-after": "10" } });
    const sleeps: number[] = [];
    const source = newSource(server, { sleep: async (ms) => { sleeps.push(ms); } });

    await expect(source.ensure(0, 100)).rejects.toThrow(/still building/i);

    expect(sleeps.reduce((sum, ms) => sum + ms, 0)).toBeLessThanOrEqual(60_000);
    expect(server.windows.length).toBeLessThanOrEqual(8);
    expect(source.peek(0, 0)).toBeUndefined();
  });

  it("still finishes a build that completes inside the cap", async () => {
    const server = new FakeSheetsServer();
    server.onWindow = (call) => call <= 5
      ? { status: 202, body: { building: true, progress: call / 6 }, headers: { "retry-after": "10" } }
      : null;
    const source = newSource(server, { sleep: async () => {} });

    await source.ensure(0, 100);

    expect(server.windows).toHaveLength(6);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
  });
});

describe("ServerWindowSource: an expired session", () => {
  it("re-opens once and retries the window with the new session", async () => {
    const server = new FakeSheetsServer();
    server.maxWindowCalls = 4;
    server.onWindow = (call) => call === 1
      ? { status: 410, body: { error: "the session expired", code: "session_expired" } }
      : null;
    const source = newSource(server);

    await source.ensure(0, 200);

    expect(server.opens).toBe(2);
    expect(server.windows).toHaveLength(2);
    expect(server.windows[0]!.session).toBe(server.sessions[0]);
    expect(server.windows[1]!.session).toBe(server.sessions[1]);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
  });

  it("fails after the second 410 instead of reopening forever", async () => {
    const server = new FakeSheetsServer();
    server.maxWindowCalls = 4;
    server.onWindow = () => ({ status: 410, body: { error: "the session expired", code: "session_expired" } });
    const source = newSource(server);

    await expect(source.ensure(0, 10)).rejects.toMatchObject({ status: 410, code: "session_expired" });
    expect(server.opens).toBe(2);
    expect(server.windows).toHaveLength(2);
    expect(source.peek(0, 0)).toBeUndefined();
  });
});

describe("ServerWindowSource: aborting", () => {
  it("rejects an already-aborted ensure without opening or asking", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);
    const controller = new AbortController();
    controller.abort();

    await expect(source.ensure(0, 10, controller.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(server.opens).toBe(0);
    expect(server.windows).toHaveLength(0);
  });

  it("passes the signal down, rejects, and never writes an aborted window into the cache", async () => {
    const server = new FakeSheetsServer();
    let release!: () => void;
    server.windowReplyDelay = () => new Promise<void>((resolve) => { release = resolve; });
    const source = newSource(server);
    const onChange = vi.fn();
    source.subscribe(onChange);

    const controller = new AbortController();
    const pending = source.ensure(0, 200, controller.signal);
    await vi.waitFor(() => expect(server.windows).toHaveLength(1));
    const windowRequest = server.requests.find(r => r.path.endsWith("/window"));
    const requestSignal = windowRequest?.signal ?? null;
    expect(requestSignal).not.toBeNull();

    controller.abort();
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
    expect(requestSignal?.aborted).toBe(true);
    release();
    await new Promise(resolve => setTimeout(resolve, 0));

    expect(source.peek(0, 0)).toBeUndefined();
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe("ServerWindowSource: aborting between windows", () => {
  it("does not fetch the next window once every owner of it has aborted", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    let release!: () => void;
    server.windowReplyDelay = () => new Promise<void>((resolve) => { release = resolve; });
    const source = newSource(server);

    const controller = new AbortController();
    const pending = source.ensure(0, 1200, controller.signal);
    await vi.waitFor(() => expect(server.windows).toHaveLength(1));

    controller.abort();
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
    release();
    await new Promise(resolve => setTimeout(resolve, 20));

    expect(server.windows).toHaveLength(1);
  });

  it("still fetches the next window for an owner that has not aborted", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    const quitter = new AbortController();

    const a = source.ensure(0, 500, quitter.signal);
    const b = source.ensure(500, 500);
    quitter.abort();
    await expect(a).rejects.toMatchObject({ name: "AbortError" });
    await b;

    expect(source.peek(500, 0)).toEqual(server.cellAt(500, 0));
  });
});

describe("ServerWindowSource: subscription", () => {
  it("notifies the rows a window landed and stops after unsubscribe", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);
    const onChange = vi.fn();
    const unsubscribe = source.subscribe(onChange);

    await source.ensure(100, 200);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ from: 100, to: 300 });

    unsubscribe();
    await source.ensure(600, 100);
    expect(onChange).toHaveBeenCalledTimes(1);
  });
});

describe("ServerWindowSource: build progress for the screen", () => {
  it("is null until a 202, follows each 202's progress, and clears once the window lands", async () => {
    const server = new FakeSheetsServer();
    server.onWindow = (call) => (call === 1
      ? { status: 202, body: { building: true, progress: 0 }, headers: { "retry-after": "1" } }
      : call === 2
        ? { status: 202, body: { building: true, progress: 0.37 }, headers: { "retry-after": "1" } }
        : null);
    const seen: (number | null)[] = [];
    const source = newSource(server, {
      sleep: async () => { seen.push(source.building()); },
    });
    const notified = vi.fn(() => seen.push(source.building()));
    source.subscribeBuilding(notified);
    expect(source.building()).toBeNull();

    await source.ensure(0, 100);

    expect(seen).toContain(0);
    expect(seen).toContain(0.37);
    expect(source.building()).toBeNull();
    expect(seen[seen.length - 1]).toBeNull();
  });

  it("clears when the build gives up with an error", async () => {
    const server = new FakeSheetsServer();
    server.onWindow = (call) => (call === 1
      ? { status: 202, body: { building: true, progress: 0.5 }, headers: { "retry-after": "1" } }
      : { status: 503, body: { error: "x", code: "window_build_unavailable" } });
    const source = newSource(server, { sleep: async () => {} });

    await expect(source.ensure(0, 100)).rejects.toBeTruthy();

    expect(source.building()).toBeNull();
  });

  it("keeps the progress in 0..1 whatever the body says", async () => {
    const server = new FakeSheetsServer();
    let during: number | null = null;
    server.onWindow = (call) => (call === 1 ? { status: 202, body: { building: true, progress: 7 }, headers: { "retry-after": "1" } } : null);
    const source = newSource(server, { sleep: async () => { during = source.building(); } });

    await source.ensure(0, 10);

    expect(during).toBe(1);
  });
});
