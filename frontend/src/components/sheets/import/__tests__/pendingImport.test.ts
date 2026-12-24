import { describe, expect, it } from "vitest";
import type { SheetTab } from "@/api/generated/model";
import { isSaved } from "../pendingImport";

const tab = (key: string, content = "c-imported", kind: SheetTab["kind"] = "sheet") => ({ key, name: "khách", kind, content }) as SheetTab;

describe("isSaved: when a pending import may be forgotten (S4 F4)", () => {
  it("a saved sheet tab with the pending key clears it", () => {
    expect(isSaved({ key: "t2" }, [tab("t1", "c-other"), tab("t2")])).toBe(true);
  });

  it("nothing saved under the pending key keeps it", () => {
    expect(isSaved({ key: "t2" }, [tab("t1", "c-other")])).toBe(false);
    expect(isSaved({ key: "t2" }, [])).toBe(false);
  });

  it("the same file imported twice with only the first tab saved keeps the second pending", () => {
    // Both imports carry the same content; only the key tells them apart.
    expect(isSaved({ key: "t3" }, [tab("t1", "c-other"), tab("t2", "c-imported")])).toBe(false);
  });

  it("a tab of another kind under the pending key does not clear it", () => {
    expect(isSaved({ key: "t2" }, [tab("t2", "c-imported", "pivot")])).toBe(false);
  });
});
