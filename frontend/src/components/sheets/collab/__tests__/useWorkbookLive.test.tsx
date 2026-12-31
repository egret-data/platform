import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { useWorkbookLive, type RefreshResult, type UseWorkbookLiveOptions } from "../useWorkbookLive";
import { editState } from "./fixtures";

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const enc = new TextEncoder();
const frame = (event: string, data: unknown) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
const rev = (r: number, extra: Record<string, number> = {}) => frame("rev", { rev: r, version: 3, layout_rev: 2, doc_rev: 4, refresh_min_ms: 1000, ...extra });
const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

/** A stream the test writes to; every request is logged. */
function fakeServer() {
  const log: string[] = [];
  let send!: (t: string) => void;
  let refuse: number | null = null;
  const fetcher = vi.fn(async (path: string, init?: RequestInit) => {
    log.push(path);
    if (refuse !== null) throw new ApiError(refuse, "refused");
    if (!path.includes("/stream")) return new Response(JSON.stringify(editState()), { status: 200 });
    const body = new ReadableStream<Uint8Array>({
      start: c => {
        send = t => c.enqueue(enc.encode(t));
        init?.signal?.addEventListener("abort", () => {
          try {
            c.error(new DOMException("aborted", "AbortError"));
          } catch {
            /* closed */
          }
        });
      },
    });
    return new Response(body, { status: 200 });
  });
  return { log, fetcher, send: (t: string) => send(t), refuseWith: (s: number) => (refuse = s) };
}

function mount(over: Partial<UseWorkbookLiveOptions> = {}, shownRev = 10, refuse?: number, shownNumbers = { layout_rev: 2, doc_rev: 4 }) {
  const server = fakeServer();
  if (refuse !== undefined) server.refuseWith(refuse);
  const onCells = vi.fn(async (): Promise<RefreshResult> => "done");
  const onReopen = vi.fn(async (): Promise<RefreshResult> => "done");
  const hook = renderHook(() => useWorkbookLive("w1", "b1", "c1", { getShown: () => ({ rev: shownRev, ...shownNumbers, tabKind: "sheet" }), onCells, onReopen, fetcher: server.fetcher, ...over }));
  return { server, onCells, onReopen, ...hook };
}

