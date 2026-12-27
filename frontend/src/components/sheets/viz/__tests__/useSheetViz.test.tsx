import type { ReactNode } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetViz, VizRunResponse } from "@/api/generated/model";
import { BUSY_TEXT, RunQueueBusyError, createRunQueue } from "../runQueue";
import { sheetsProblem, useSheetViz } from "../useSheetViz";

interface Call { path: string; body: { session: string; draft?: SheetViz | null }; signal: AbortSignal | null | undefined; resolve: (r: unknown) => void; reject: (e: unknown) => void }
const h = vi.hoisted(() => ({ calls: [] as Call[], auto: null as null | ((c: Call) => unknown) }));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: async (path: string, init?: RequestInit) => {
    const body = JSON.parse(String(init?.body));
    const reply = await new Promise<unknown>((resolve, reject) => {
      const call: Call = { path, body, signal: init?.signal, resolve, reject };
      h.calls.push(call);
      init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
      if (h.auto) { const r = h.auto(call); if (r instanceof Error) reject(r); else resolve(r); }
    });
    return new Response(JSON.stringify(reply), { status: 200, headers: { "content-type": "application/json" } });
  },
}));

const DRAFT: SheetViz = {
  source: { tab: "t1" } as SheetViz["source"],
  viz_type: "pivot_table",
  params: { version: 2, spec: {}, settings: {} } as unknown as SheetViz["params"],
};
/** The generated cell type is `object` (a free-form JSON value); the wire carries scalars. */
const cells = (rows: unknown[][]) => rows as unknown as VizRunResponse["rows"];
const RESPONSE: VizRunResponse = {
  columns: [{ name: "region", type: "varchar" }],
  rows: cells([["EMEA"]]),
  truncated: false,
  warnings: [],
  masked_fields: [],
  data_as_of: "2026-12-23T00:00:00Z",
};

function setup(initial: Parameters<typeof useSheetViz>[0]) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/w/acme/sheets/wb1"]}>
        <Routes><Route path="/w/:workspace/sheets/:id" element={children} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
  const hook = renderHook((p: Parameters<typeof useSheetViz>[0]) => useSheetViz(p), { wrapper, initialProps: initial });
  return Object.assign(hook, { client });
}
const base = { workbookId: "wb1", tabKey: "p1", session: "s1", draft: null as SheetViz | null, enabled: true };

beforeEach(() => { h.calls.length = 0; h.auto = null; });

