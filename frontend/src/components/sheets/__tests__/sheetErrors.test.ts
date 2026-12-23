import { describe, expect, it } from "vitest";

import { ApiError } from "@/api/client";

import {
  NOTHING_ORDERABLE_TEXT,
  copyOrRestoreErrorText,
  TOO_LARGE_TEXT,
  UNAVAILABLE_TEXT,
  isWindowTooLarge,
  isWindowUnavailable,
  sheetErrorText,
  sortRefusal,
} from "../sheetErrors";

const invalid = (field: unknown) =>
  new ApiError(400, "column \"m\" cannot be sorted: its type has no order", "invalid_input", { error: "x", code: "invalid_input", details: { field } });

describe("sheet error codes", () => {
  it("503 window_build_too_large says to add a filter, never the raw body", () => {
    const error = new ApiError(503, "internal error", "window_build_too_large");
    expect(isWindowTooLarge(error)).toBe(true);
    expect(isWindowUnavailable(error)).toBe(false);
    expect(sheetErrorText(error, "fallback")).toBe(TOO_LARGE_TEXT);
  });

  it("503 window_build_unavailable is the retryable sentence", () => {
    const error = new ApiError(503, "internal error", "window_build_unavailable");
    expect(isWindowUnavailable(error)).toBe(true);
    expect(isWindowTooLarge(error)).toBe(false);
    expect(sheetErrorText(error, "fallback")).toBe(UNAVAILABLE_TEXT);
  });

  it("the same codes on another status are not the index errors", () => {
    expect(isWindowTooLarge(new ApiError(500, "x", "window_build_too_large"))).toBe(false);
    expect(isWindowUnavailable(new ApiError(500, "x", "window_build_unavailable"))).toBe(false);
  });

  it("sort[i].column names the column from the session's sort", () => {
    const sort = [
      { column: "id", dir: "asc" as const },
      { column: "tags", dir: "desc" as const },
    ];
    expect(sortRefusal(invalid("sort[1].column"), sort)).toEqual({ kind: "column", column: "tags" });
    expect(sortRefusal(invalid("sort[0].column"), sort)).toEqual({ kind: "column", column: "id" });
  });

  it("sort alone means nothing is orderable", () => {
    expect(sortRefusal(invalid("sort"), [])).toEqual({ kind: "nothing_orderable" });
    expect(NOTHING_ORDERABLE_TEXT).toMatch(/no column that can be sorted/);
  });

  it("another invalid field, another code, or no details is not a sort refusal", () => {
    expect(sortRefusal(invalid("filters[0].column"), [])).toBeNull();
    expect(sortRefusal(invalid(7), [])).toBeNull();
    expect(sortRefusal(new ApiError(400, "x", "unsupported_engine", { details: { field: "sort" } }), [])).toBeNull();
    expect(sortRefusal(new ApiError(400, "x", "invalid_input"), [])).toBeNull();
    expect(sortRefusal(new Error("sort"), [])).toBeNull();
  });
});

describe("copyOrRestoreErrorText: 400 and 413 on Duplicate and Restore", () => {
  it("413 sheet_too_large with details.kind filled says the numbers; the message is not read", () => {
    const e = new ApiError(413, "raw words", "sheet_too_large", { details: { kind: "filled", limit: 200000, would: 230000 } });
    expect(copyOrRestoreErrorText(e, "f")).toBe("Not saved: this workbook can hold 200,000 filled cells and this change would make 230,000. Remove some content, then try again.");
  });
  it("400 invalid_input keeps the server's sentence", () => {
    const e = new ApiError(400, "The restored document has more calculated columns than this workspace allows (10).", "invalid_input");
    expect(copyOrRestoreErrorText(e, "f")).toContain("more calculated columns than this workspace allows");
  });
});
