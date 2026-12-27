import { describe, expect, it } from "vitest";
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import { replayDoc } from "../doc/replayDoc";
import { table } from "../grid/__tests__/fakeObjectsServer";

const sheet = (key: string, name: string, objects: SheetObject[] = []): SheetTab => ({ key, name, kind: "sheet", ...(objects.length > 0 ? { objects } : {}) });
const doc = (tabs: SheetTab[], active = tabs[0]!.key): WorkbookDoc => ({ schema: 2, active_tab: active, tabs });
const names = (d: WorkbookDoc) => d.tabs!.map(t => t.name);
const PIVOT: SheetObject = { type: "pivot", id: "p1", name: "Pivot 1", anchor: { r: 0, c: 0 }, viz: { source: { tab: "t1" }, viz_type: "pivot_table", filters: [], params: {} } as never };

describe("an undo step of the document, replayed on what the document is now", () => {
  const A = sheet("s1", "Orders", [table({ id: "t1", name: "Orders", fill_sheet: true })]);
  const B = sheet("s2", "Plan");
  const C = sheet("s3", "Notes");

  it("on the document it left, it is the step", () => {
    const before = doc([A, B]);
    const after = doc([B, A], "s2");
    expect(replayDoc(after, after, before)).toEqual({ ...before, active_tab: "s2" });
  });
  it("keeps what was done since: a tab added, another renamed", () => {
    const before = doc([A, B]);
    const after = doc([{ ...A, name: "Sales" }, B]);
    const now = doc([{ ...A, name: "Sales" }, { ...B, name: "Budget" }, C], "s3");
    expect(replayDoc(now, after, before)).toEqual(doc([A, { ...B, name: "Budget" }, C], "s3"));
  });
  it("brings a tab back where it was, and takes one away again; the open tab moves only when it goes", () => {
    const both = doc([A, B, C]);
    const without = doc([A, C]);
    expect(names(replayDoc(doc([A, { ...C, name: "Log" }]), without, both))).toEqual(["Orders", "Plan", "Log"]);
    const back = replayDoc(doc([A, B, C], "s2"), both, without);
    expect(names(back)).toEqual(["Orders", "Notes"]);
    expect(back.active_tab).toBe("s3");
  });
  it("a pivot that went with a deleted table comes back to its sheet, beside what was put there since", () => {
    const with_ = doc([A, sheet("s2", "Plan", [PIVOT])]);
    const without = doc([sheet("s2", "Plan")]);
    const late = table({ id: "o9", name: "Late" });
    const back = replayDoc(doc([sheet("s2", "Plan", [late])]), without, with_);
    expect(names(back)).toEqual(["Orders", "Plan"]);
    expect(back.tabs![1]!.objects).toEqual([late, PIVOT]);
    // And again: only what the step took is taken.
    expect(replayDoc(back, with_, without)).toEqual(doc([sheet("s2", "Plan", [late])]));
  });
  it("never puts the cells of an earlier save back: a sheet keeps the content it has now, also when the step made or lost it", () => {
    const at = (tab: SheetTab, content: string): SheetTab => ({ ...tab, content });
    const before = doc([at(B, "sha256:old"), C]);
    const after = doc([at({ ...B, name: "Budget" }, "sha256:mid"), at(C, "sha256:c")]);
    const now = doc([at({ ...B, name: "Budget" }, "sha256:new"), at(C, "sha256:c2")]);
    const undone = replayDoc(now, after, before);
    expect(undone.tabs).toEqual([at(B, "sha256:new"), at(C, "sha256:c2")]);
    expect(replayDoc(undone, before, after).tabs).toEqual(now.tabs);
  });
  it("never puts an old table back over a newer one", () => {
    const old = doc([A, B]);
    const moved = doc([B, A]);
    const sorted = { ...A, objects: [{ ...A.objects![0]!, sort: [{ column: "day", dir: "asc" }] } as SheetObject] };
    expect(replayDoc(doc([B, sorted]), moved, old).tabs).toEqual([sorted, B]);
  });
});
