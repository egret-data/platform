import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { applyErrorText, EXTRACT_FORBIDDEN_WHY, isUnanswered, MOVED_ON_TEXT, NO_ANSWER_TEXT, previewErrorText } from "../extractErrors";
import { linkAt, nothingText, parseTarget, reportText, rowsText, suggestTarget } from "../extractModel";
import { link, preview, table } from "./fixtures";

const at = (r: number, c: number) => ({ r0: r, c0: c, r1: r, c1: c });

describe("extract model", () => {
  it("suggests the selected cell unless the block would run into the table, then right of it", () => {
    // the table covers B3:D12
    expect(suggestTarget(table(), at(0, 0))).toEqual({ r: 2, c: 5 });
    expect(suggestTarget(table(), at(5, 2))).toEqual({ r: 2, c: 5 });
    expect(suggestTarget(table(), at(12, 0))).toEqual({ r: 12, c: 0 });
    expect(suggestTarget(table(), at(0, 7))).toEqual({ r: 0, c: 7 });
    expect(suggestTarget(table(), null)).toEqual({ r: 2, c: 5 });
    expect(suggestTarget(table({ anchor: { r: 0, c: 699 } }), null).c).toBe(701);
  });

  it("finds the block of a selected cell, at its edges and not past them", () => {
    const links = [link(), link({ id: "x2", range: { r0: 20, c0: 0, r1: 20, c1: 0 } })];
    expect(linkAt(links, at(10, 7))?.id).toBe("x1");
    expect(linkAt(links, at(11, 7))).toBeNull();
    expect(linkAt(links, at(20, 0))?.id).toBe("x2");
    expect(linkAt(links, null)).toBeNull();
  });

  it("reads one cell and refuses the rest", () => {
    expect(parseTarget(" $f$1 ")).toEqual({ at: { r: 0, c: 5 } });
    for (const bad of ["", "A1:B2", "Sheet2!A1", "=A1", "A0", "AAA1", "A100001"]) expect(parseTarget(bad)).toHaveProperty("error");
  });

  it("writes singulars and says when there is nothing", () => {
    expect(rowsText({ rows: 1, columns: 1 })).toBe("1 row and 1 column. Rows you cannot see are not included.");
    expect(reportText("update", { rows: 2, columns: 1, skipped: [], long_numbers: 1, truncated: 2 })).toBe("Updated 2 rows and 1 column. 1 long number is text, so no digit is lost. 2 texts lost characters a cell cannot hold.");
    expect(nothingText(preview({ columns: 0 }))).toContain("masked for you");
    expect(nothingText(preview({ rows: 0, range: null }))).toContain("no rows for you");
    expect(nothingText(preview())).toBeNull();
  });
});

describe("extract errors", () => {
  const e = (status: number, code: string, message: string, details?: object) => new ApiError(status, message, code, { error: message, code, details });
  it("every extract refusal shows the server's sentence, in the preview and in the write", () => {
    for (const [status, code, text] of [
      [403, "extract_forbidden", EXTRACT_FORBIDDEN_WHY],
      [403, "extract_blocked", "This workspace does not allow copying table data into cells."],
      [413, "extract_too_large", "This table has more than 16 MB of text. Add a filter or hide columns."],
      [409, "extract_target_not_empty", "F1 is not empty. Choose another cell or clear it first."],
      [409, "extract_review_changed", "Masked columns changed since you opened this dialog. Review them again."],
      [409, "extract_source_gone", "The table this block came from is no longer in the workbook."],
      [400, "extract_not_alone", "Extract must be the only change in the request."],
    ] as const) {
      expect(previewErrorText(e(status, code, text))).toBe(text);
      expect(applyErrorText(e(status, code, text))).toBe(text);
    }
  });
  it("tells no answer from a refusal", () => {
    expect(applyErrorText(new TypeError("Failed to fetch"))).toBe(NO_ANSWER_TEXT);
    expect(applyErrorText(e(502, "bad_gateway", "x"))).toBe(NO_ANSWER_TEXT);
    expect(isUnanswered(e(503, "sheet_eval_timeout", "x"))).toBe(false);
    expect(applyErrorText(e(409, "version_conflict", "x"))).toBe(MOVED_ON_TEXT);
    expect(applyErrorText(e(409, "edit_locked", "Lan is editing this workbook."))).toBe("Lan is editing this workbook.");
  });
});
