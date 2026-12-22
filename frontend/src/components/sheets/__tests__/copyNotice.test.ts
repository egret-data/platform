import { describe, expect, it } from "vitest";

import { copyNotice } from "../copyNotice";

describe("copyNotice: what the screen says after a Ctrl+C", () => {
  it("copying is a status, not an alert", () => {
    expect(copyNotice({ kind: "copying", cells: 3 })).toEqual({ tone: "status", text: "Copying…" });
  });

  it("copied says nothing", () => {
    expect(copyNotice({ kind: "copied", cells: 3 })).toBeNull();
  });

  it("an unknown row count asks to wait", () => {
    expect(copyNotice({ kind: "no_row_count" })).toEqual({ tone: "alert", text: "Row count is still loading. Try copying again in a moment." });
  });

  it("over the cell cap names both counts", () => {
    expect(copyNotice({ kind: "too_large", cells: 1_000_000, max: 100_000 })).toEqual({
      tone: "alert",
      text: "This selection has 1,000,000 cells. Copy takes up to 100,000: select fewer cells.",
    });
  });

  it("over the byte cap names the size in MB", () => {
    expect(copyNotice({ kind: "too_many_bytes", bytes: 12_400_000, max: 10_000_000 })).toEqual({
      tone: "alert",
      text: "This selection is 12.4 MB as text. Copy takes up to 10 MB: select fewer cells or columns.",
    });
  });

  it("a failure is said in plain words", () => {
    expect(copyNotice({ kind: "failed", error: new Error("boom") })?.tone).toBe("alert");
  });
});
