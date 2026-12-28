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
    expect(source.peek(500, 0)).toBeUndefined();
  });

  it("asks the count route once after the open, with the session, and takes its total", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    const source = newSource(server);
    await source.ensure(0, 50);
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
    await vi.waitFor(() => expect(source.rowCount()).toBe(1000));
    expect(server.counts).toEqual([{ session: server.sessions[0] }]);
    expect(source.countState()).toBe("done");
  });

  it("draws the first window while the count is unknown: the grid sees a provisional row count, never 0", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    server.countReplyDelay = () => new Promise(() => {});
    const source = newSource(server);
    expect(source.rowEstimate()).toBeGreaterThan(0);
    await source.ensure(0, 500);
    expect(source.rowCount()).toBeNull();
    expect(source.countState()).toBe("pending");
    expect(source.rowEstimate()).toBeGreaterThan(500);
  });

  it("a window that ends short before the count arrives is the whole table", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 3;
    server.countReplyDelay = () => new Promise(() => {});
    const source = newSource(server);
    await source.ensure(0, 50);
    expect(source.rowCount()).toBe(3);
    expect(source.rowEstimate()).toBe(3);
  });

  it("an empty window far past the rows read is not taken as the end of the table", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    server.countReplyDelay = () => new Promise(() => {});
    const source = newSource(server);
    await source.ensure(0, 50);
    const estimate = source.rowEstimate();
    await source.ensure(3_000_000, 120);
    expect(source.rowCount()).toBeNull();
    expect(source.rowEstimate()).toBe(estimate);
  });

  it("a failed count leaves the grid usable and says the count is unavailable", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    server.onCount = () => ({ status: 500, body: { error: "boom", code: "internal" } });
    const source = newSource(server);
    await source.ensure(0, 50);
    await vi.waitFor(() => expect(source.countState()).toBe("unavailable"));
    expect(source.rowCount()).toBeNull();
    expect(source.rowEstimate()).toBeGreaterThan(50);
    await source.ensure(50, 50);
    expect(source.peek(60, 0)).toEqual(server.cellAt(60, 0));
  });

  it("a count that never answers gives up after its timeout", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    server.countReplyDelay = () => new Promise(() => {});
    const source = newSource(server, { countTimeoutMs: 20 });
    await source.ensure(0, 50);
    await vi.waitFor(() => expect(source.countState()).toBe("unavailable"));
    expect(source.rowCount()).toBeNull();
  });

  it("tells its subscribers when the total arrives", async () => {
    const server = new FakeSheetsServer();
    server.total = null;
    server.trueTotal = 1000;
    const source = newSource(server);
    const seen = vi.fn();
    source.subscribeTotal(seen);
    await source.ensure(0, 50);
    await vi.waitFor(() => expect(source.rowCount()).toBe(1000));
    expect(seen).toHaveBeenCalled();
  });
});

describe("ServerWindowSource: batching", () => {
  it("merges contiguous requests into one window", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await Promise.all([source.ensure(0, 200), source.ensure(200, 200)]);

    expect(server.windows).toHaveLength(1);
    expect(server.windows[0]).toMatchObject({ offset: 0, limit: 500 });
    expect(source.peek(0, 0)).toEqual(server.cellAt(0, 0));
    expect(source.peek(399, 0)).toEqual(server.cellAt(399, 0));
  });

  it("keeps a gap between requests as two windows", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await Promise.all([source.ensure(0, 100), source.ensure(600, 100)]);

    expect(server.windows.map(w => [w.offset, w.limit])).toEqual([[0, 500], [600, 100]]);
    expect(source.peek(50, 0)).toEqual(server.cellAt(50, 0));
    expect(source.peek(650, 0)).toEqual(server.cellAt(650, 0));
    expect(source.peek(550, 0)).toBeUndefined();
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

describe("ServerWindowSource: the first screen (#1365)", () => {
  const asked = (server: FakeSheetsServer) => server.windows.map(w => [w.offset, w.limit]);

  it("reads the first 500 rows in one statement and not again while scrolling among them", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(0, 170);
    await source.ensure(110, 170);
    await source.ensure(330, 170);
    expect(asked(server)).toEqual([[0, 500]]);
    expect(source.peek(499, 0)).toEqual(server.cellAt(499, 0));
  });

  it("a scroll across row 500 reads only the rows after it", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(0, 170);
    await source.ensure(440, 170);
    expect(asked(server)).toEqual([[0, 500], [500, 110]]);
  });

  it("a first request further down still reads them whole", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(300, 100);
    expect(asked(server)).toEqual([[0, 500]]);
  });

  it("reads them again once the tab was opened again", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(0, 100);
    server.onWindow = call => (call === 2 ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    await source.ensure(600, 100);
    expect(server.opens).toBe(2);
    await source.ensure(0, 100);
    expect(asked(server)).toEqual([[0, 500], [600, 100], [600, 100], [0, 500]]);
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
    expect(server.windows[1]).toMatchObject({ offset: 0, limit: 500 });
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

  it("drops the rows read in the old column order when the columns changed, and keeps them when they did not", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(0, 10);
    expect(source.peek(0, 0)).toBeDefined();
    server.onWindow = call => (call === 2 ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    await source.ensure(600, 10);
    expect(source.peek(0, 0)).toBeDefined();
    server.onWindow = call => {
      if (call !== 4) return null;
      server.columns = server.columns.slice(1);
      return { status: 410, body: { error: "gone", code: "session_expired" } };
    };
    await source.ensure(1200, 10);
    expect(source.columns.map(c => c.id)).toEqual(server.columns.map(c => c.id));
    expect(source.peek(0, 0)).toBeUndefined();
    expect(source.peek(600, 0)).toBeUndefined();
    expect(source.peek(1200, 0)).toBeDefined();
  });

  it.each([
    ["is masked now", { masked: true }],
    ["has another type", { type: "s" as const }],
  ])("drops the rows read before when a column %s", async (_name, change) => {
    const server = new FakeSheetsServer();
    server.total = 6000;
    server.onWindow = call => (call === 2 ? { status: 410, body: { error: "gone", code: "session_expired" } } : null);
    const source = newSource(server);
    await source.ensure(0, 10);
    expect(source.peek(0, 0)).toBeDefined();
    server.columns = server.columns.map((c, i) => (i === 0 ? { ...c, ...change } : c));
    await source.ensure(5000, 10);
    expect(source.peek(0, 0)).toBeUndefined();
    expect(source.peek(5000, 0)).toBeDefined();
  });

  it("a window asked before the columns changed and answered after is read again, not stored in the old order", async () => {
    const server = new FakeSheetsServer();
    server.total = 5000;
    const source = newSource(server);
    await source.ensure(0, 10);
    const cell = server.cellAt.bind(server);
    let release!: () => void;
    const held = new Promise<void>(resolve => (release = resolve));
    // The slow window's rows are made when it is asked, in the old order; its answer lands once the tab was opened again.
    server.delay = (_m, path) => (path.endsWith("/window") && server.windows.length === 2 ? held : null);
    const slow = source.ensure(600, 10);
    await new Promise(r => setTimeout(r, 10));
    server.onWindow = call => {
      if (call !== 3) return null;
      server.columns = server.columns.slice(1);
      server.cellAt = (row, col) => cell(row, col + 1);
      return { status: 410, body: { error: "gone", code: "session_expired" } };
    };
    await source.ensure(1200, 10);
    release();
    await slow;
    expect(source.peek(600, 0)).toEqual(cell(600, 1));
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

    await source.ensure(600, 200);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ from: 600, to: 800 });

    unsubscribe();
    await source.ensure(600, 100);
    expect(onChange).toHaveBeenCalledTimes(1);
  });
});

