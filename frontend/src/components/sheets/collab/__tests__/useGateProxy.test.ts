import { renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { OPEN_GATE, type LeaseGate } from "../gate";
import { useGateProxy } from "../useEditLease";

describe("useGateProxy", () => {
  it("forwards lost() to the bound gate, and says no before one is bound", () => {
    const { result } = renderHook(() => useGateProxy());
    expect(result.current.gate.lost?.()).toBe(false);
    const bound: LeaseGate = { ...OPEN_GATE, lost: () => true };
    result.current.bind(bound);
    expect(result.current.gate.lost?.()).toBe(true);
  });
});
