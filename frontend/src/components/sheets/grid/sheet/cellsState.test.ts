import { describe, expect, it } from "vitest";
import { cellsStateOf, headerStatus } from "./cellsState";

const ops = (over: Partial<Parameters<typeof cellsStateOf>[0]> = {}) => ({ pending: 0, problem: null, kept: null, ...over });

describe("the header says Saved only when the cells are confirmed", () => {
  it("is saved with nothing waiting anywhere", () => {
    expect(headerStatus("saved", cellsStateOf(ops()), {})).toBe("saved");
  });
  it("is not saved while a write waits, on this sheet or another", () => {
    expect(headerStatus("saved", cellsStateOf(ops({ pending: 1 })), {})).toBe("saving");
    expect(headerStatus("saved", null, { unsent: true })).toBe("dirty");
    expect(headerStatus("saved", null, { unsent: true, offline: true })).toBe("offline");
  });
  it("is not saved while text is listed and unsent", () => {
    const kept = { rows: [], total: 1, copyText: "A1\tx", canReapply: false, why: null };
    expect(headerStatus("saved", cellsStateOf(ops({ kept })), {})).toBe("dirty");
    expect(headerStatus("saved", cellsStateOf(ops({ pending: 1, problem: { kind: "error", message: "m", code: "offline", unsent: [], uncertain: true } })), {})).toBe("offline");
  });
  it("leaves the document's own state alone", () => {
    expect(headerStatus("conflict", "saving", { unsent: true })).toBe("conflict");
  });
});