describe("useSheetViz", () => {
  it("keeps a draft-keyed answer for only a short while once nothing reads it (up to 10k rows each)", async () => {
    h.auto = () => RESPONSE;
    const { result, client } = setup({ ...base, draft: DRAFT });
    await waitFor(() => expect(result.current.data).toBeDefined());
    const gc = client.getQueryCache().getAll()[0]!.gcTime;
    expect(gc).toBeLessThanOrEqual(60_000);
  });

  it("posts the session and the draft to the tab's viz/run", async () => {
    h.auto = () => RESPONSE;
    const { result } = setup({ ...base, draft: DRAFT });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(h.calls).toHaveLength(1);
    expect(h.calls[0]!.path).toMatch(/\/ws\/acme\/sheets\/wb1\/tabs\/p1\/viz\/run$/);
    expect(h.calls[0]!.body).toEqual({ session: "s1", draft: DRAFT });
    expect(result.current.running).toBe(false);
  });

  it("runs the saved viz with no draft when none is given", async () => {
    h.auto = () => RESPONSE;
    const { result } = setup(base);
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(h.calls[0]!.body.draft ?? null).toBeNull();
  });

  it("does nothing until it is enabled and has a session", async () => {
    const { result, rerender } = setup({ ...base, enabled: false });
    rerender({ ...base, enabled: false, session: null });
    rerender({ ...base, enabled: true, session: null });
    await act(async () => { await Promise.resolve(); });
    expect(h.calls).toHaveLength(0);
    expect(result.current.running).toBe(false);
  });

  it("re-runs when the session is replaced (a refreshed source tab)", async () => {
    h.auto = (c) => ({ ...RESPONSE, rows: cells([[c.body.session]]) });
    const { result, rerender } = setup(base);
    await waitFor(() => expect(result.current.data?.rows).toEqual([["s1"]]));
    rerender({ ...base, session: "s2" });
    await waitFor(() => expect(result.current.data?.rows).toEqual([["s2"]]));
    expect(h.calls.map((c) => c.body.session)).toEqual(["s1", "s2"]);
  });

  it("re-runs when the draft changes and not when it is re-created equal", async () => {
    h.auto = () => RESPONSE;
    const { result, rerender } = setup({ ...base, draft: DRAFT });
    await waitFor(() => expect(result.current.data).toBeDefined());
    rerender({ ...base, draft: structuredClone(DRAFT) });
    await act(async () => { await Promise.resolve(); });
    expect(h.calls).toHaveLength(1);
    rerender({ ...base, draft: { ...DRAFT, viz_type: "bar" } });
    await waitFor(() => expect(h.calls).toHaveLength(2));
    expect(h.calls[1]!.body.draft!.viz_type).toBe("bar");
    await waitFor(() => expect(result.current.running).toBe(false));
  });

  it("keeps the old result on screen while a new run is in flight", async () => {
    h.auto = (c) => (c.body.session === "s1" ? RESPONSE : undefined);
    const { result, rerender } = setup(base);
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    rerender({ ...base, session: "s2" });
    await waitFor(() => expect(result.current.running).toBe(true));
    expect(result.current.data).toEqual(RESPONSE);
  });

  it("a run with a name of its own in the queue stands beside the drawing of the same chart and does not take its place", async () => {
    const queue = createRunQueue({ max: 1 });
    const other = { ...DRAFT, viz_type: "bar" };
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <MemoryRouter initialEntries={["/w/acme/sheets/wb1"]}>
          <Routes><Route path="/w/:workspace/sheets/:id" element={children} /></Routes>
        </MemoryRouter>
      </QueryClientProvider>
    );
    void queue.enqueue("z", "visible", () => new Promise(() => undefined)).catch(() => undefined);
    const { result } = renderHook(() => [useSheetViz({ ...base, draft: DRAFT, queue }), useSheetViz({ ...base, draft: other, queue, queueKey: "p1:headers", priority: "editor" })] as const, { wrapper });
    await act(async () => { await Promise.resolve(); });
    h.auto = c => ({ ...RESPONSE, rows: cells([[c.body.draft!.viz_type]]) });
    await act(async () => queue.cancel("z"));
    await waitFor(() => expect(result.current.map(r => r.data?.rows)).toEqual([[["pivot_table"]], [["bar"]]]));
    expect(h.calls.map(c => c.body.draft!.viz_type)).toEqual(["bar", "pivot_table"]);
  });

  it("cancel aborts the request and leaves no error", async () => {
    const { result } = setup(base);
    await waitFor(() => expect(h.calls).toHaveLength(1));
    expect(result.current.running).toBe(true);
    act(() => result.current.cancel());
    await waitFor(() => expect(h.calls[0]!.signal?.aborted).toBe(true));
    await waitFor(() => expect(result.current.running).toBe(false));
    expect(result.current.error).toBeUndefined();
    expect(result.current.data).toBeUndefined();
  });

  it("aborts the old run when the session changes, and drops its late answer", async () => {
    const { result, rerender } = setup(base);
    await waitFor(() => expect(h.calls).toHaveLength(1));
    rerender({ ...base, session: "s2" });
    await waitFor(() => expect(h.calls).toHaveLength(2));
    expect(h.calls[0]!.signal?.aborted).toBe(true);
    act(() => h.calls[0]!.resolve({ ...RESPONSE, rows: cells([["old"]]) }));
    act(() => h.calls[1]!.resolve({ ...RESPONSE, rows: cells([["new"]]) }));
    await waitFor(() => expect(result.current.data?.rows).toEqual([["new"]]));
  });

  it("passes warnings and masked fields through untouched", async () => {
    const answer: VizRunResponse = {
      ...RESPONSE,
      truncated: true,
      masked_fields: ["ssn"],
      warnings: [
        { code: "masked", message: "Some values are masked for you", field: "ssn", count: null },
        { code: "calc_errors", message: "12 rows of Net have errors and are left out", field: "net", count: 12 },
        { code: "too_many_rows", message: "Showing the first 10,000 rows", field: null, count: 10000 },
      ],
    };
    h.auto = () => answer;
    const { result } = setup(base);
    await waitFor(() => expect(result.current.data).toEqual(answer));
    expect(result.current.error).toBeUndefined();
  });

  describe("errors are said in the spec's sentences", () => {
    const fail = async (e: ApiError) => {
      h.auto = () => e;
      const { result } = setup(base);
      await waitFor(() => expect(result.current.error).toBeDefined());
      expect(result.current.data).toBeUndefined();
      return result.current.error!;
    };

    it("429 too_many_runs", async () => {
      const p = await fail(new ApiError(429, "Too Many Requests", "too_many_runs", { code: "too_many_runs" }));
      expect(p).toMatchObject({ status: 429, code: "too_many_runs", message: "Too many pivots are calculating at once. Try again in a moment." });
    });

    it("503 viz_timeout, not the engine's text", async () => {
      const p = await fail(new ApiError(503, "Query exceeded the maximum execution time of 60.00s at io.trino.Foo(Foo.java:12)", "viz_timeout", {}));
      expect(p.message).toBe("This pivot took more than 60 seconds. Add a filter or remove a field.");
    });

    it("422 viz_too_heavy says the fixed pivot sentence, not the engine's text", async () => {
      const p = await fail(new ApiError(422, "Query exceeded per-node memory limit of 1GB [Allocated: 1.2GB, Top Consumers: {HashAggregationOperator=1GB}]", "viz_too_heavy", {}));
      expect(p).toMatchObject({
        status: 422, code: "viz_too_heavy",
        message: "This pivot needs more memory than the engine allows. Remove a count distinct or add a filter.",
      });
    });

    it("a chart tab says chart, not pivot, for viz_too_heavy and viz_timeout; other codes are unchanged", () => {
      const heavy = new ApiError(422, "Query exceeded per-node memory limit of 1GB", "viz_too_heavy", {});
      const slow = new ApiError(503, "Query exceeded the maximum execution time of 60.00s", "viz_timeout", {});
      expect(sheetsProblem(heavy, "chart").message).toBe("This chart needs more memory than the engine allows. Remove a count distinct or add a filter.");
      expect(sheetsProblem(slow, "chart").message).toBe("This chart took more than 60 seconds. Add a filter or remove a field.");
      expect(sheetsProblem(heavy).message).toBe("This pivot needs more memory than the engine allows. Remove a count distinct or add a filter.");
      expect(sheetsProblem(slow, "pivot").message).toBe("This pivot took more than 60 seconds. Add a filter or remove a field.");
      expect(sheetsProblem(new ApiError(400, "x", "viz_source_missing", {}), "chart").message).toBe("The data tab this chart uses was deleted.");
    });

    it("a chart tab never says pivot: too_many_runs and the generic fallback follow the noun (as viz/port.rs)", () => {
      const busy = new ApiError(429, "Too Many Requests", "too_many_runs", {});
      const blank = new ApiError(400, "", "something_new", {});
      expect(sheetsProblem(busy, "chart").message).toBe("Too many charts are calculating at once. Try again in a moment.");
      expect(sheetsProblem(blank, "chart").message).toBe("This chart could not be calculated. Try again in a moment.");
      expect(sheetsProblem(new Error(""), "chart").message).toBe("This chart could not be calculated. Try again in a moment.");
      expect(sheetsProblem(busy).message).toBe("Too many pivots are calculating at once. Try again in a moment.");
      expect(sheetsProblem(blank, "pivot").message).toBe("The pivot could not be calculated. Try again; if it keeps failing, contact your admin.");
      expect(sheetsProblem(new Error("")).message).toBe("The pivot could not be calculated. Try again; if it keeps failing, contact your admin.");
      for (const code of ["too_many_runs", "viz_timeout", "viz_too_heavy", "unsupported_engine", "viz_source_missing", "something_new"]) {
        expect(sheetsProblem(new ApiError(400, "", code, {}), "chart").message).not.toMatch(/pivot(?!s and charts)/i);
      }
    });

    it("400 unsupported_engine and viz_source_missing", async () => {
      expect((await fail(new ApiError(400, "x", "unsupported_engine", {}))).message).toBe("Pivots and charts need a Trino connection.");
      h.calls.length = 0;
      expect((await fail(new ApiError(400, "x", "viz_source_missing", {}))).message).toBe("The data tab this chart uses was deleted.");
    });

    it("400 viz_field_missing keeps the server's sentence and the fields it names", async () => {
      const msg = "This pivot uses Region, which is no longer in Sales. Remove it or pick another field.";
      const p = await fail(new ApiError(400, msg, "viz_field_missing", { error: msg, code: "viz_field_missing", details: { fields: ["region"] } }));
      expect(p).toMatchObject({ status: 400, code: "viz_field_missing", message: msg, fields: ["region"] });
    });

    it("400 viz_aggregate_not_allowed keeps the server's sentence", async () => {
      const msg = "Sum works on numbers; Region is text. Use Count or Count distinct.";
      expect((await fail(new ApiError(400, msg, "viz_aggregate_not_allowed", {}))).message).toBe(msg);
    });

    it("403 source_forbidden keeps the S1 sentence", async () => {
      const msg = "You do not have access to sales.orders. Ask for access";
      const p = await fail(new ApiError(403, msg, "source_forbidden", {}));
      expect(p).toMatchObject({ status: 403, code: "source_forbidden", message: msg });
    });

    it("never shows SQL or a stack trace from an unknown error", async () => {
      const p = await fail(new ApiError(500, "SELECT sum(revenue) FROM sales.orders WHERE region = 'EMEA'", "internal", {}));
      expect(p.message).not.toMatch(/select/i);
      expect(p.message.length).toBeGreaterThan(10);
    });

    it("501 not_implemented (the stub) is a sentence, not a raw status", async () => {
      const p = await fail(new ApiError(501, "Not Implemented", "not_implemented", {}));
      expect(p.status).toBe(501);
      expect(p.message).not.toBe("Not Implemented");
    });

    it("a network failure is the network sentence", async () => {
      h.auto = () => new TypeError("Failed to fetch");
      const { result } = setup(base);
      await waitFor(() => expect(result.current.error).toBeDefined());
      expect(result.current.error!.status).toBe(0);
      expect(result.current.error!.message).toMatch(/could not reach the server/i);
    });

    it("clears the error when the next run succeeds", async () => {
      h.auto = (c) => (c.body.session === "s1" ? new ApiError(429, "x", "too_many_runs", {}) : RESPONSE);
      const { result, rerender } = setup(base);
      await waitFor(() => expect(result.current.error).toBeDefined());
      rerender({ ...base, session: "s2" });
      await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
      expect(result.current.error).toBeUndefined();
    });
  });
});

