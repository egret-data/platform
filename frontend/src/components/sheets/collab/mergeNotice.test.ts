import { describe, expect, it } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { describeConflicts } from "./mergeNotice";

const tab = (key: string, name: string): SheetTab => ({ key, name, kind: "sheet" });
const doc = (tabs: SheetTab[]): WorkbookDoc => ({ schema: 1, tabs, active_tab: tabs[0]!.key });

describe("describeConflicts", () => {
  const mine = doc([tab("a", "Sales"), tab("b", "Costs"), tab("n", "Plan")]);
  const result = doc([tab("a", "Sales"), tab("b", "Costs"), tab("n2", "Plan (2)")]);
  it("says nothing when there is nothing to say", () => {
    expect(describeConflicts([], mine, result)).toEqual([]);
  });
  it("tells in plain words, one sentence for each, with tab names and no ids", () => {
    const lines = describeConflicts(
      [
        { tab: "a", field: "frozen" },
        { tab: "b", field: "deleted" },
        { tab: "c", field: "deleted" },
        { tab: "n2", field: "added" },
        { tab: "n2", field: "name" },
        { tab: null, field: "order" },
      ],
      doc([...mine.tabs!, tab("c", "Old")]),
      result,
    );
    expect(lines).toEqual([
      "You and someone else both changed the frozen rows and columns of “Sales”. Their change is kept.",
      "“Costs” was deleted by one of you and changed by the other. It is kept with the change.",
      "“Old” was deleted by someone else after you changed it. It stays deleted.",
      "You and someone else each added a tab at the same time. Both are kept: yours is “Plan (2)”.",
      "Your tab “Plan (2)” was renamed because that name was already taken.",
      "You and someone else both moved tabs. Their order is kept.",
    ]);
    expect(lines.join(" ")).not.toMatch(/\bn2\b|\bsha256\b/);
  });
});
