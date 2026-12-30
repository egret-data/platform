import { act, renderHook, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { EditsEvent, SheetSnapshot } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import { useSheetOps } from "../grid/sheet/useSheetOps";
import { CoeditMockServer } from "./__tests__/coeditServer";
import { CoeditRegistry, createCoeditBus, useCoeditWorkbook } from "./useCoedit";
import { loadUnsent, saveCoeditUnsent } from "../collab/unsentStore";

const ME = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  apiFetch: (...args: unknown[]) => apiFetch(...args),
}));

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const sleep = (ms = 0) => new Promise(resolve => setTimeout(resolve, ms));

let server: CoeditMockServer;
let calls: { path: string; init: RequestInit }[];
let holds: Promise<void>[];

beforeEach(() => {
  server = new CoeditMockServer();
  server.refreshMinMs = 0;
  calls = [];
  holds = [];
  apiFetch.mockReset();
  apiFetch.mockImplementation(async (path: string, init: RequestInit = {}) => {
    calls.push({ path, init });
    const body = typeof init.body === "string" && init.body !== "" ? JSON.parse(init.body) : undefined;
    if (path.endsWith("/cells") && holds.length > 0) await holds.shift();
    if (path.endsWith("/cells/read")) {
      const cells = server.readCells("s1", body.range).cells;
      return new Response(JSON.stringify({ cells }), { status: 200, headers: { "content-type": "application/json" } });
    }
    if (path.endsWith("/cells")) {
      const headers = Object.fromEntries(new Headers(init.headers));
      const reply = server.write({ tab: "s1", body, headers });
      if (reply.status !== 200) {
        const err = reply.body as { error?: string; code?: string };
        throw new ApiError(reply.status, err.error ?? "the write failed", err.code, reply.body);
      }
      return new Response(JSON.stringify(reply.body), { status: 200, headers: { "content-type": "application/json" } });
    }
    throw new Error(`unexpected request ${path}`);
  });
});

function setup(initialCells: { r: number; c: number; i: string }[] = [], strict = false, user: string | null = null) {
  for (const cell of initialCells) {
    server.foreign("s1", "c-setup", [{ op: "set", r: cell.r, c: cell.c, input: cell.i }], { id: "u0", name: "Setup" });
  }
  const source = new SheetCellSource(server.snapshot("s1") as unknown as SheetSnapshot, {
    tab: "s1",
    readCells: async range => server.readCells("s1", range).cells as never,
  });
  const bus = createCoeditBus();
  const onReload = vi.fn();
  const hook = renderHook(
    () =>
      useSheetOps({
        ws: "w",
        workbookId: "wb1",
        tab: "s1",
        session: "sess",
        rev: server.rev,
        source,
        onReload,
        user,
        coedit: { enabled: true, client: ME, bus },
      }),
    strict ? { wrapper: StrictMode } : undefined,
  );
  return { source, bus, hook, onReload };
}

async function ready(bus: ReturnType<typeof createCoeditBus>) {
  await waitFor(() => expect(bus.from()).not.toBeNull());
}

