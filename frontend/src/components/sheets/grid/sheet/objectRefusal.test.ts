import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { objectRefusal } from "./sheetOpsErrors";

const locked = (message: string) => new ApiError(409, message, "edit_locked", { details: {} });

describe("a change of a table refused because someone else is editing", () => {
  it("is said in the edit control's words, else in the server's", () => {
    expect(objectRefusal(locked("Lan is editing this workbook."), { control: "Lan has control.", fallback: "Not changed." }).text).toBe("Lan has control.");
    expect(objectRefusal(locked("Lan is editing this workbook."), { fallback: "Not changed." }).text).toBe("Lan is editing this workbook.");
  });
  it("never shows an engine's raw message", () => {
    expect(objectRefusal(locked('ERROR: duplicate key value violates unique constraint "leases_pkey"'), { fallback: "Not changed." }).text).toBe("Not changed.");
  });
});
