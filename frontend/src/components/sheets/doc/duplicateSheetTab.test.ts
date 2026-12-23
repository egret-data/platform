import { describe, expect, it, vi } from "vitest";
import type { Workbook } from "@/api/generated/model";
import { ContentReadError, duplicateWithLatestContent } from "./duplicateSheetTab";
import type { WorkbookDoc } from "@/api/generated/model";

const doc: WorkbookDoc = { tabs: [{ key: "s1", name: "Sheet1", kind: "sheet", content: "old" }], active_tab: "s1" } as WorkbookDoc;
const server = (content: string) => ({ doc: { tabs: [{ key: "s1", name: "Sheet1", kind: "sheet", content }] } }) as unknown as Workbook;

describe("duplicateWithLatestContent", () => {
  it("waits for the queued cell ops, then copies the server's latest content ref, not the stale one", async () => {
    const order: string[] = [];
    const next = await duplicateWithLatestContent(doc, "s1", true, {
      flush: async () => void order.push("flush"),
      fetchWorkbook: async () => (order.push("fetch"), server("new")),
    });
    expect(order).toEqual(["flush", "fetch"]);
    expect(next.tabs?.[1]?.content).toBe("new");
    expect(next.tabs?.[0]?.content).toBe("old");
  });

  it("refuses the copy when the read fails, instead of copying the client's stale ref", async () => {
    await expect(duplicateWithLatestContent(doc, "s1", true, { flush: async () => {}, fetchWorkbook: vi.fn().mockRejectedValue(new Error("x")) })).rejects.toBeInstanceOf(ContentReadError);
  });

  it("a data tab is copied at once without reading anything", async () => {
    const fetchWorkbook = vi.fn();
    const data = { tabs: [{ key: "d", name: "D", kind: "data" }], active_tab: "d" } as WorkbookDoc;
    const next = await duplicateWithLatestContent(data, "d", false, { flush: vi.fn(), fetchWorkbook });
    expect(next.tabs).toHaveLength(2);
    expect(fetchWorkbook).not.toHaveBeenCalled();
  });
});
