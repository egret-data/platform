import { renderHook, act } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { EditState, PresenceEvent } from "@/api/generated/model";
import { editState } from "../collab/__tests__/fixtures";
import { useWorkbookLive } from "../collab/useWorkbookLive";
import { PresenceStore, createPresenceSender } from "./presenceStore";

const lan = { id: "u2", name: "Lan" };
const event = (over: Partial<PresenceEvent> = {}): PresenceEvent => ({
  client: "c2",
  user: lan,
  color: 3,
  tab: "s1",
  sel: { r0: 6, c0: 1, r1: 6, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const enc = new TextEncoder();
const frame = (name: string, data: unknown) => `event: ${name}\ndata: ${JSON.stringify(data)}\n\n`;

describe("presence with co-editing off (EditState.mode absent)", () => {
  it("a disabled store ignores presence events and runs no timer", () => {
    const store = new PresenceStore({ ownClient: "c1", ownUserId: "u1" });
    store.apply(event());
    expect(store.getRosterSnapshot()).toEqual([]);
    expect(store.entries()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("a disabled sender sends nothing and schedules no timer, however often the place changes", async () => {
    const post = vi.fn(async () => undefined);
    const sender = createPresenceSender({ enabled: false, client: "c1", post });
    for (let i = 0; i < 20; i++) sender.update({ tab: "s1", sel: { r0: i, c0: 0, r1: i, c1: 0 }, editing: false });
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(post).not.toHaveBeenCalled();
    sender.dispose();
  });

  it("a lease-mode stream ignores a presence event, asks for no presence POST and changes nothing", async () => {
    const log: string[] = [];
    const presence = vi.fn();
    const mode = vi.fn();
    let ctl!: ReadableStreamDefaultController<Uint8Array>;
    const fetcher = vi.fn(async (path: string): Promise<Response> => {
      log.push(path);
      const body = new ReadableStream<Uint8Array>({ start(c) { ctl = c; } });
      return new Response(body, { status: 200, headers: { "Content-Type": "text/event-stream" } });
    });
    const hook = renderHook(() => useWorkbookLive("w", "wb", "c1", {
      fetcher,
      getShown: () => ({ rev: 0, layout_rev: 0, doc_rev: 0, tabKind: "sheet" as const }),
      onCells: async () => "done" as const,
      onReopen: async () => "done" as const,
      onPresenceMode: mode,
      onPresence: presence,
    }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const lease = editState() satisfies EditState;
    expect(lease.mode).toBeUndefined();
    await act(async () => {
      ctl.enqueue(enc.encode(frame("hello", lease) + frame("presence", event())));
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(mode).toHaveBeenCalledWith(false);
    expect(presence).not.toHaveBeenCalled();
    expect(log.filter(path => path.includes("/presence"))).toEqual([]);
    expect(log.every(path => path.includes("/stream"))).toBe(true);
    hook.unmount();
  });
});
