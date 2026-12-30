// Text that left the editor is in the queue or visibly unsent at every moment, also while the queue's module is not there.
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetSnapshot } from "@/api/generated/model";
import { COEDIT_GATE } from "../collab/gate";
import { loadCoeditUnsent, saveCoeditUnsent } from "../collab/unsentStore";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import type { CellOp } from "../grid/sheet/types";
import { useSheetOps } from "../grid/sheet/useSheetOps";
import { CoeditMockServer } from "./__tests__/coeditServer";
import { CoeditRegistry, createCoeditBus } from "./useCoedit";

const ME = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  apiFetch: (...args: unknown[]) => apiFetch(...args),
}));

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const sleep = (ms = 0) => new Promise(resolve => setTimeout(resolve, ms));

let server: CoeditMockServer;
let posts: { writeId: string | null }[];
/** What the next writes do before the server sees them. */
let gates: (() => Promise<void>)[];
const registries: CoeditRegistry[] = [];

beforeEach(() => {
  sessionStorage.clear();
  server = new CoeditMockServer();
  server.refreshMinMs = 0;
  posts = [];
  gates = [];
  apiFetch.mockReset();
  apiFetch.mockImplementation(async (path: string, init: RequestInit = {}) => {
    const body = typeof init.body === "string" && init.body !== "" ? JSON.parse(init.body) : undefined;
    const json = (value: unknown) => new Response(JSON.stringify(value), { status: 200, headers: { "content-type": "application/json" } });
    if (path.endsWith("/cells/read")) return json({ cells: server.readCells("s1", body.range).cells });
    const headers = Object.fromEntries(new Headers(init.headers));
    posts.push({ writeId: headers["x-egret-sheet-write"] ?? null });
    await gates.shift()?.();
    const reply = server.write({ tab: "s1", body, headers });
    if (reply.status !== 200) {
      const err = reply.body as { error?: string; code?: string };
      throw new ApiError(reply.status, err.error ?? "the write failed", err.code, reply.body);
    }
    return json(reply.body);
  });
});

afterEach(() => {
  for (const registry of registries.splice(0)) registry.dispose();
});

type Load = () => Promise<typeof import("./coeditQueue")>;

/** A module load the test lets through, or breaks, when it wants. */
function controlledLoad() {
  const waiting: { ok: () => void; fail: () => void }[] = [];
  const load: Load = () =>
    new Promise((resolve, reject) => {
      waiting.push({
        ok: () => void import("./coeditQueue").then(resolve),
        fail: () => reject(new TypeError("Failed to fetch dynamically imported module")),
      });
    });
  return { load, waiting };
}

function newSource() {
  return new SheetCellSource(server.snapshot("s1") as unknown as SheetSnapshot, { tab: "s1", readCells: async range => server.readCells("s1", range).cells as never });
}

function setup(load?: Load, reloadPage = vi.fn()) {
  const source = newSource();
  const bus = createCoeditBus();
  const registry = new CoeditRegistry({ client: ME, bus, ws: "w", workbookId: "wb1", user: ME, load, reloadPage });
  registries.push(registry);
  registry.restore();
  const hook = renderHook(() =>
    useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: server.rev, source, onReload: vi.fn(), user: ME, coedit: { enabled: true, client: ME, bus, registry } }),
  );
  return { source, bus, hook, registry, reloadPage };
}

const serverInputs = () => server.cellsOf("s1").map(c => c.i);
const stored = () => loadCoeditUnsent(ME, "wb1", "s1")?.writes.flatMap(w => w.ops) ?? [];

describe("co-edit: typed while the queue's module is not loaded yet", () => {
  it("is shown in its cell, stored, counted unsent, and sent once when the module arrives", async () => {
    const { load, waiting } = controlledLoad();
    const { source, hook, registry } = setup(load);
    act(() => void hook.result.current.submit([set(0, 0, "early")]));
    expect(source.isPending(0, 0)).toBe(true);
    expect(stored()).toEqual([expect.objectContaining({ input: "early" })]);
    expect(hook.result.current.pending).toBeGreaterThan(0);
    expect(registry.workbookSnapshot().unsent).toBe(true);
    expect(hook.result.current.settled()).toBe(false);

    await act(async () => waiting[0]!.ok());
    await waitFor(() => expect(serverInputs()).toEqual(["early"]));
    await sleep(20);
    expect(posts).toHaveLength(1);
    await waitFor(() => expect(registry.workbookSnapshot().unsent).toBe(false));
    expect(stored()).toEqual([]);
  });
});