describe("useSheetViz: a tab the server has not saved yet", () => {
  it("does not run until the document holding the tab is saved", async () => {
    h.auto = () => RESPONSE;
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: false });
    await new Promise((r) => setTimeout(r, 30));
    expect(h.calls).toHaveLength(0);
    expect(result.current.data).toBeUndefined();
    rerender({ ...base, draft: DRAFT, persisted: true });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(h.calls).toHaveLength(1);
  });

  it("runs again once when a 404 for the tab arrives before the save lands", async () => {
    let n = 0;
    h.auto = () => (++n === 1 ? new ApiError(404, "not found: tab") : RESPONSE);
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: true });
    await waitFor(() => expect(result.current.error?.status).toBe(404));
    expect(h.calls).toHaveLength(1);
    // the save lands: the host reports the tab as persisted under a new revision
    rerender({ ...base, draft: DRAFT, persisted: true, savedRev: 2 });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(h.calls).toHaveLength(2);
    expect(result.current.error).toBeUndefined();
  });

  it("a 404 that persists runs again exactly once per saved revision, on every save (QA S3)", async () => {
    h.auto = () => new ApiError(404, "not found: tab");
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: true, savedRev: 1 });
    await waitFor(() => expect(result.current.error?.status).toBe(404));
    expect(h.calls).toHaveLength(1);
    for (const rev of [2, 3, 4]) {
      rerender({ ...base, draft: DRAFT, persisted: true, savedRev: rev });
      await waitFor(() => expect(h.calls).toHaveLength(rev));
      await waitFor(() => expect(result.current.running).toBe(false));
    }
    // a re-render under the same revision runs nothing more
    rerender({ ...base, draft: DRAFT, persisted: true, savedRev: 4 });
    await new Promise((r) => setTimeout(r, 30));
    expect(h.calls).toHaveLength(4);
  });

  it("a 404 whose run began before a save landed runs again under that save's revision", async () => {
    // the first run is answered by hand, after the save; later ones answer at once
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: true, savedRev: 1 });
    await waitFor(() => expect(h.calls).toHaveLength(1));
    h.auto = () => RESPONSE;
    rerender({ ...base, draft: DRAFT, persisted: true, savedRev: 2 });
    await new Promise((r) => setTimeout(r, 20));
    expect(h.calls).toHaveLength(1);
    act(() => h.calls[0]!.reject(new ApiError(404, "not found: tab")));
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(h.calls).toHaveLength(2);
  });

  it("a 404 for an edit made under the current revision waits for the next save, not an earlier one", async () => {
    h.auto = () => RESPONSE;
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: true, savedRev: 1 });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    rerender({ ...base, draft: DRAFT, persisted: true, savedRev: 3 });
    // an edit (new draft key) runs under revision 3 and the server answers 404
    h.auto = () => new ApiError(404, "not found: tab");
    const edited = { ...DRAFT, viz_type: "bar" };
    rerender({ ...base, draft: edited, persisted: true, savedRev: 3 });
    await waitFor(() => expect(result.current.error?.status).toBe(404));
    await new Promise((r) => setTimeout(r, 30));
    expect(h.calls).toHaveLength(2);
    h.auto = () => RESPONSE;
    rerender({ ...base, draft: edited, persisted: true, savedRev: 4 });
    await waitFor(() => expect(h.calls).toHaveLength(3));
  });

  it("a save that lands while the tab is not persisted does not run it: refetch ignores `enabled` (QA S4, S3c)", async () => {
    h.auto = () => new ApiError(404, "not found: tab");
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: true, savedRev: 1 });
    await waitFor(() => expect(result.current.error?.status).toBe(404));
    expect(h.calls).toHaveLength(1);
    // another save lands, but the tab is not in it (its autosave failed): the server still has no such tab
    rerender({ ...base, draft: DRAFT, persisted: false, savedRev: 2 });
    await new Promise((r) => setTimeout(r, 100));
    expect(h.calls).toHaveLength(1);
    // the next save holds the tab: now it runs
    h.auto = () => RESPONSE;
    rerender({ ...base, draft: DRAFT, persisted: true, savedRev: 3 });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(h.calls).toHaveLength(2);
  });

  it("says it is waiting for the save while the tab is not persisted (a failed autosave), and stops once it is (QA S4)", async () => {
    h.auto = () => RESPONSE;
    const { result, rerender } = setup({ ...base, draft: DRAFT, persisted: false });
    expect(result.current.waiting).toBe(true);
    rerender({ ...base, draft: DRAFT, persisted: true });
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
    expect(result.current.waiting).toBe(false);
    const off = setup({ ...base, draft: DRAFT, persisted: false, enabled: false });
    expect(off.result.current.waiting).toBe(false);
  });
});

