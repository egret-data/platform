import { afterEach, describe, expect, it, vi } from "vitest";
import { ServerWindowSource } from "../source/ServerWindowSource.js";
import { FakeSheetsServer, TAB, WORKBOOK, WS } from "./fakeSheetsServer.js";

function newSource(server: FakeSheetsServer, overrides: Partial<ConstructorParameters<typeof ServerWindowSource>[0]> = {}) {
  server.installFetch(vi.stubGlobal);
  return new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB, ...overrides });
}

afterEach(() => vi.unstubAllGlobals());

const building = (progress: number, retryAfter = "1") => ({
  status: 202,
  body: { building: true, progress },
  headers: { "retry-after": retryAfter },
});

describe("ServerWindowSource.summary", () => {
  it("sends a half-open row range with the open session and keeps every decimal a string", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    const summary = await source.summary("order_id", { from: 10, to: 25 });

    expect(server.opens).toBe(1);
    expect(server.summaries).toEqual([{ session: server.sessions[0], column: "order_id", rows: { from: 10, to: 25 } }]);
    expect(summary).toEqual({ count: 15, ...server.summaryNumbers });
    expect(typeof summary.sum).toBe("string");
  });

  it("sends `all` for a whole column", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);

    const summary = await source.summary("status", "all");

    expect(server.summaries[0]).toMatchObject({ column: "status", rows: "all" });
    expect(summary).toEqual({ count: 1000, sum: null, avg: null, min: null, max: null });
  });

  it("waits out a 202 window_building with Retry-After, reports progress, then answers", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = call => (call === 1 ? building(0.5, "2") : null);
    const sleeps: number[] = [];
    const progress = vi.fn();
    const source = newSource(server, { sleep: async ms => { sleeps.push(ms); }, onProgress: progress });

    const summary = await source.summary("order_id", { from: 0, to: 100 });

    expect(sleeps).toEqual([2000]);
    expect(progress).toHaveBeenCalledWith({ building: true, progress: 0.5 });
    expect(server.summaries).toHaveLength(2);
    expect(summary.count).toBe(100);
  });

  it("gives up on a build that never ends instead of polling forever", async () => {
    const server = new FakeSheetsServer();
    server.maxSideCalls = 40;
    server.onSummary = () => building(0.1, "10");
    const sleeps: number[] = [];
    const source = newSource(server, { sleep: async ms => { sleeps.push(ms); } });

    await expect(source.summary("order_id", { from: 0, to: 100 })).rejects.toThrow(/still building/i);
    expect(sleeps.reduce((a, b) => a + b, 0)).toBeLessThanOrEqual(60_000);
    expect(server.summaries.length).toBeLessThanOrEqual(8);
  });

  it("re-opens once on 410 session_expired and retries with the new session", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = call => (call === 1 ? { status: 410, body: { error: "expired", code: "session_expired" } } : null);
    const source = newSource(server);

    await source.summary("order_id", "all");

    expect(server.opens).toBe(2);
    expect(server.summaries.map(s => s.session)).toEqual([server.sessions[0], server.sessions[1]]);
  });

  it("fails on the second 410 instead of re-opening again", async () => {
    const server = new FakeSheetsServer();
    server.maxSideCalls = 5;
    server.onSummary = () => ({ status: 410, body: { error: "expired", code: "session_expired" } });
    const source = newSource(server);

    await expect(source.summary("order_id", "all")).rejects.toMatchObject({ status: 410, code: "session_expired" });
    expect(server.opens).toBe(2);
    expect(server.summaries).toHaveLength(2);
  });

  it("passes a 400 unsupported_engine through as an ApiError with its code", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = () => ({ status: 400, body: { error: "Trino only", code: "unsupported_engine" } });
    const source = newSource(server);

    await expect(source.summary("order_id", "all")).rejects.toMatchObject({ status: 400, code: "unsupported_engine" });
    expect(server.summaries).toHaveLength(1);
  });

  it("aborts: an already-aborted signal sends nothing", async () => {
    const server = new FakeSheetsServer();
    const source = newSource(server);
    const controller = new AbortController();
    controller.abort();

    await expect(source.summary("order_id", "all", controller.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(server.summaries).toHaveLength(0);
  });

  it("aborts while waiting on a build", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = () => building(0.2, "30");
    const source = newSource(server);
    const controller = new AbortController();

    const pending = source.summary("order_id", { from: 0, to: 10 }, controller.signal);
    await vi.waitFor(() => expect(server.summaries).toHaveLength(1));
    controller.abort();

    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
    expect(server.summaries).toHaveLength(1);
  });
});

describe("ServerWindowSource.edge", () => {
  it("asks /edge from the active row in the given direction and returns the row", async () => {
    const server = new FakeSheetsServer();
    server.onEdge = (_call, request) => ({ status: 200, body: { row: request.dir === "down" ? 731 : 12 } });
    const source = newSource(server);

    expect(await source.edge("status", 40, "down")).toBe(731);
    expect(await source.edge("status", 731, "up")).toBe(12);
    expect(server.edges).toEqual([
      { session: server.sessions[0], column: "status", from_row: 40, dir: "down" },
      { session: server.sessions[0], column: "status", from_row: 731, dir: "up" },
    ]);
  });

  it("waits out a 202 window_building, then answers", async () => {
    const server = new FakeSheetsServer();
    server.onEdge = call => (call === 1 ? building(0.9) : null);
    const sleeps: number[] = [];
    const source = newSource(server, { sleep: async ms => { sleeps.push(ms); } });

    expect(await source.edge("order_id", 0, "down")).toBe(999);
    expect(sleeps).toEqual([1000]);
    expect(server.edges).toHaveLength(2);
  });

  it("re-opens once on 410 and retries", async () => {
    const server = new FakeSheetsServer();
    server.onEdge = call => (call === 1 ? { status: 410, body: { error: "expired", code: "session_expired" } } : null);
    const source = newSource(server);

    expect(await source.edge("order_id", 3, "up")).toBe(0);
    expect(server.opens).toBe(2);
    expect(server.edges[1]!.session).toBe(server.sessions[1]);
  });

  it("refuses a reply row that is not a non-negative integer", async () => {
    const server = new FakeSheetsServer();
    server.onEdge = () => ({ status: 200, body: { row: -1 } });
    const source = newSource(server);

    await expect(source.edge("order_id", 3, "up")).rejects.toThrow(/edge/i);
  });
});
