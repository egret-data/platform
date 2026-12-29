import { describe, expect, it } from "vitest";
import type { SheetTab, VizSource } from "@/api/generated/model";
import { resolveChartSource } from "../chartSource";

const sheet: SheetTab = { key: "s1", name: "Plan", kind: "sheet" };
const over = (more: object = {}): VizSource => ({ range: { tab: "s1", range: { r0: 0, c0: 0, r1: 4, c1: 1 }, ...more } });

describe("resolveChartSource, over the cells of a sheet", () => {
  it("reads the sheet while the cells are there", () => {
    expect(resolveChartSource(over(), [sheet])).toMatchObject({ ok: true, openKey: "s1", sourceName: "Plan" });
  });

  it("says that the cells are gone while their sheet is still there", () => {
    expect(resolveChartSource(over({ gone: true }), [sheet])).toEqual({ ok: false, gone: true, message: "The cells this chart uses were deleted. Pick another source." });
  });
});
