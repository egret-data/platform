import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { SheetSnapshot } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import { useSheetOps } from "../grid/sheet/useSheetOps";
import { CoeditMockServer } from "./__tests__/coeditServer";
import { createCoeditBus } from "./useCoedit";

const CLIENT = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";
const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  apiFetch: (...args: unknown[]) => apiFetch(...args),
}));

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });

let server: CoeditMockServer;
let calls: { path: string; init: RequestInit }[];

beforeEach(() => {
  server = new CoeditMockServer();
  server.refreshMinMs = 0;
  calls = [];
  apiFetch.mockReset();
  apiFetch.mockImplementation(async (path: string, init: RequestInit = {}) => {
    calls.push({ path, init });
    const body = typeof init.body === "string" && init.body !== "" ? JSON.parse(init.body) : undefined;
    if (path.endsWith("/cells/read")) {
      return new Response(JSON.stringify({ cells: server.readCells("s1", body.range).cells }), { status: 200, headers: { "content-type": "application/json" } });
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

function setup() {
  const source = new SheetCellSource(server.snapshot("s1") as unknown as SheetSnapshot, {
    tab: "s1",
    readCells: async range => server.readCells("s1", range).cells as never,
  });
  const bus = createCoeditBus();
  const hook = renderHook(() =>
    useSheetOps({
      ws: "w",
      workbookId: "wb1",
      tab: "s1",
      session: "sess",
      rev: server.rev,
      source,
      onReload: vi.fn(),
      coedit: { enabled: true, client: CLIENT, bus },
    }),
  );
  return { source, bus, hook };
}

describe("co-editing T14: undo through useCoedit", () => {
  it("exposes canUndo, undo sends undo: true with the write's rev, and redo sends the undo write's rev", async () => {
    const { source, bus, hook } = setup();
    await source.ensure(0, 40);
    await waitFor(() => expect(bus.from()).not.toBeNull());
    let submitting: Promise<void> = Promise.resolve();
    act(() => {
      submitting = hook.result.current.submit([set(0, 1, "hello")]);
    });
    await act(async () => {
      await submitting;
    });
    await waitFor(() => expect(hook.result.current.canUndo).toBe(true));
    expect(hook.result.current.undoTop()).not.toBeUndefined();
    let undoing: Promise<void> = Promise.resolve();
    act(() => {
      undoing = hook.result.current.undo();
    });
    await act(async () => {
      await undoing;
    });
    await waitFor(() => expect(hook.result.current.canUndo).toBe(false));
    expect(hook.result.current.canRedo).toBe(true);
    const posts = calls.filter(c => c.path.endsWith("/cells"));
    expect(posts).toHaveLength(2);
    const undoBody = JSON.parse(posts[1]!.init.body as string) as { undo?: boolean; base_rev?: number };
    expect(undoBody.undo).toBe(true);
    expect(undoBody.base_rev).toBe(server.log[0]!.seq);
    expect(server.cellsOf("s1").some(c => c.i === "hello")).toBe(false);
    let redoing: Promise<void> = Promise.resolve();
    act(() => {
      redoing = hook.result.current.redo();
    });
    await act(async () => {
      await redoing;
    });
    await waitFor(() => expect(hook.result.current.canRedo).toBe(false));
    expect(server.cellsOf("s1").find(c => c.r === 0 && c.c === 1)?.i).toBe("hello");
    const redoBody = JSON.parse(calls.filter(c => c.path.endsWith("/cells"))[2]!.init.body as string) as { undo?: boolean; base_rev?: number };
    expect(redoBody.undo).toBe(true);
    expect(redoBody.base_rev).toBe(server.log[1]!.seq);
  });
});
