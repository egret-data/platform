import { describe, expect, it } from "vitest";
import { errorTipText } from "../errorTip";

describe("errorTipText", () => {
  it("is the server's sentence plus the row, with the row formatted for the user's locale", () => {
    const cell = { t: "e", v: "#DIV/0!", m: "Division by zero: Cost is 0" } as const;
    expect(errorTipText(cell, 1203, "en-US")).toBe("Division by zero: Cost is 0 in row 1,204");
    expect(errorTipText(cell, 1203, "de-DE")).toBe("Division by zero: Cost is 0 in row 1.204");
  });

  it("never shows the bare code when the server sent a sentence", () => {
    expect(errorTipText({ t: "e", v: "#N/A", m: "No match for “x” in Region" }, 0, "en-US")).not.toContain("#N/A");
  });

  it("falls back to the code when there is no sentence", () => {
    expect(errorTipText({ t: "e", v: "#VALUE!" }, 4, "en-US")).toBe("#VALUE! in row 5");
    expect(errorTipText({ t: "e", v: "#VALUE!", m: null }, 4, "en-US")).toBe("#VALUE! in row 5");
    expect(errorTipText({ t: "e", v: "#VALUE!", m: "  " }, 4, "en-US")).toBe("#VALUE! in row 5");
  });

  it("says nothing for a cell that is not an error", () => {
    expect(errorTipText({ t: "n", v: "1" }, 0, "en-US")).toBeNull();
    expect(errorTipText({ t: "null" }, 0, "en-US")).toBeNull();
    expect(errorTipText(undefined, 0, "en-US")).toBeNull();
  });
});
