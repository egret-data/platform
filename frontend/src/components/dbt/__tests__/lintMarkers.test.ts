import { afterEach, describe, expect, it } from "vitest";
import { diagnosticsToMarkers, loadLintOnSave, MARKER_WARNING, saveLintOnSave, toProblems } from "../lintMarkers";

const d = (over: Partial<Parameters<typeof diagnosticsToMarkers>[0][number]> = {}) => ({ rule: "LT01", message: "msg", line: 1, column: 1, ...over });

describe("diagnosticsToMarkers", () => {
  it("keeps 1-based positions and carries the rule as the code", () => {
    const [m] = diagnosticsToMarkers([d({ rule: "CP01", message: "Keywords must be upper case.", line: 2, column: 3, end_line: 2, end_column: 9 })], "a\nb select c\n");
    expect(m).toEqual({
      severity: MARKER_WARNING,
      message: "Keywords must be upper case.",
      source: "sqlfluff",
      code: "CP01",
      startLineNumber: 2,
      startColumn: 3,
      endLineNumber: 2,
      endColumn: 9,
    });
  });

  it("without an end, covers the word at the start", () => {
    const [m] = diagnosticsToMarkers([d({ line: 1, column: 8 })], "select customer_id from t");
    expect([m!.startColumn, m!.endColumn]).toEqual([8, 19]);
  });

  it("without an end on punctuation or past the line, covers one character", () => {
    const [a, b] = diagnosticsToMarkers([d({ column: 7 }), d({ column: 99 })], "select, x");
    expect([a!.startColumn, a!.endColumn]).toEqual([7, 8]);
    expect([b!.startColumn, b!.endColumn]).toEqual([10, 11]);
  });

  it("clamps a line past the end of the text and a column of 0", () => {
    const [m] = diagnosticsToMarkers([d({ line: 50, column: 0 })], "one\ntwo");
    expect([m!.startLineNumber, m!.startColumn]).toEqual([2, 1]);
  });

  it("never ends before it starts", () => {
    const [m] = diagnosticsToMarkers([d({ line: 2, column: 2, end_line: 1, end_column: 1 })], "abc\ndef");
    expect(m!.endLineNumber).toBeGreaterThanOrEqual(m!.startLineNumber);
    if (m!.endLineNumber === m!.startLineNumber) expect(m!.endColumn).toBeGreaterThan(m!.startColumn);
  });

  it("measures lines without their carriage return", () => {
    const [m] = diagnosticsToMarkers([d({ column: 4 })], "abc\r\ndef");
    expect(m!.startColumn).toBe(4);
    expect(m!.endColumn).toBe(5);
  });

  it("returns nothing for no diagnostics", () => {
    expect(diagnosticsToMarkers([], "x")).toEqual([]);
  });
});

describe("toProblems", () => {
  it("sorts by line, then column, keeping the server's order for ties", () => {
    const out = toProblems(
      [d({ rule: "B", line: 3, column: 1 }), d({ rule: "A", line: 1, column: 9 }), d({ rule: "C", line: 1, column: 2 }), d({ rule: "D", line: 1, column: 2 })],
      "a select long\nb\nc",
    );
    expect(out.map((p) => p.rule)).toEqual(["C", "D", "A", "B"]);
    expect(out[0]).toEqual({ rule: "C", message: "msg", line: 1, column: 2 });
  });
});

describe("lint on save", () => {
  afterEach(() => localStorage.clear());
  it("is off by default, per user, and can be switched on and off", () => {
    expect(loadLintOnSave("u1")).toBe(false);
    saveLintOnSave("u1", true);
    expect(loadLintOnSave("u1")).toBe(true);
    expect(loadLintOnSave("u2")).toBe(false);
    saveLintOnSave("u1", false);
    expect(loadLintOnSave("u1")).toBe(false);
  });
});
