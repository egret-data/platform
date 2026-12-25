import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { sheetOpsErrorText } from "./sheetOpsErrors";
import { createReadCells } from "./readCells";
import { MOVED_ON_RETRY_MS, SHEET_MOVED_ON_TEXT, isMovedOn, readErrorText, retryMovedOn } from "./readRetry";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

const movedOn = () => new ApiError(409, "version conflict: the workbook changed since it was read", "version_conflict", { code: "version_conflict", details: { current_version: 9 } });

describe("isMovedOn", () => {
  it("is the 409 version_conflict a read answers when a save pruned its content twice, and nothing else", () => {
    expect(isMovedOn(movedOn())).toBe(true);
    expect(isMovedOn(new ApiError(409, "x", "other"))).toBe(false);
    expect(isMovedOn(new ApiError(500, "x", "version_conflict"))).toBe(false);
    expect(isMovedOn(new Error("x"))).toBe(false);
  });
});

describe("retryMovedOn", () => {
  it("retries quietly with growing delays and returns the first good answer", async () => {
    const run = vi.fn().mockRejectedValueOnce(movedOn()).mockRejectedValueOnce(movedOn()).mockResolvedValue("ok");
    const result = retryMovedOn(run);
    await vi.advanceTimersByTimeAsync(0);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(MOVED_ON_RETRY_MS[0]! - 1);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(run).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(MOVED_ON_RETRY_MS[1]!);
    await expect(result).resolves.toBe("ok");
    expect(run).toHaveBeenCalledTimes(3);
  });

  it("gives up after the bounded number of retries and throws the 409 itself", async () => {
    const run = vi.fn().mockRejectedValue(movedOn());
    const result = retryMovedOn(run);
    const caught = result.catch((e: unknown) => e);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(await caught).toBeInstanceOf(ApiError);
    expect(run).toHaveBeenCalledTimes(1 + MOVED_ON_RETRY_MS.length);
  });

  it("does not retry another error", async () => {
    const run = vi.fn().mockRejectedValue(new ApiError(500, "boom"));
    await expect(retryMovedOn(run)).rejects.toThrow("boom");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("stops waiting when the request is aborted", async () => {
    const run = vi.fn().mockRejectedValue(movedOn());
    const ctl = new AbortController();
    const caught = retryMovedOn(run, ctl.signal).catch((e: unknown) => e);
    await vi.advanceTimersByTimeAsync(0);
    ctl.abort();
    const error = await caught;
    expect(error).toBeInstanceOf(DOMException);
    expect((error as DOMException).name).toBe("AbortError");
    await vi.advanceTimersByTimeAsync(60_000);
    expect(run).toHaveBeenCalledTimes(1);
  });
});

describe("readErrorText", () => {
  it("says in one sentence that the workbook changed while it was read", () => {
    expect(readErrorText(movedOn(), "The rows could not be read.")).toBe(SHEET_MOVED_ON_TEXT);
    expect(readErrorText(new ApiError(500, "boom"), "The rows could not be read.")).toBe(sheetOpsErrorText(new ApiError(500, "boom"), "The rows could not be read."));
  });
});

describe("createReadCells retries a read that met a workbook which moved on", () => {
  it("a 409 once is retried with no error shown; a 409 every time ends in the 409", async () => {
    const post = vi.fn().mockRejectedValueOnce(movedOn()).mockResolvedValue({ cells: [{ r: 0, c: 0, t: "s", v: "a" }] });
    const read = createReadCells({ post, getSession: () => "s1", reopen: async () => null });
    const first = read({ r0: 0, c0: 0, r1: 0, c1: 0 });
    await vi.advanceTimersByTimeAsync(MOVED_ON_RETRY_MS[0]!);
    await expect(first).resolves.toHaveLength(1);
    expect(post).toHaveBeenCalledTimes(2);

    const always = vi.fn().mockRejectedValue(movedOn());
    const read2 = createReadCells({ post: always, getSession: () => "s1", reopen: async () => null });
    const caught = read2({ r0: 0, c0: 0, r1: 0, c1: 0 }).catch((e: unknown) => e);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(isMovedOn(await caught)).toBe(true);
    expect(always).toHaveBeenCalledTimes(1 + MOVED_ON_RETRY_MS.length);
  });
});