describe("co-edit: the module did not load (offline right after opening)", () => {
  it("keeps what was typed before and after, and tries again when the connection returns", async () => {
    const { load, waiting } = controlledLoad();
    const { source, hook, registry, reloadPage } = setup(load);
    act(() => void hook.result.current.submit([set(0, 0, "before")]));
    await act(async () => waiting[0]!.fail());
    let refused = false;
    act(() => void hook.result.current.submit([set(1, 0, "after")]).catch(() => (refused = true)));
    await act(() => sleep());
    expect(refused).toBe(false);
    expect(source.isPending(0, 0) && source.isPending(1, 0)).toBe(true);
    expect(stored()).toHaveLength(2);
    expect(registry.workbookSnapshot().unsent).toBe(true);
    expect(hook.result.current.kept?.copyText).toContain("after");

    act(() => void window.dispatchEvent(new Event("online")));
    expect(waiting).toHaveLength(2);
    await act(async () => waiting[1]!.ok());
    await waitFor(() => expect(serverInputs()).toEqual(["before", "after"]));
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept).toBeNull();
    expect(reloadPage).not.toHaveBeenCalled();
  });

  it("reloads the page once when the retry fails too (the browser remembers a failed import), and the reload sends it", async () => {
    const { load, waiting } = controlledLoad();
    const first = setup(load);
    act(() => void first.hook.result.current.submit([set(0, 0, "typed")]));
    await act(async () => waiting[0]!.fail());
    act(() => void window.dispatchEvent(new Event("online")));
    await act(async () => waiting[1]!.fail());
    expect(first.reloadPage).toHaveBeenCalledTimes(1);
    act(() => void window.dispatchEvent(new Event("online")));
    await act(async () => waiting[2]!.fail());
    expect(first.reloadPage).toHaveBeenCalledTimes(1);

    first.hook.unmount();
    first.registry.dispose();
    setup();
    await waitFor(() => expect(serverInputs()).toEqual(["typed"]));
    await sleep(20);
    expect(posts).toHaveLength(1);
  });
});

describe("co-edit: a write restored after a reload", () => {
  it("is shown in its cell while it waits", async () => {
    saveCoeditUnsent(ME, "wb1", "s1", { writes: [{ ops: [set(0, 0, "restored")], baseRev: server.rev, writeId: "w-1" }] });
    gates.push(() => new Promise<void>(() => undefined));
    const { source } = setup();
    await waitFor(() => expect(posts).toHaveLength(1));
    expect(source.isPending(0, 0)).toBe(true);
  });
});

describe("co-edit: the sheet is opened again while a write waits", () => {
  it("shows the text on the new cells", async () => {
    gates.push(() => new Promise<void>(() => undefined));
    const { source, hook, bus } = setup();
    await waitFor(() => expect(bus.from()).not.toBeNull());
    act(() => void hook.result.current.submit([set(0, 0, "waits")]));
    source.replace(server.snapshot("s1") as unknown as SheetSnapshot);
    act(() => hook.result.current.redraw?.());
    expect(source.isPending(0, 0)).toBe(true);
  });
});

