import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { objectChangeText } from "../../objects/useObjectChange";
import { applyErrorText, previewErrorText } from "../extractErrors";

const RAW = 'ERROR: duplicate key value violates unique constraint "x"';

describe("what a refused extract or table change says", () => {
  it("keeps the server's sentence", () => {
    const large = new ApiError(413, "This table has more than 16 MB of text. Add a filter or hide columns.", "extract_too_large");
    expect(previewErrorText(large)).toBe("This table has more than 16 MB of text. Add a filter or hide columns.");
    const held = new ApiError(409, "Lan is editing this workbook.", "edit_locked");
    expect(applyErrorText(held)).toBe("Lan is editing this workbook.");
    expect(objectChangeText(held, null)).toBe("Lan is editing this workbook.");
  });

  it("never shows a raw engine or driver message", () => {
    expect(previewErrorText(new ApiError(409, RAW, "extract_source_gone"))).toBe("The table could not be read. Try again.");
    expect(applyErrorText(new ApiError(409, RAW, "edit_lost"))).toMatch(/^You no longer have control of this workbook/);
    expect(objectChangeText(new ApiError(409, RAW, "edit_lost"), null)).toBe("The table was not changed.");
  });
});
