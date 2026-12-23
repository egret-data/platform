import { describe, expect, it } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { addTab, defaultTabName, duplicateTab, moveTab, newSheetTab, tabKind, uniqueTabName, validateTabName } from "../doc/docOps";

const SOURCE = { type: "dataset" as const, dataset_id: "x" };
const data = (key: string, name: string): SheetTab => ({ key, name, kind: "data", source: SOURCE });
const doc = (...tabs: SheetTab[]): WorkbookDoc => ({ schema: 1, active_tab: tabs[0]?.key, tabs });
const TABS = [data("t1", "Sheet1"), data("t2", "Orders")];

describe("validateTabName (spec §4.1)", () => {
  it("accepts exactly 31 characters and refuses 32", () => {
    expect(validateTabName("a".repeat(31), TABS, null)).toBeNull();
    expect(validateTabName("a".repeat(32), TABS, null)).toBe("A tab name can be at most 31 characters.");
  });

  it("counts a Vietnamese name with diacritics by letters, and accepts it", () => {
    expect(validateTabName("Doanh thu quý 1 — Hà Nội", TABS, null)).toBeNull();
    // Decomposed input (combining marks) is counted as the letters a person sees.
    const decomposed = "ệ".normalize("NFD").repeat(31);
    expect(validateTabName(decomposed, TABS, null)).toBeNull();
  });

  it.each(["[", "]", ":", "*", "?", "/", "\\"])("refuses the character %s", ch => {
    expect(validateTabName(`a${ch}b`, TABS, null)).toBe("A tab name can't contain any of these characters: [ ] : * ? / \\");
  });

  it("refuses a name that starts or ends with an apostrophe, but not one inside", () => {
    const message = "A tab name can't start or end with an apostrophe (').";
    expect(validateTabName("'x", TABS, null)).toBe(message);
    expect(validateTabName("x'", TABS, null)).toBe(message);
    expect(validateTabName("  'x  ", TABS, null)).toBe(message);
    expect(validateTabName("it's", TABS, null)).toBeNull();
  });

  it("refuses a name that starts with two underscores, but not one", () => {
    expect(validateTabName("__x", TABS, null)).toBe("A tab name can't start with two underscores (__).");
    expect(validateTabName("_x", TABS, null)).toBeNull();
  });

  it("refuses an empty or whitespace-only name", () => {
    expect(validateTabName("", TABS, null)).toBe("Type a name for the tab.");
    expect(validateTabName("   \t", TABS, null)).toBe("Type a name for the tab.");
  });

  it("refuses another tab's name in any case", () => {
    expect(validateTabName("sheet1", TABS, null)).toBe("Another tab is already called “Sheet1”. Choose a different name.");
    expect(validateTabName("ORDERS", TABS, "t1")).toBe("Another tab is already called “Orders”. Choose a different name.");
  });

  it("lets a tab keep its own name with a different case", () => {
    expect(validateTabName("SHEET1", TABS, "t1")).toBeNull();
  });
});

describe("uniqueTabName", () => {
  it("keeps a free name and suffixes a taken one, case-insensitively", () => {
    expect(uniqueTabName("Sales", TABS)).toBe("Sales");
    expect(uniqueTabName("orders", TABS)).toBe("orders (2)");
    expect(uniqueTabName("Orders", [...TABS, data("t3", "orders (2)")])).toBe("Orders (3)");
  });

  it("shortens the base so the suffixed name stays within 31 characters", () => {
    const long = "x".repeat(31);
    const name = uniqueTabName(long, [data("t1", long)]);
    expect(name).toBe(`${"x".repeat(27)} (2)`);
    expect(name.length).toBe(31);
  });
});

describe("new sheet tab", () => {
  it("is kind sheet with no content and no source, named after the first free SheetN", () => {
    const tab = newSheetTab(doc(...TABS));
    expect(tab).toEqual({ key: expect.stringMatching(/^[a-z0-9]{1,16}$/), name: "Sheet2", kind: "sheet" });
    expect(tab.key).not.toBe("t1");
    expect(tab.key).not.toBe("t2");
    expect(tabKind(tab)).toBe("sheet");
  });

  it("addTab appends the tab and makes it active", () => {
    const tab = newSheetTab(doc(...TABS));
    const next = addTab(doc(...TABS), tab);
    expect(next.tabs?.map(t => t.key)).toEqual(["t1", "t2", tab.key]);
    expect(next.active_tab).toBe(tab.key);
    expect(tabKind(next.tabs![2]!)).toBe("sheet");
    expect(tabKind(next.tabs![0]!)).toBe("data");
  });

  it("tabKind names pivot and chart tabs; an unknown or missing kind is a data tab", () => {
    expect(tabKind({ kind: "pivot" })).toBe("pivot");
    expect(tabKind({ kind: "chart" })).toBe("chart");
    expect(tabKind({ kind: "other" })).toBe("data");
    expect(tabKind({})).toBe("data");
  });
});