describe("typed before the screen knew the workbook is edited together", () => {
  it("stays visibly unsent when co-editing starts, and when it fails and cannot be sent again as typing", async () => {
    let fail = () => {};
    gates.push(
      () =>
        new Promise<void>((_, reject) => {
          fail = () => reject(new TypeError("offline"));
        }),
    );
    const source = newSource();
    const bus = createCoeditBus();
    const hook = renderHook(
      ({ on }: { on: boolean }) =>
        useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: server.rev, source, onReload: vi.fn(), user: ME, gate: COEDIT_GATE, ...(on ? { coedit: { enabled: true, client: ME, bus } } : {}) }),
      { initialProps: { on: false } },
    );
    act(() => void hook.result.current.submit([set(0, 0, "legacy"), { op: "insert_rows", at: 3, count: 1 }]).catch(() => undefined));
    await waitFor(() => expect(posts).toHaveLength(1));
    hook.rerender({ on: true });
    await waitFor(() => expect(bus.from()).not.toBeNull());
    expect(hook.result.current.pending).toBeGreaterThan(0);
    expect(hook.result.current.settled()).toBe(false);
    await act(async () => {
      fail();
      await sleep();
    });
    expect(JSON.stringify([hook.result.current.problem?.unsent, hook.result.current.kept?.copyText])).toContain("legacy");
    expect(hook.result.current.settled()).toBe(false);
  });
});

describe("typed before the screen knew, and the one-editor write got no success", () => {
  const start = () => {
    const source = newSource();
    const bus = createCoeditBus();
    const hook = renderHook(
      ({ on }: { on: boolean }) =>
        useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: server.rev, source, onReload: vi.fn(), user: ME, gate: COEDIT_GATE, ...(on ? { coedit: { enabled: true, client: ME, bus } } : {}) }),
      { initialProps: { on: false } },
    );
    return { source, bus, hook };
  };
  const offline = () => Promise.reject<void>(new TypeError("Failed to fetch"));

  it("is sent once co-editing starts, under the same write id, and leaves no error behind", async () => {
    gates.push(offline);
    const { hook } = start();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "early")])));
    expect(hook.result.current.problem?.unsent).toHaveLength(1);
    hook.rerender({ on: true });
    await waitFor(() => expect(serverInputs()).toEqual(["early"]));
    expect(posts).toHaveLength(2);
    expect(posts[1]!.writeId).toBe(posts[0]!.writeId);
    await waitFor(() => expect(hook.result.current.pending).toBe(0));
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept).toBeNull();
    expect(hook.result.current.settled()).toBe(true);
  });

  it("is sent once when the failure comes after co-editing started", async () => {
    let fail = () => {};
    gates.push(() => new Promise<void>((_, reject) => (fail = () => reject(new TypeError("Failed to fetch")))));
    const { hook } = start();
    act(() => void hook.result.current.submit([set(0, 0, "late")]).catch(() => undefined));
    await waitFor(() => expect(posts).toHaveLength(1));
    hook.rerender({ on: true });
    await act(async () => {
      fail();
      await sleep();
    });
    await waitFor(() => expect(serverInputs()).toEqual(["late"]));
    await sleep(20);
    expect(posts).toHaveLength(2);
    expect(hook.result.current.problem).toBeNull();
  });

  it("is not sent again when the server refused the text itself", async () => {
    gates.push(() => Promise.reject(new ApiError(409, "someone changed this", "op_rejected")));
    const { hook, bus } = start();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "refused")])));
    hook.rerender({ on: true });
    await waitFor(() => expect(bus.from()).not.toBeNull());
    await sleep(20);
    expect(posts).toHaveLength(1);
    expect(hook.result.current.problem?.unsent).toHaveLength(1);
  });
});