describe("co-edit in useSheetOps", () => {
  it("restores a stored write from an effect, once, also under React.StrictMode", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 1, "restored")], baseRev: server.rev, writeId: "w-restored" }] });
    const { source, bus } = setup([], true, ME);
    await source.ensure(0, 40);
    await ready(bus);
    await waitFor(() => expect(server.cellsOf("s1").map(c => c.i)).toContain("restored"));
    const posts = calls.filter(c => c.path.endsWith("/cells"));
    expect(posts).toHaveLength(1);
    expect(new Headers(posts[0]!.init.headers).get("X-Egret-Sheet-Write")).toBe("w-restored");
  });

  it("CoeditRegistry sends nothing from its constructor; restore() starts its stored writes", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 1, "restored")], baseRev: server.rev, writeId: "w-restored" }] });
    const bus = createCoeditBus();
    const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
    await sleep(30);
    expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(0);
    registry.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1));
    registry.restore();
    await sleep(30);
    expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1);
    registry.dispose();
  });

  it("CoeditRegistry's workbook snapshot follows a renamed sheet", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s2", { writes: [], kept: { ops: [set(0, 0, "kept")], why: null }, name: "Old name" });
    const bus = createCoeditBus();
    const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
    registry.restore();
    registry.noteTabNames(["s2"], ["Old name"]);
    const hook = renderHook(() => useCoeditWorkbook(registry));
    await waitFor(() => expect(hook.result.current.kept).toHaveLength(1));
    expect(hook.result.current.kept[0]!.name).toBe("Old name");
    act(() => registry.noteTabNames(["s2"], ["Sales"]));
    await waitFor(() => expect(hook.result.current.kept[0]!.name).toBe("Sales"));
    registry.dispose();
  });

  it("moving a hung write to the one-editor store marks it sent so Reapply warns", async () => {
    sessionStorage.clear();
    const moveOp: CellOp = {
      op: "move",
      src: { tab: "s1", range: { r0: 0, c0: 0, r1: 0, c1: 0 } },
      dst: { r: 4, c: 4 },
    };
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [moveOp], baseRev: 7, writeId: "w-hung" }] });
    let release!: () => void;
    holds.push(new Promise<void>(resolve => (release = resolve)));
    const bus = createCoeditBus();
    const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
    registry.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1));
    const off = registry.turnOff();
    await waitFor(() => expect(loadUnsent(ME, "wb1")).not.toBeNull());
    const moved = loadUnsent(ME, "wb1")!;
    expect(moved.sent).toEqual([0]);
    const oneEditor = setup([], false, ME);
    await waitFor(() => expect(oneEditor.hook.result.current.kept?.rows).toHaveLength(1));
    expect(oneEditor.hook.result.current.kept?.canReapply).toBe(false);
    expect(oneEditor.hook.result.current.kept?.why).toMatch(/may already/i);
    release();
    await off;
    oneEditor.hook.unmount();
    registry.dispose();
  });

  it("the copied write's baseRev is kept in the one-editor store", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 1, "x")], baseRev: 7, writeId: "w-b3" }] });
    let release!: () => void;
    holds.push(new Promise<void>(resolve => (release = resolve)));
    const bus = createCoeditBus();
    const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
    registry.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1));
    const off = registry.turnOff();
    await waitFor(() => expect(loadUnsent(ME, "wb1")).not.toBeNull());
    expect(loadUnsent(ME, "wb1")!.baseRev).toBe(7);
    release();
    await off;
    registry.dispose();
  });

  it("an unmounted tab's drained write keeps the copy's baseRev in the one-editor store", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s2", { writes: [{ ops: [set(0, 0, "on budget")], baseRev: 9, writeId: "w-s2" }] });
    holds.push(Promise.reject(new TypeError("Failed to fetch")));
    const bus = createCoeditBus();
    const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
    registry.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1));
    await sleep(10);
    await registry.turnOff();
    expect(loadUnsent(ME, "wb1")?.baseRev).toBe(9);
    expect(loadUnsent(ME, "wb1")?.ops).toEqual([{ ...set(0, 0, "on budget"), tab: "s2" }]);
    registry.dispose();
  });

  it("drops off. entries after the write is replayed and lands", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 1, "hung")], baseRev: 7, writeId: "w-replay" }] });
    let releaseHung!: () => void;
    holds.push(new Promise<void>(resolve => (releaseHung = resolve)));
    const bus1 = createCoeditBus();
    const first = new CoeditRegistry({ client: ME, bus: bus1, ws: "w", workbookId: "wb1", user: ME });
    first.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1));
    const off = first.turnOff();
    await waitFor(() => expect(loadUnsent(ME, "wb1")).not.toBeNull());
    expect(loadUnsent(ME, "wb1")!.ops).toEqual([{ ...set(0, 1, "hung"), tab: "s1" }]);

    const bus2 = createCoeditBus();
    const second = new CoeditRegistry({ client: ME, bus: bus2, ws: "w", workbookId: "wb1", user: ME });
    second.restore();
    await waitFor(() => expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(2));
    await waitFor(() => expect(server.cellsOf("s1").map(c => c.i)).toContain("hung"));
    await waitFor(() => expect(loadUnsent(ME, "wb1")).toBeNull());
    releaseHung();
    await off;
    first.dispose();
    second.dispose();
  });

  it("a write that lands on one sheet leaves another sheet's hung text in the one-editor store", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 1, "one")], baseRev: 7, writeId: "w-one" }] });
    saveCoeditUnsent(ME, "wb1", "s2", { writes: [{ ops: [set(0, 2, "two")], baseRev: 7, writeId: "w-two" }] });
    const release: (() => void)[] = [];
    for (let i = 0; i < 2; i++) holds.push(new Promise<void>(resolve => release.push(resolve)));
    const registry = new CoeditRegistry({ client: ME, bus: createCoeditBus(), ws: "w", workbookId: "wb1", user: ME });
    registry.restore();
    const sent = () => calls.filter(c => c.path.endsWith("/cells"));
    await waitFor(() => expect(sent()).toHaveLength(2));
    const off = registry.turnOff();
    const kept = () => loadUnsent(ME, "wb1")?.ops ?? [];
    await waitFor(() => expect(kept()).toHaveLength(2));

    const first = sent().findIndex(c => c.path.includes("/tabs/s1/"));
    release[first]!();
    await waitFor(() => expect(server.cellsOf("s1").map(c => c.i)).toContain("one"));
    await sleep(30);
    expect(kept()).toContainEqual({ ...set(0, 2, "two"), tab: "s2" });

    release[1 - first]!();
    await off;
    expect(loadUnsent(ME, "wb1")).toBeNull();
    registry.dispose();
  });

  it("CoeditRegistry carries a closed sheet's trimmed-storage warning at workbook level", async () => {
    sessionStorage.clear();
    saveCoeditUnsent(ME, "wb1", "s2", { writes: [{ ops: [set(0, 0, "typed")], baseRev: server.rev, writeId: "w-s2" }] });
    const original = Storage.prototype.setItem;
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.includes(":coedit:s2")) throw new DOMException("full", "QuotaExceededError");
      return original.call(this, key, value);
    });
    try {
      holds.push(new Promise<void>(() => undefined));
      const bus = createCoeditBus();
      const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME });
      registry.noteTabNames(["s2"], ["Budget"]);
      registry.restore();
      const hook = renderHook(() => useCoeditWorkbook(registry));
      await waitFor(() => expect((hook.result.current.trimmed ?? []).map(t => t.tab)).toEqual(["s2"]));
      await waitFor(() => expect((hook.result.current.trimmed ?? [])[0]!.name).toBe("Budget"));
      registry.dispose();
    } finally {
      setItem.mockRestore();
    }
  });

  it("still sends under React.StrictMode (dev double mount)", async () => {
    const { source, bus, hook } = setup([], true);
    await source.ensure(0, 40);
    await ready(bus);
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(0, 1, "strict")]);
    });
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(source.isPending(0, 1)).toBe(false));
    expect(server.cellsOf("s1").map(c => c.i)).toContain("strict");
    expect(calls.filter(c => c.path.endsWith("/cells"))).toHaveLength(1);
  });

  it("sends base_rev, client and the write id, shows typed text at once and clears it on the read", async () => {
    const { source, bus, hook } = setup();
    await source.ensure(0, 40);
    await ready(bus);
    let release!: () => void;
    holds.push(new Promise<void>(resolve => (release = resolve)));
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(0, 1, "hello")]);
    });
    await waitFor(() => expect(source.display(0, 1)).toBe("hello"));
    expect(source.isPending(0, 1)).toBe(true);
    release();
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(source.isPending(0, 1)).toBe(false));
    expect(source.display(0, 1)).toBe("hello");
    const posts = calls.filter(c => c.path.endsWith("/cells"));
    expect(posts).toHaveLength(1);
    const body = JSON.parse(posts[0]!.init.body as string) as { base_rev: number; client: string; ops: CellOp[] };
    expect(body.base_rev).toBe(10);
    expect(body.client).toBe(ME);
    expect(body.ops).toEqual([set(0, 1, "hello")]);
    const headers = new Headers(posts[0]!.init.headers);
    expect(headers.get("X-Egret-Sheet-Write")).toMatch(/\S/);
    expect(headers.get("If-Match")).toBeNull();
    // No lease route was called.
    expect(calls.some(c => c.path.includes("/edit"))).toBe(false);
    expect(server.cellsOf("s1").map(c => c.i)).toContain("hello");
    expect(hook.result.current.notice ?? null).toBeNull();
  });

  it("warns on leaving the page while a change is not saved, and not after", async () => {
    const { source, bus, hook } = setup();
    await source.ensure(0, 40);
    await ready(bus);
    const leave = () => {
      const event = new Event("beforeunload", { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };
    let release!: () => void;
    holds.push(new Promise<void>(resolve => (release = resolve)));
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(0, 1, "hello")]);
    });
    await waitFor(() => expect(leave()).toBe(true));
    release();
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(leave()).toBe(false));
  });

  it("reads once for someone else's edits event and not at all for my own", async () => {
    const { source, bus } = setup();
    await source.ensure(0, 40);
    await ready(bus);
    const before = server.reads;
    const foreign = server.foreign("s1", "c-lan", [{ op: "set", r: 1, c: 2, input: "lan" }]);
    act(() => bus.edits(foreign.event as unknown as EditsEvent));
    await waitFor(() => expect(server.reads).toBe(before + 1));
    await waitFor(() => expect(source.display(1, 2)).toBe("lan"));

    act(() =>
      bus.edits({
        rev: foreign.event.rev + 1,
        author: { id: "u1", name: "Ada" },
        client: ME,
        steps: [{ step: "cells", tab: "s1", ranges: [{ r0: 3, c0: 3, r1: 3, c1: 3 }] }],
        refresh_min_ms: 0,
      }),
    );
    await sleep(20);
    expect(server.reads).toBe(before + 1);
  });

  it("flashes a cell of mine another person changes and names it in the notice for the status bar", async () => {
    const { source, bus, hook } = setup();
    await source.ensure(0, 40);
    await ready(bus);
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(3, 2, "mine")]);
    });
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(source.isPending(3, 2)).toBe(false));
    const foreign = server.foreign("s1", "c-lan", [{ op: "set", r: 3, c: 2, input: "theirs" }]);
    act(() => bus.edits(foreign.event as unknown as EditsEvent));
    await waitFor(() => expect(hook.result.current.notice).toBe("Lan changed C4"));
    expect(hook.result.current.flash).toMatchObject({ tab: "s1", r: 3, c: 2, who: "Lan" });
    expect(typeof hook.result.current.flash?.color).toBe("number");
  });

  it("reports a dropped write's sentence from the answer", async () => {
    const { source, bus, hook } = setup();
    await source.ensure(0, 40);
    await ready(bus);
    apiFetch.mockImplementationOnce(async (path: string) => {
      if (path.endsWith("/cells")) {
        return new Response(
          JSON.stringify({
            rev: server.rev + 1,
            version: 1,
            changed: [],
            styles: [],
            inverse: [],
            rows: 40,
            cols: 26,
            reload: false,
            dropped: [{ index: 0, cells: 2, reason: "deleted", by: { id: "u2", name: "Lan" } }],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response(JSON.stringify({ cells: [] }), { status: 200, headers: { "content-type": "application/json" } });
    });
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(0, 0, "gone")]);
    });
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(hook.result.current.notice).toBe("Lan deleted those rows, so 2 of your changes had no place."));
  });
});