describe("duplicateTab", () => {
  it("copies the tab right after itself under a unique name and a new key, and activates it", () => {
    const base = doc(data("t1", "Orders"), data("t2", "Orders (2)"), data("t3", "Other"));
    base.tabs![0]!.sort = [{ column: "a", dir: "asc" }];
    const next = duplicateTab(base, "t1");
    const copy = next.tabs![1]!;
    expect(next.tabs?.map(t => t.name)).toEqual(["Orders", "Orders (3)", "Orders (2)", "Other"]);
    expect(copy.key).not.toMatch(/^t[123]$/);
    expect(copy.sort).toEqual([{ column: "a", dir: "asc" }]);
    expect(copy.sort).not.toBe(base.tabs![0]!.sort);
    expect(next.active_tab).toBe(copy.key);
  });

  it("a sheet tab's copy carries the source tab's content ref under a new key; no existing tab's content changes", () => {
    const sheet: SheetTab = { key: "t2", name: "Plan", kind: "sheet", content: "c-plan" };
    const other: SheetTab = { key: "t3", name: "Notes", kind: "sheet", content: "c-notes" };
    const base = doc(data("t1", "Orders"), sheet, other);
    const next = duplicateTab(base, "t2");
    const copy = next.tabs![2] as unknown as Record<string, unknown>;
    expect(copy).toEqual({ key: expect.any(String), name: "Plan (2)", kind: "sheet", content: "c-plan" });
    expect(["t1", "t2", "t3"]).not.toContain(copy.key);
    expect(next.tabs!.filter(t => t.key !== copy.key)).toEqual(base.tabs);
  });

  it("leaves the document alone for an unknown key", () => {
    const base = doc(...TABS);
    expect(duplicateTab(base, "zzz")).toBe(base);
  });
});

describe("moveTab", () => {
  const base = doc(data("a", "A"), data("b", "B"), data("c", "C"));
  it("moves a tab to an index and clamps out-of-range targets", () => {
    expect(moveTab(base, "a", 2).tabs?.map(t => t.key)).toEqual(["b", "c", "a"]);
    expect(moveTab(base, "c", 0).tabs?.map(t => t.key)).toEqual(["c", "a", "b"]);
    expect(moveTab(base, "b", 99).tabs?.map(t => t.key)).toEqual(["a", "c", "b"]);
  });
  it("clamps a negative index to the first place", () => {
    expect(moveTab(base, "c", -1).tabs?.map(t => t.key)).toEqual(["c", "a", "b"]);
    expect(moveTab(base, "b", -5).tabs?.map(t => t.key)).toEqual(["b", "a", "c"]);
  });
  it("returns the same document for no move or an unknown key", () => {
    expect(moveTab(base, "a", 0)).toBe(base);
    expect(moveTab(base, "zzz", 1)).toBe(base);
  });
});

describe("defaultTabName", () => {
  it("turns a name the user did not type into a valid, unique tab name", () => {
    const tabs = [{ key: "t1", name: "Orders" }];
    for (const base of ["a/b", "Q1:Q2", "__x", "[*?]", "___", "", "Orders", "x".repeat(40)]) {
      const name = defaultTabName(base, tabs);
      expect(validateTabName(name, tabs, null), `${base} -> ${name}`).toBeNull();
    }
    expect(defaultTabName("a/b", tabs)).toBe("a b");
    expect(defaultTabName("__x", tabs)).toBe("x");
    expect(defaultTabName("'q's'", tabs)).toBe("q's");
    expect(defaultTabName("''", tabs)).toBe("Data");
    expect(defaultTabName("'__x", tabs)).toBe("x");
    expect(defaultTabName("_'x", tabs)).toBe("x");
    expect(defaultTabName("__'_'", tabs)).toBe("Data");
    expect(defaultTabName("x_'", tabs)).toBe("x_");
    expect(defaultTabName("' __x", tabs)).toBe("x");
    expect(defaultTabName("x' '", tabs)).toBe("x");
    expect(defaultTabName("___", tabs)).toBe("Data");
    expect(defaultTabName("orders", tabs)).toBe("orders (2)");
    expect(defaultTabName("Plan", tabs)).toBe("Plan");
  });
});