describe("useSheetViz with a run queue (G5 T5)", () => {
  it("waits for a free place before calling the server", async () => {
    const queue = createRunQueue({ max: 1 });
    let release!: () => void;
    void queue.enqueue("other", "visible", () => new Promise<void>(r => { release = r; }));
    const { result } = setup({ ...base, queue, priority: "visible" });
    await act(async () => { await Promise.resolve(); });
    expect(h.calls).toHaveLength(0);
    expect(result.current.running).toBe(true);
    release();
    await waitFor(() => expect(h.calls).toHaveLength(1));
    act(() => h.calls[0]!.resolve(RESPONSE));
    await waitFor(() => expect(result.current.data).toEqual(RESPONSE));
  });

  it("cancel() on a waiting run never calls the server", async () => {
    const queue = createRunQueue({ max: 1 });
    let release!: () => void;
    void queue.enqueue("other", "visible", () => new Promise<void>(r => { release = r; }));
    const { result } = setup({ ...base, queue });
    await act(async () => { await Promise.resolve(); });
    act(() => result.current.cancel());
    release();
    await act(async () => { await new Promise(r => setTimeout(r, 10)); });
    expect(h.calls).toHaveLength(0);
  });

  it("a raised priority reaches the queue", async () => {
    const queue = createRunQueue({ max: 1 });
    const spy = vi.spyOn(queue, "setPriority");
    const { rerender } = setup({ ...base, queue, priority: "near" });
    rerender({ ...base, queue, priority: "visible" });
    expect(spy).toHaveBeenLastCalledWith("p1", "visible");
  });

  it("the busy sentence after every retry", () => {
    expect(sheetsProblem(new RunQueueBusyError(), "chart")).toEqual({ status: 429, code: "too_many_runs", message: BUSY_TEXT, fields: [] });
  });
});
