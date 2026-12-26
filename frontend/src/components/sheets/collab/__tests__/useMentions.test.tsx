import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { Mention } from "@/api/generated/model";
import { useMentions, type MentionsClient } from "../useMentions";

export function mention(over: Partial<Mention> = {}): Mention {
  return {
    comment: "c1",
    thread: "t1",
    workbook: { id: "w1", name: "Sales Q4" },
    author: { id: "u-lan", name: "Lan" },
    at: "2026-12-25T09:00:00Z",
    read: false,
    ...over,
  };
}

function client(over: Partial<MentionsClient> = {}): MentionsClient {
  return {
    list: vi.fn(async () => ({ mentions: [mention(), mention({ comment: "c2", thread: "t2", read: true })], next: null, unread_count: 1 })),
    markRead: vi.fn(async () => undefined),
    ...over,
  };
}

/** The client is made once, outside the render, as the page does. */
const hook = (c: MentionsClient | null) => renderHook(() => useMentions(c));

describe("useMentions", () => {
  it("loads the list and the unread count", async () => {
    const c = client();
    const { result } = renderHook(() => useMentions(c));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.items.map(m => m.comment)).toEqual(["c1", "c2"]);
    expect(result.current.unread).toBe(1);
    expect(c.list).toHaveBeenCalledWith({});
  });

  it.each([
    ["a 501", async () => Promise.reject(new ApiError(501, "x", "not_implemented"))],
    ["a 404 (no mentions route yet)", async () => Promise.reject(new ApiError(404, "x", "not_found"))],
    ["an HTML page", async () => "<html>"],
    ["a wrong shape", async () => ({ mentions: "x", unread_count: 1 })],
    ["no count", async () => ({ mentions: [] })],
  ])("%s hides the feature and never throws", async (_what, list) => {
    const { result } = hook(client({ list: vi.fn(list) as MentionsClient["list"] }));
    await waitFor(() => expect(result.current.status).toBe("unavailable"));
    expect(result.current.items).toEqual([]);
  });

  it("drops entries that are not mentions", async () => {
    const list = vi.fn(async () => ({ mentions: [mention(), { comment: "c9" }, null, mention({ comment: "c3", workbook: { id: "w2" } as never })], next: null, unread_count: 3 }));
    const { result } = hook(client({ list }));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.items.map(m => m.comment)).toEqual(["c1"]);
  });

  it("another failure is an error, not a hidden feature", async () => {
    const { result } = hook(client({ list: vi.fn(async () => Promise.reject(new ApiError(500, "x", "internal"))) }));
    await waitFor(() => expect(result.current.status).toBe("error"));
  });

  it("marks only the opened mention as read, at once", async () => {
    const c = client();
    const { result } = renderHook(() => useMentions(c));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    act(() => result.current.markRead(result.current.items[0]!));
    expect(c.markRead).toHaveBeenCalledWith(["c1"]);
    expect(result.current.items[0]!.read).toBe(true);
    expect(result.current.unread).toBe(0);
  });

  it("with two unread, opening one leaves the other unread and the count at one", async () => {
    const c = client({ list: vi.fn(async () => ({ mentions: [mention(), mention({ comment: "c2", thread: "t2" }), mention({ comment: "c3", thread: "t3", read: true })], next: null, unread_count: 2 })) });
    const { result } = hook(c);
    await waitFor(() => expect(result.current.status).toBe("ready"));
    act(() => result.current.markRead(result.current.items[1]!));
    expect(c.markRead).toHaveBeenCalledWith(["c2"]);
    expect(result.current.items.map(m => m.read)).toEqual([false, true, true]);
    expect(result.current.unread).toBe(1);
  });

  it("opening a mention already read asks nothing", async () => {
    const c = client();
    const { result } = renderHook(() => useMentions(c));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    act(() => result.current.markRead(result.current.items[1]!));
    expect(c.markRead).not.toHaveBeenCalled();
    expect(result.current.unread).toBe(1);
  });

  it("puts the mention back to unread when marking fails", async () => {
    const c = client({ markRead: vi.fn(async () => Promise.reject(new Error("down"))) });
    const { result } = renderHook(() => useMentions(c));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    act(() => result.current.markRead(result.current.items[0]!));
    await waitFor(() => expect(result.current.items[0]!.read).toBe(false));
    expect(result.current.unread).toBe(1);
  });

  it("loads the count again when the window gets the focus", async () => {
    const c = client();
    const { result } = renderHook(() => useMentions(c));
    await waitFor(() => expect(result.current.status).toBe("ready"));
    (c.list as ReturnType<typeof vi.fn>).mockResolvedValueOnce({ mentions: [mention({ comment: "c5" })], next: null, unread_count: 4 });
    act(() => void window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(result.current.unread).toBe(4));
    expect(result.current.items.map(m => m.comment)).toEqual(["c5"]);
  });

  it("does not ask again on focus once the server said it has no mentions", async () => {
    const list = vi.fn(async () => Promise.reject(new ApiError(501, "x", "not_implemented")));
    const { result } = hook(client({ list }));
    await waitFor(() => expect(result.current.status).toBe("unavailable"));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(list).toHaveBeenCalledTimes(1);
  });

  it("only the newest load counts", async () => {
    const waiting: ((v: unknown) => void)[] = [];
    const list = vi.fn(() => new Promise(r => waiting.push(r)));
    const { result } = hook(client({ list: list as MentionsClient["list"] }));
    act(() => void window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(waiting).toHaveLength(2));
    await act(async () => waiting[1]!({ mentions: [mention({ comment: "new" })], next: null, unread_count: 1 }));
    await act(async () => waiting[0]!({ mentions: [mention({ comment: "old" })], next: null, unread_count: 9 }));
    expect(result.current.items.map(m => m.comment)).toEqual(["new"]);
    expect(result.current.unread).toBe(1);
  });

  it("loads more with the cursor and keeps the earlier ones", async () => {
    const list = vi.fn(async (q: { cursor?: string }) =>
      q.cursor === "n1" ? { mentions: [mention({ comment: "c1" }), mention({ comment: "c7" })], next: null, unread_count: 2 } : { mentions: [mention()], next: "n1", unread_count: 2 },
    );
    const { result } = hook(client({ list }));
    await waitFor(() => expect(result.current.next).toBe("n1"));
    await act(async () => result.current.loadMore());
    expect(list).toHaveBeenLastCalledWith({ cursor: "n1" });
    expect(result.current.items.map(m => m.comment)).toEqual(["c1", "c7"]);
    expect(result.current.next).toBeNull();
  });

  it("asks nothing without a client", () => {
    const { result } = renderHook(() => useMentions(null));
    expect(result.current.status).toBe("loading");
  });
});
