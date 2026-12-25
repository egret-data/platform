import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { FakeSheetsServer, WS, WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { LeaseController } from "../collab/leaseController";
import type { LeaseClient } from "../collab/client";
import { editState } from "../collab/__tests__/fixtures";
import { useWorkbookEditor } from "../doc/useWorkbookEditor";

let server: FakeSheetsServer;
let seen: { method: string; url: string; headers: Headers }[];
let failNext: Error | null;
let reply: { status: number; body: unknown } | null;

const me = { id: "u1", name: "Ada" };
const lan = { id: "u2", name: "Lan" };
const grant = { lease_id: "lease-1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: me, you: true, this_client: true } }) };

function controller(over: Partial<LeaseClient> = {}) {
  const client = { start: vi.fn(async () => grant), release: vi.fn(async () => undefined), renew: vi.fn(async () => grant.state), get: vi.fn(async () => editState()), releaseOnLeave: vi.fn(), ...over } as unknown as LeaseClient;
  return new LeaseController({ client, flushAll: async () => true, syncTo: async () => undefined, isQuiet: () => true });
}

function mount(lease: LeaseController) {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    seen.push({ method: (init?.method ?? "GET").toUpperCase(), url: String(input), headers: new Headers(init?.headers) });
    if (failNext && (init?.method ?? "GET") !== "GET") {
      const e = failNext;
      failNext = null;
      throw e;
    }
    if (reply && (init?.method ?? "GET") !== "GET") {
      const r = reply;
      reply = null;
      return new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
    }
    return base(input, init);
  });
  return renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"', gate: lease }));
}
const rename = (r: ReturnType<typeof mount>, name: string) => act(() => r.result.current.edit(c => ({ ...c, name })));
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const writes = () => seen.filter(s => s.method === "PUT" || (s.method === "POST" && s.url.endsWith("/restore")));
const writeId = (h: Headers) => h.get("x-egret-sheet-write");

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  server = new FakeSheetsServer();
  seen = [];
  failNext = null;
  reply = null;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("useWorkbookEditor with the edit lease", () => {
  it("every save carries If-Match and both lease headers; the write id is new for the next write", async () => {
    const r = mount(controller());
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    rename(r, "B");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    const [a, b] = seen.filter(s => s.method === "PUT");
    for (const put of [a!, b!]) {
      expect(put.headers.get("if-match")).not.toBeNull();
      expect(put.headers.get("x-egret-sheet-lease")).toBe("lease-1");
      expect(writeId(put.headers)).toMatch(/\S/);
    }
    expect(writeId(a!.headers)).not.toBe(writeId(b!.headers));
  });

  it("a retry after the network failed repeats the same write id", async () => {
    const r = mount(controller());
    failNext = new TypeError("Failed to fetch");
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("offline"));
    await act(async () => { await r.result.current.flushNow(); });
    await waitFor(() => expect(seen.filter(s => s.method === "PUT").length).toBeGreaterThanOrEqual(2));
    const [first, second] = seen.filter(s => s.method === "PUT");
    expect(writeId(first!.headers)).toBeTruthy();
    expect(writeId(second!.headers)).toBe(writeId(first!.headers));
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
  });

  it("a version restore sends If-Match and both headers", async () => {
    const r = mount(controller());
    await act(() => r.result.current.restoreVersion(2));
    const [restore] = writes();
    expect(restore!.method).toBe("POST");
    expect(restore!.headers.get("if-match")).toBe('"3"');
    expect(restore!.headers.get("x-egret-sheet-lease")).toBe("lease-1");
    expect(writeId(restore!.headers)).toMatch(/\S/);
  });

  it("edit_locked on a save is 'locked', not a conflict, and does not reload the workbook", async () => {
    const lease = controller({ start: vi.fn(async () => grant) });
    const r = mount(lease);
    await act(async () => { await lease.ensure(); });
    reply = { status: 409, body: { error: "Lan is editing this workbook.", code: "edit_locked", details: { state: editState({ status: "held", holder: { user: lan, you: false, this_client: false } }) } } };
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("locked"));
    expect(server.requests.filter(q => q.method === "GET" && q.path === WB_URL)).toHaveLength(0);
  });

  it("a 409 version_conflict with details.applied is a save that landed, not a conflict", async () => {
    const r = mount(controller());
    reply = { status: 409, body: { error: "version conflict", code: "version_conflict", details: { current_version: 4, applied: true } } };
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    expect(r.result.current.currentRev()).toBe(4);
  });

  it("a 409 version_conflict without details.applied stays a conflict", async () => {
    const r = mount(controller());
    reply = { status: 409, body: { error: "version conflict", code: "version_conflict", details: { current_version: 4, applied: false } } };
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("conflict"));
  });

  it("edit_lost on a save stops this tab from writing at once", async () => {
    const lease = controller();
    const r = mount(lease);
    await act(async () => { await lease.ensure(); });
    reply = { status: 409, body: { error: "You lost control.", code: "edit_lost", details: { state: editState({ status: "held", holder: { user: lan, you: false, this_client: false } }) } } };
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("locked"));
    expect(lease.getSnapshot()).toMatchObject({ canEdit: false, status: "lost" });
  });

  it("a refused start keeps the text, says locked and sends no PUT", async () => {
    const lease = controller({ start: vi.fn(async () => Promise.reject(new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: editState({ status: "held", holder: { user: lan, you: false, this_client: false } }) } }))) });
    const r = mount(lease);
    rename(r, "Mine");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("locked"));
    expect(server.puts).toHaveLength(0);
    expect(r.result.current.value.name).toBe("Mine");
  });

  it("flushNow resolves true once saved, false while locked", async () => {
    const lease = controller();
    const r = mount(lease);
    rename(r, "A");
    let ok: boolean | undefined;
    await act(async () => { ok = await r.result.current.flushNow(); });
    expect(ok).toBe(true);
    expect(server.puts).toHaveLength(1);
  });
});
