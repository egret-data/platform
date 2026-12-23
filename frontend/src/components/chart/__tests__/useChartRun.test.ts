import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { useChartRun } from "../useChartRun";
import { toast } from "sonner";
import { EMPTY_SPEC } from "@/api/charts";

vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

const SPEC_A = { ...EMPTY_SPEC, dimensions: ["region"], metrics: ["total_revenue"] };
const SPEC_B = { ...EMPTY_SPEC, dimensions: ["category"], metrics: ["total_revenue"] };

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("useChartRun", () => {
  it("does not run while required fields are missing", () => {
    const { result } = renderHook(() =>
      useChartRun({ runKey: "d1", autoRun: true, buildSpec: () => SPEC_A, missing: () => ["a metric"] }),
    );
    act(() => { vi.advanceTimersByTime(1000); });
    expect(result.current.ranSpec).toBeNull();
  });

  it("auto-runs after the debounce when the query signature changes", () => {
    const { result } = renderHook(() =>
      useChartRun({ runKey: "d1", autoRun: true, buildSpec: () => SPEC_A, missing: () => [] }),
    );
    act(() => { vi.advanceTimersByTime(600); });
    expect(result.current.ranSpec).toEqual(SPEC_A);
  });

  it("does not auto-run when auto is off, and runs on demand", () => {
    const { result } = renderHook(() =>
      useChartRun({ runKey: "d1", autoRun: false, buildSpec: () => SPEC_A, missing: () => [] }),
    );
    act(() => { vi.advanceTimersByTime(1000); });
    expect(result.current.ranSpec).toBeNull();
    act(() => { result.current.run(); });
    expect(result.current.ranSpec).toEqual(SPEC_A);
  });

  it("reports the query as stale once the spec changes without a run", () => {
    const { result, rerender } = renderHook(
      ({ spec }) => useChartRun({ runKey: "d1", autoRun: false, buildSpec: () => spec, missing: () => [] }),
      { initialProps: { spec: SPEC_A } },
    );
    act(() => { result.current.run(); });
    expect(result.current.isStale).toBe(false);
    rerender({ spec: SPEC_B });
    expect(result.current.isStale).toBe(true);
    expect(result.current.ranSpec).toEqual(SPEC_A);
  });

  it("bumps the nonce on every run so an identical spec still refetches", () => {
    const { result } = renderHook(() =>
      useChartRun({ runKey: "d1", autoRun: false, buildSpec: () => SPEC_A, missing: () => [] }),
    );
    act(() => { result.current.run(); });
    const first = result.current.runNonce;
    act(() => { result.current.run(); });
    expect(result.current.runNonce).toBe(first + 1);
  });

  it("treats a different runKey as a different query even with the same spec", () => {
    const { result, rerender } = renderHook(
      ({ key }) => useChartRun({ runKey: key, autoRun: false, buildSpec: () => SPEC_A, missing: () => [] }),
      { initialProps: { key: "t1" } },
    );
    act(() => { result.current.run(); });
    expect(result.current.isStale).toBe(false);
    rerender({ key: "t2" });
    expect(result.current.isStale).toBe(true);
  });

  it("does not run, and says why, with an empty runKey", () => {
    const { result } = renderHook(() =>
      useChartRun({ runKey: "", autoRun: true, buildSpec: () => SPEC_A, missing: () => [], noKeyMessage: "Pick a source first" }),
    );
    act(() => { vi.advanceTimersByTime(1000); });
    expect(result.current.ranSpec).toBeNull();
    act(() => { result.current.run(); });
    expect(result.current.ranSpec).toBeNull();
    expect(toast.error).toHaveBeenCalledWith("Pick a source first");
  });
});