describe("text taken over from one editor is sent on the revision it was typed on", () => {
  const takeOver = (readRev: () => number | null = () => server.rev) => {
    const source = newSource();
    const bus = createCoeditBus();
    const hook = renderHook(
      ({ on }: { on: boolean }) =>
        useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: readRev(), source, onReload: vi.fn(), user: ME, gate: COEDIT_GATE, ...(on ? { coedit: { enabled: true, client: ME, bus } } : {}) }),
      { initialProps: { on: false } },
    );
    return { source, bus, hook };
  };
  const cells = () => server.cellsOf("s1");

  it("moves the text past a row inserted above and leaves the colleague's row", async () => {
    gates.push(() => Promise.reject(new ApiError(409, "someone changed this", "version_conflict", { error: "someone changed this", code: "version_conflict", details: { current_rev: 11 } })));
    const { hook } = takeOver();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "mine")])));
    expect(hook.result.current.problem?.code).toBe("version_conflict");
    server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }], { id: "u2", name: "Lan" });
    server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }, { op: "set", r: 0, c: 1, input: "above" }], { id: "u2", name: "Lan" });
    hook.rerender({ on: true });
    await waitFor(() => expect(cells().some(cell => cell.i === "mine")).toBe(true));
    expect(server.requests.at(-1)?.body).toMatchObject({ base_rev: 10 });
    expect(cells().find(cell => cell.r === 1 && cell.c === 0)?.i).toBe("mine");
    expect(cells().find(cell => cell.r === 0 && cell.c === 0)).toBeUndefined();
    expect(cells().find(cell => cell.r === 0 && cell.c === 1)?.i).toBe("above");
  });

  it("keeps the typed-on revision without a row insert, and refuses with the usual notice rather than overwriting", async () => {
    gates.push(() => Promise.reject(new ApiError(409, "someone changed this", "version_conflict", { error: "someone changed this", code: "version_conflict", details: { current_rev: 11 } })));
    const { hook } = takeOver();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "mine")])));
    server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }], { id: "u2", name: "Lan" });
    server.nextError = req =>
      req.body.base_rev === 10
        ? { status: 409, body: { error: "Lan changed this at the same time. Your change was not made.", code: "op_rejected", details: { index: 0, reason: "changed", by: { id: "u2", name: "Lan" } } } }
        : null;
    hook.rerender({ on: true });
    await waitFor(() => expect(hook.result.current.refusal).toContain("Lan changed this at the same time"));
    expect(server.requests.at(-1)?.body).toMatchObject({ base_rev: 10 });
    expect(hook.result.current.kept?.copyText).toContain("mine");
    expect(cells().find(cell => cell.r === 0 && cell.c === 0)?.i).toBe("theirs");
  });

  it("keeps the typed-on revision after a network failure while one editor was waiting", async () => {
    gates.push(() => Promise.reject(new TypeError("Failed to fetch")));
    const { hook } = takeOver();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "mine")])));
    expect(hook.result.current.problem?.uncertain).toBe(true);
    server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }], { id: "u2", name: "Lan" });
    server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }], { id: "u2", name: "Lan" });
    hook.rerender({ on: true });
    await waitFor(() => expect(cells().some(cell => cell.i === "mine")).toBe(true));
    expect(server.requests.at(-1)?.body).toMatchObject({ base_rev: 10 });
    expect(cells().find(cell => cell.r === 1 && cell.c === 0)?.i).toBe("mine");
    expect(cells().find(cell => cell.r === 0 && cell.c === 0)).toBeUndefined();
    expect(posts[1]!.writeId).toBe(posts[0]!.writeId);
  });

  it("puts the text on the visible list instead of sending it when the revision is not known", async () => {
    gates.push(() => Promise.reject(new ApiError(409, "someone changed this", "version_conflict", { error: "someone changed this", code: "version_conflict", details: { current_rev: 11 } })));
    const { hook } = takeOver(() => 0);
    await act(async () => void (await hook.result.current.submit([set(0, 0, "unknown revision")])));
    hook.rerender({ on: true });
    await act(async () => sleep(20));
    expect(posts).toHaveLength(1);
    expect(hook.result.current.kept?.copyText).toContain("unknown revision");
  });

  it("lists the text when the server says its typed-on revision is too old and does not send it again", async () => {
    gates.push(() => Promise.reject(new ApiError(409, "someone changed this", "version_conflict", { error: "someone changed this", code: "version_conflict", details: { current_rev: 11 } })));
    const { hook } = takeOver();
    await act(async () => void (await hook.result.current.submit([set(0, 0, "too old")])));
    server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }], { id: "u2", name: "Lan" });
    server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }], { id: "u2", name: "Lan" });
    server.logFloor = 11;
    hook.rerender({ on: true });
    await waitFor(() => expect(hook.result.current.kept?.copyText).toContain("too old"));
    expect(hook.result.current.problem?.code).toBe("version_too_old");
    expect(server.requests.at(-1)?.body).toMatchObject({ base_rev: 10 });
    await act(async () => sleep(20));
    expect(posts).toHaveLength(2);
  });
});