describe("ServerWindowSource: window_max_rows (KI-467)", () => {
  it("clamps every window to a workspace window_max_rows below 500", async () => {
    const server = new FakeSheetsServer();
    server.windowMaxRows = 200;
    const source = newSource(server);

    await source.ensure(0, 500);

    expect(server.windows.map(w => [w.offset, w.limit])).toEqual([[0, 200], [200, 200], [400, 100]]);
    expect(source.peek(499, 0)).toEqual(server.cellAt(499, 0));
  });

  it("with window_max_rows 100, no request asks for more than 100 rows and every row arrives", async () => {
    const server = new FakeSheetsServer();
    server.windowMaxRows = 100;
    const source = newSource(server);

    await source.ensure(0, 250);

    expect(server.windows.map(w => [w.offset, w.limit])).toEqual([[0, 100], [100, 100], [200, 50]]);
    expect(source.peek(249, 0)).toEqual(server.cellAt(249, 0));
  });

  it("keeps 500-row windows when the workspace setting is the default", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    await source.ensure(0, 1000);

    expect(server.windows.map(w => [w.offset, w.limit])).toEqual([[0, 500], [500, 500]]);
  });

  it("keeps 500 when the settings cannot be read, and never goes above 500 for a larger setting", async () => {
    const down = new FakeSheetsServer();
    down.settingsOverride = { status: 503, body: { error: "off", code: "sheets_not_enabled" } };
    await newSource(down).ensure(0, 600);
    expect(down.windows.map(w => w.limit)).toEqual([500, 100]);
    vi.unstubAllGlobals();

    const big = new FakeSheetsServer();
    big.windowMaxRows = 5000;
    big.settingsOverride = { status: 200, body: { max_tabs: 20, window_max_rows: 5000, copy_max_cells: 1 } };
    await newSource(big).ensure(0, 600);
    expect(big.windows.map(w => w.limit)).toEqual([500, 100]);
  });

  it("rejects a 400 on limit instead of retrying it forever", async () => {
    const server = new FakeSheetsServer();
    server.settingsOverride = { status: 503, body: { error: "off", code: "sheets_not_enabled" } };
    server.windowMaxRows = 100; // the setting could not be read, so the source still asks for 500
    const source = newSource(server);

    await expect(source.ensure(0, 500)).rejects.toMatchObject({ status: 400 });
    expect(server.windows.length).toBeLessThanOrEqual(2);
  });

  it("re-reads the setting after a 400 on limit and retries once within it", async () => {
    const server = new FakeSheetsServer();
    server.windowMaxRows = 100;
    let reads = 0;
    const handle = server.handle.bind(server);
    server.handle = (method, url, body, headers) => {
      if (method === "GET" && url.endsWith("/sheets/settings")) {
        reads += 1;
        if (reads === 1) return { status: 200, body: { max_tabs: 20, window_max_rows: 500, copy_max_cells: 1 } }; // stale
      }
      return handle(method, url, body, headers);
    };
    const source = newSource(server);

    await source.ensure(0, 250);

    expect(server.windows.map(w => w.limit)).toEqual([500, 100, 100, 100, 100, 100]);
    expect(source.peek(249, 0)).toEqual(server.cellAt(249, 0));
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