describe("useWorkbookLive", () => {
  it("shows the live state from hello and reads nothing when the screen is already at that revision", async () => {
    const { server, result, onCells, onReopen } = mount();
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    expect(result.current.live).toBe("stream");
    expect(result.current.state?.rev).toBe(10);
    expect(onCells).not.toHaveBeenCalled();
    expect(onReopen).not.toHaveBeenCalled();
  });

  it("a rev above the screen reads the cells once, and the same rev again reads nothing", async () => {
    const { server, result, onCells, onReopen } = mount();
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(rev(11)));
    await tick(0);
    expect(onCells).toHaveBeenCalledTimes(1);
    act(() => server.send(rev(11) + rev(11)));
    await tick(10_000);
    expect(onCells).toHaveBeenCalledTimes(1);
    expect(onReopen).not.toHaveBeenCalled();
    expect(result.current.state?.rev).toBe(11);
  });

  it("a layout_rev above the one heard reopens, and a doc_rev above it too", async () => {
    const { server, onCells, onReopen } = mount();
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10, layout_rev: 2, doc_rev: 4 }))));
    await tick(0);
    act(() => server.send(rev(11, { layout_rev: 3 })));
    await tick(0);
    expect(onReopen).toHaveBeenCalledTimes(1);
    expect(onCells).not.toHaveBeenCalled();
    await tick(10_000);
    act(() => server.send(rev(12, { layout_rev: 3, doc_rev: 5 })));
    await tick(0);
    expect(onReopen).toHaveBeenCalledTimes(2);
  });

  it("a first hello ahead of the screen only in rev reads the cells: the screen's own layout_rev and doc_rev are the baseline", async () => {
    const { server, onCells, onReopen } = mount({}, 9);
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10, layout_rev: 2, doc_rev: 4 }))));
    await tick(0);
    expect(onCells).toHaveBeenCalledTimes(1);
    expect(onReopen).not.toHaveBeenCalled();
  });

  it("a first hello whose layout_rev is above the one the screen shows reopens", async () => {
    const { server, onReopen } = mount({}, 9, undefined, { layout_rev: 1, doc_rev: 4 });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10, layout_rev: 2, doc_rev: 4 }))));
    await tick(0);
    expect(onReopen).toHaveBeenCalledTimes(1);
  });

  it("20 events in one second read the cells once and then once more", async () => {
    // The pause is `refresh_min_ms` ±20%: the burst has to end inside the shortest one (800 ms), pinned here.
    vi.spyOn(Math, "random").mockReturnValue(0);
    const { server, onCells } = mount();
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    for (let i = 0; i < 20; i++) {
      act(() => server.send(rev(11 + i)));
      await tick(35);
    }
    expect(onCells).toHaveBeenCalledTimes(1);
    await tick(5000);
    expect(onCells).toHaveBeenCalledTimes(2);
  });

  it("a slow read (2 s) keeps the next one 8 s after it ended, and the newest state is read at the end", async () => {
    const slow = vi.fn(async (): Promise<RefreshResult> => {
      await new Promise(r => setTimeout(r, 2000));
      return "done";
    });
    const { server } = mount({ onCells: slow });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(rev(11)));
    await tick(2100);
    act(() => server.send(rev(12)));
    await tick(7000);
    expect(slow).toHaveBeenCalledTimes(1);
    await tick(2000);
    expect(slow).toHaveBeenCalledTimes(2);
  });

  it("busy (own unsaved work) asks again a second later instead of dropping the change", async () => {
    let busy = true;
    const onCells = vi.fn(async (): Promise<RefreshResult> => (busy ? "busy" : "done"));
    const { server } = mount({ onCells });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(rev(11)));
    await tick(0);
    expect(onCells).toHaveBeenCalledTimes(1);
    busy = false;
    await tick(3000);
    expect(onCells).toHaveBeenCalledTimes(2);
    await tick(60_000);
    expect(onCells).toHaveBeenCalledTimes(2);
  });

  it("the event of an own save that comes before its answer loads nothing once the answer is here; somebody else's change still does", async () => {
    let shown = { rev: 10, layout_rev: 2, doc_rev: 4 };
    let saving = true;
    const onReopen = vi.fn(async (): Promise<RefreshResult> => (saving ? "busy" : "done"));
    const { server } = mount({ onReopen, getShown: () => ({ ...shown, tabKind: "sheet" }) });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(rev(11, { doc_rev: 5 })));
    await tick(0);
    expect(onReopen).toHaveBeenCalledTimes(1);
    saving = false;
    shown = { rev: 11, layout_rev: 2, doc_rev: 5 };
    await tick(60_000);
    expect(onReopen).toHaveBeenCalledTimes(1);
    act(() => server.send(rev(12, { doc_rev: 6 })));
    await tick(3000);
    expect(onReopen).toHaveBeenCalledTimes(2);
  });

  it("a refresh point that moved while the screen was busy is still read", async () => {
    let busy = true;
    const onReopen = vi.fn(async (): Promise<RefreshResult> => (busy ? "busy" : "done"));
    const { server } = mount({ onReopen, getShown: () => ({ rev: 10, layout_rev: 2, doc_rev: 4, tabKind: "data" }) });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(frame("refresh", { refresh_point_at: "2026-12-28T01:00:00Z" })));
    await tick(0);
    busy = false;
    await tick(3000);
    expect(onReopen).toHaveBeenCalledTimes(2);
  });

  it("revoked and trashed close the view for good and read nothing", async () => {
    const { server, result, onCells } = mount();
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(frame("revoked", {})));
    await tick(0);
    expect(result.current.closed).toBe("revoked");
    act(() => server.send(rev(11)));
    await tick(60_000);
    expect(onCells).not.toHaveBeenCalled();
  });

  it.each([501, 404])("a %i leaves the live view off: no state, no message, one request and no more", async status => {
    const { server, result, onCells, onReopen } = mount({}, 10, status);
    await tick(0);
    await tick(10 * 60_000);
    expect(result.current).toEqual({ state: null, live: "off", closed: null });
    expect(server.log).toHaveLength(1);
    expect(onCells).not.toHaveBeenCalled();
    expect(onReopen).not.toHaveBeenCalled();
  });

  it("unmount closes the stream and nothing is asked again", async () => {
    const { server, unmount } = mount();
    await tick(0);
    unmount();
    await tick(10 * 60_000);
    expect(server.log).toHaveLength(1);
  });

  it("disabled asks nothing", async () => {
    const { server } = mount({ enabled: false });
    await tick(60_000);
    expect(server.log).toEqual([]);
  });

  it("a comments event asks the comments to reload and reads no cells", async () => {
    const onComments = vi.fn();
    const { server, onCells } = mount({ onComments });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    await tick(0);
    act(() => server.send(frame("comments", { rev: 10 })));
    await tick(0);
    expect(onComments).toHaveBeenCalledTimes(1);
    expect(onCells).not.toHaveBeenCalled();
  });

  it("tells of each newer revision once, whatever the open tab shows, and not of one the screen has", async () => {
    const onNews = vi.fn();
    const { server, onCells } = mount({ onNews, getShown: () => ({ rev: 10, layout_rev: 2, doc_rev: 4, tabKind: "other" }) });
    await tick(0);
    act(() => server.send(frame("hello", editState({ rev: 10 }))));
    act(() => server.send(rev(10)));
    await tick(0);
    expect(onNews).not.toHaveBeenCalled();
    act(() => server.send(rev(11)));
    act(() => server.send(rev(11)));
    await tick(0);
    expect(onNews).toHaveBeenCalledTimes(1);
    act(() => server.send(rev(12)));
    await tick(0);
    expect(onNews).toHaveBeenCalledTimes(2);
    expect(onCells).not.toHaveBeenCalled();
  });
});
