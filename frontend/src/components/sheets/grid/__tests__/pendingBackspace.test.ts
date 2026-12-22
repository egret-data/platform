import { describe, expect, it } from "vitest";
import { matchesPendingBackspaceTarget } from "../input/pendingBackspace.js";

describe("matchesPendingBackspaceTarget", () => {
  it("matches only the same row, column and mode", () => {
    const snapshot = { row: 0, col: 0, mode: "enter" as const };
    expect(matchesPendingBackspaceTarget(snapshot, { row: 0, col: 0, mode: "enter" })).toBe(true);
    expect(matchesPendingBackspaceTarget(snapshot, { row: 1, col: 0, mode: "enter" })).toBe(false);
    expect(matchesPendingBackspaceTarget(snapshot, { row: 0, col: 1, mode: "enter" })).toBe(false);
    expect(matchesPendingBackspaceTarget(snapshot, { row: 0, col: 0, mode: "ready" })).toBe(false);
    expect(matchesPendingBackspaceTarget(snapshot, { row: 0, col: 0, mode: "edit" })).toBe(false);
  });
});
