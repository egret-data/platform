import { describe, expect, it } from "vitest";
import type { FrozenConfig, SheetTab, WorkbookDoc } from "@/api/generated/model";
import { mergeDoc } from "./mergeDoc";

const tab = (key: string, over: Partial<SheetTab> = {}): SheetTab => ({ key, name: `Tab ${key}`, kind: "sheet", content: `sha256:${key}0`, ...over });
const doc = (tabs: SheetTab[], over: Partial<WorkbookDoc> = {}): WorkbookDoc => ({ schema: 1, tabs, active_tab: tabs[0]?.key ?? "", ...over });
const keys = (d: WorkbookDoc) => (d.tabs ?? []).map(t => t.key);
const byKey = (d: WorkbookDoc, key: string) => (d.tabs ?? []).find(t => t.key === key);

const base = doc([tab("a"), tab("b", { kind: "data", frozen: { columns: 1 } }), tab("c")]);

describe("mergeDoc, per field", () => {
  it("takes a field only I changed", () => {
    const mine = doc([tab("a", { name: "Sales" }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, base);
    expect(byKey(out, "a")!.name).toBe("Sales");
    expect(conflicts).toEqual([]);
  });

  it("takes a field only they changed", () => {
    const theirs = doc([tab("a"), { ...base.tabs![1]!, frozen: { columns: 3 } }, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, base, theirs);
    expect(byKey(out, "b")!.frozen).toEqual({ columns: 3 });
    expect(conflicts).toEqual([]);
  });

  it("takes mine and theirs when each changed a different field of the same tab", () => {
    const mine = doc([tab("a", { name: "Sales" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a", { order: ["x", "y"] }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "a")).toMatchObject({ name: "Sales", order: ["x", "y"] });
    expect(conflicts).toEqual([]);
  });

  it("a null and a missing field are the same: no false conflict", () => {
    // The server may send `frozen: null` where my copy has no key; that is not a change by me.
    const mine = doc([tab("a", { frozen: null as unknown as FrozenConfig }), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a", { frozen: { columns: 2 } }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "a")!.frozen).toEqual({ columns: 2 });
    expect(conflicts).toEqual([]);
  });

  it("both changed a field the same way: no conflict", () => {
    const changed = doc([tab("a", { name: "Same" }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, changed, structuredClone(changed));
    expect(byKey(out, "a")!.name).toBe("Same");
    expect(conflicts).toEqual([]);
  });

  it("both changed a field differently: theirs is kept and one conflict is listed", () => {
    const mine = doc([tab("a"), { ...base.tabs![1]!, frozen: { columns: 4 } }, tab("c")]);
    const theirs = doc([tab("a"), { ...base.tabs![1]!, frozen: { columns: 2 } }, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "b")!.frozen).toEqual({ columns: 2 });
    expect(conflicts).toEqual([{ tab: "b", field: "frozen" }]);
  });

  it("rename by both keeps their name and lists it", () => {
    const mine = doc([tab("a", { name: "Mine" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a", { name: "Theirs" }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "a")!.name).toBe("Theirs");
    expect(conflicts).toEqual([{ tab: "a", field: "name" }]);
  });

  it("a field I removed and they did not touch is removed", () => {
    const mine = doc([tab("a"), { ...base.tabs![1]!, frozen: undefined }, tab("c")]);
    const { doc: out } = mergeDoc(base, mine, base);
    expect(byKey(out, "b")).not.toHaveProperty("frozen");
  });

  it("a field I removed while they changed it keeps theirs and is listed", () => {
    const mine = doc([tab("a"), { key: "b", name: "Tab b", kind: "data", content: "sha256:b0" }, tab("c")]);
    const theirs = doc([tab("a"), { ...base.tabs![1]!, frozen: { columns: 5 } }, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "b")!.frozen).toEqual({ columns: 5 });
    expect(conflicts).toEqual([{ tab: "b", field: "frozen" }]);
  });

  it("arrays and objects compare by value, not by reference or key order", () => {
    const b = doc([tab("a", { frozen: { rows: 1, columns: 2 } as FrozenConfig, order: ["x"] })]);
    const m = doc([tab("a", { frozen: { columns: 2, rows: 1 } as FrozenConfig, order: ["x"], name: "M" })]);
    const t = doc([tab("a", { frozen: { rows: 1, columns: 2 } as FrozenConfig, order: ["x"] })]);
    const { doc: out, conflicts } = mergeDoc(b, m, t);
    expect(conflicts).toEqual([]);
    expect(byKey(out, "a")!.name).toBe("M");
  });
});

describe("mergeDoc, tabs", () => {
  it("keeps a tab they added and one I added", () => {
    const mine = doc([...base.tabs!, tab("m")]);
    const theirs = doc([tab("t"), ...base.tabs!]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["t", "a", "b", "c", "m"]);
    expect(conflicts).toEqual([]);
  });

  it("puts my new tab after the tab it follows in my document", () => {
    const mine = doc([tab("a"), tab("m1"), tab("m2"), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("t"), tab("c")]);
    expect(keys(mergeDoc(base, mine, theirs).doc)).toEqual(["a", "m1", "m2", "b", "t", "c"]);
  });

  it("tab added by both with the same key: the same tab is one tab, no conflict", () => {
    const mine = doc([...base.tabs!, tab("n", { name: "New" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, structuredClone(mine));
    expect(keys(out)).toEqual(["a", "b", "c", "n"]);
    expect(conflicts).toEqual([]);
  });

  it("tab added by both under one key and one name, different content: mine survives under a new key and a free name", () => {
    const mine = doc([...base.tabs!, tab("t4", { name: "Sheet4", content: "sha256:mine" })], { active_tab: "t4" });
    const theirs = doc([...base.tabs!, tab("t4", { name: "Sheet4", content: "sha256:theirs" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "t4")).toMatchObject({ name: "Sheet4", content: "sha256:theirs" });
    const kept = out.tabs!.find(t => t.content === "sha256:mine")!;
    expect(kept.key).not.toBe("t4");
    expect(kept.name).toBe("Sheet4 (2)");
    expect(new Set(keys(out)).size).toBe(5);
    expect(out.active_tab).toBe(kept.key);
    expect(conflicts).toContainEqual({ tab: kept.key, field: "added" });
    expect(conflicts).toContainEqual({ tab: kept.key, field: "name" });
  });

  it("tab added by both under one key and different names: both survive with their names", () => {
    const mine = doc([...base.tabs!, tab("t4", { name: "Mine", content: "sha256:mine" })]);
    const theirs = doc([...base.tabs!, tab("t4", { name: "Theirs" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "t4")!.name).toBe("Theirs");
    const kept = out.tabs!.find(t => t.name === "Mine")!;
    expect(kept).toMatchObject({ kind: "sheet", content: "sha256:mine" });
    expect(kept.key).not.toBe("t4");
    expect(conflicts).toEqual([{ tab: kept.key, field: "added" }]);
  });

  it("my pivot on my new tab follows it to the new key; objects naming other tabs stay as they are", () => {
    const mineData = tab("t4", { name: "Mine", kind: "data", content: "sha256:mine" });
    const pivot = tab("t5", { name: "Pivot", kind: "pivot", viz: { source: { tab: "t4" }, viz_type: "pivot", params: {} } });
    const chart = tab("t6", { name: "Chart", kind: "chart", viz: { source: { pivot: "t5" }, viz_type: "bar", params: {} } });
    const onBase = tab("t7", { name: "Range", kind: "chart", viz: { source: { range: { tab: "a", range: { r0: 0, c0: 0, r1: 1, c1: 1 } } }, viz_type: "bar", params: {} } });
    const mine = doc([...base.tabs!, mineData, pivot, chart, onBase]);
    const theirs = doc([...base.tabs!, tab("t4", { name: "Theirs" }), tab("t5", { name: "Other", content: "sha256:o" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(out.tabs!.map(t => t.name).sort()).toEqual(["Chart", "Mine", "Other", "Pivot", "Range", "Tab a", "Tab b", "Tab c", "Theirs"]);
    const name = (n: string) => out.tabs!.find(t => t.name === n)!;
    expect(new Set(keys(out)).size).toBe(9);
    expect(name("Pivot").viz!.source).toEqual({ tab: name("Mine").key });
    expect(name("Chart").viz!.source).toEqual({ pivot: name("Pivot").key });
    expect(name("Range").viz!.source).toMatchObject({ range: { tab: "a" } });
    expect(byKey(out, "t4")!.name).toBe("Theirs");
    expect(byKey(out, "t5")!.name).toBe("Other");
    expect(conflicts.filter(c => c.field === "added")).toHaveLength(2);
  });

  it("a pivot I changed to read my new tab is remapped", () => {
    const p = tab("p", { name: "Pivot", kind: "pivot", viz: { source: { tab: "a" }, viz_type: "pivot", params: {} } });
    const b2 = doc([...base.tabs!, p]);
    const mine = doc([...b2.tabs!.slice(0, 3), { ...p, viz: { source: { tab: "t5" }, viz_type: "pivot", params: {} } }, tab("t5", { name: "Mine", content: "sha256:m" })]);
    const theirs = doc([...b2.tabs!, tab("t5", { name: "Theirs" })]);
    const { doc: out } = mergeDoc(b2, mine, theirs);
    const kept = out.tabs!.find(t => t.name === "Mine")!;
    expect(kept.key).not.toBe("t5");
    expect(byKey(out, "p")!.viz!.source).toEqual({ tab: kept.key });
  });

  it("tab deleted by them and changed by me stays deleted and is listed", () => {
    const mine = doc([tab("a", { name: "Changed" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([base.tabs![1]!, tab("c")], { active_tab: "b" });
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["b", "c"]);
    expect(conflicts).toEqual([{ tab: "a", field: "deleted" }]);
  });

  it("tab deleted by them and untouched by me is gone without a conflict", () => {
    const theirs = doc([tab("a"), tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, base, theirs);
    expect(keys(out)).toEqual(["a", "c"]);
    expect(conflicts).toEqual([]);
  });

  it("tab deleted by me and changed by them is kept (theirs) and listed", () => {
    const mine = doc([tab("a"), tab("c")]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c", { name: "Renamed" })]);
    const { doc: out, conflicts } = mergeDoc(base, doc([tab("a"), base.tabs![1]!]), theirs);
    expect(keys(out)).toEqual(["a", "b", "c"]);
    expect(byKey(out, "c")!.name).toBe("Renamed");
    expect(conflicts).toEqual([{ tab: "c", field: "deleted" }]);
    // Deleting what they left alone deletes it.
    expect(keys(mergeDoc(base, mine, base).doc)).toEqual(["a", "c"]);
  });

  it("tab deleted by me while they only edited its cells is kept (theirs) and listed", () => {
    const mine = doc([tab("a"), base.tabs![1]!]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c", { content: "sha256:c1" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["a", "b", "c"]);
    expect(byKey(out, "c")!.content).toBe("sha256:c1");
    expect(conflicts).toEqual([{ tab: "c", field: "deleted" }]);
  });

  it("tab deleted by me and not changed by them is gone without a conflict", () => {
    const mine = doc([tab("a"), base.tabs![1]!]);
    const { doc: out, conflicts } = mergeDoc(base, mine, structuredClone(base));
    expect(keys(out)).toEqual(["a", "b"]);
    expect(conflicts).toEqual([]);
  });

  it("tab deleted by them while I only edited its cells stays deleted and is listed", () => {
    const mine = doc([tab("a", { content: "sha256:a1" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([base.tabs![1]!, tab("c")], { active_tab: "b" });
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["b", "c"]);
    expect(conflicts).toEqual([{ tab: "a", field: "deleted" }]);
  });

  it("data tabs without a content field give no false conflict when deleted on one side", () => {
    const dataBase = doc([tab("a"), { key: "d", name: "Data", kind: "data" }]);
    const mineDeleted = doc([tab("a")]);
    const theirsSame = doc([tab("a"), { key: "d", name: "Data", kind: "data" }]);
    const one = mergeDoc(dataBase, mineDeleted, theirsSame);
    expect(keys(one.doc)).toEqual(["a"]);
    expect(one.conflicts).toEqual([]);
    const two = mergeDoc(dataBase, structuredClone(dataBase), mineDeleted);
    expect(keys(two.doc)).toEqual(["a"]);
    expect(two.conflicts).toEqual([]);
  });

  it("tab added by both with the same key and only different content: both are kept, mine under a new key", () => {
    const mine = doc([...base.tabs!, tab("n", { content: "sha256:mine" })]);
    const theirs = doc([...base.tabs!, tab("n", { content: "sha256:theirs" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "n")!.content).toBe("sha256:theirs");
    const kept = out.tabs!.find(t => t.content === "sha256:mine")!;
    expect(kept.key).not.toBe("n");
    expect(kept.name).toBe("Tab n (2)");
    expect(conflicts).toContainEqual({ tab: kept.key, field: "added" });
  });

  it("tab deleted by both is gone", () => {
    const gone = doc([tab("a"), tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, gone, structuredClone(gone));
    expect(keys(out)).toEqual(["a", "c"]);
    expect(conflicts).toEqual([]);
  });

  it("reorder by me alone is kept", () => {
    const mine = doc([tab("c"), tab("a"), base.tabs![1]!]);
    expect(keys(mergeDoc(base, mine, base).doc)).toEqual(["c", "a", "b"]);
  });

  it("reorder by them alone is kept, with my field edit", () => {
    const mine = doc([tab("a", { name: "Mine" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([base.tabs![1]!, tab("c"), tab("a")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["b", "c", "a"]);
    expect(byKey(out, "a")!.name).toBe("Mine");
    expect(conflicts).toEqual([]);
  });

  it("reorder by both, differently: their order and one conflict", () => {
    const mine = doc([tab("c"), tab("a"), base.tabs![1]!]);
    const theirs = doc([base.tabs![1]!, tab("a"), tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["b", "a", "c"]);
    expect(conflicts).toEqual([{ tab: null, field: "order" }]);
  });

  it("my reorder survives their new tab", () => {
    const mine = doc([tab("c"), tab("a"), base.tabs![1]!]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("t"), tab("c")]);
    expect(keys(mergeDoc(base, mine, theirs).doc)).toEqual(["c", "a", "b", "t"]);
  });

  it("a document without tabs merges as an empty list", () => {
    const empty: WorkbookDoc = { schema: 1, active_tab: "" };
    const out = mergeDoc(empty, doc([tab("m")]), empty).doc;
    expect(keys(out)).toEqual(["m"]);
  });
});

describe("mergeDoc, content, document fields and safety", () => {
  it("content hash is always theirs, even when only I changed it", () => {
    const mine = doc([tab("a", { content: "sha256:mine" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a", { content: "sha256:theirs" }), base.tabs![1]!, tab("c")]);
    expect(byKey(mergeDoc(base, mine, theirs).doc, "a")!.content).toBe("sha256:theirs");
    expect(mergeDoc(base, mine, theirs).conflicts).toEqual([]);
    expect(byKey(mergeDoc(base, mine, base).doc, "a")!.content).toBe("sha256:a0");
  });

  it("my new tab keeps the content ref it was made with (a duplicate names stored content)", () => {
    const mine = doc([...base.tabs!, tab("d", { content: "sha256:a0" })]);
    expect(byKey(mergeDoc(base, mine, base).doc, "d")!.content).toBe("sha256:a0");
  });

  it("active tab: mine when only I moved, theirs when it would point at a tab that is gone", () => {
    expect(mergeDoc(base, { ...base, active_tab: "c" }, base).doc.active_tab).toBe("c");
    expect(mergeDoc(base, base, { ...base, active_tab: "b" }).doc.active_tab).toBe("b");
    const theirs = doc([base.tabs![1]!, tab("c")], { active_tab: "b" });
    expect(mergeDoc(base, { ...base, active_tab: "a" }, theirs).doc.active_tab).toBe("b");
  });

  it("unknown fields (schema 2 objects) are kept from theirs, also when my copy dropped them", () => {
    const b = { ...base, schema: 2, objects: [{ id: "o1", kind: "chart" }] } as WorkbookDoc;
    const m = { ...base, tabs: [tab("a", { name: "Mine" }), base.tabs![1]!, tab("c")] } as WorkbookDoc;
    const t = { ...base, schema: 2, objects: [{ id: "o1", kind: "chart" }, { id: "o2", kind: "pivot" }] } as WorkbookDoc;
    const out = mergeDoc(b, m, t).doc as WorkbookDoc & { objects?: unknown };
    expect(out.schema).toBe(2);
    expect(out.objects).toEqual([{ id: "o1", kind: "chart" }, { id: "o2", kind: "pivot" }]);
    expect(byKey(out, "a")!.name).toBe("Mine");
  });

  it("unknown tab fields are kept from theirs", () => {
    const t = doc([{ ...tab("a"), anchor: { x: 1 } } as SheetTab, base.tabs![1]!, tab("c")]);
    const m = doc([tab("a", { name: "Mine" }), base.tabs![1]!, tab("c")]);
    const out = byKey(mergeDoc(base, m, t).doc, "a") as SheetTab & { anchor?: unknown };
    expect(out.anchor).toEqual({ x: 1 });
    expect(out.name).toBe("Mine");
  });

  it("inputs are not mutated and the result shares nothing with them", () => {
    const b = structuredClone(base);
    const m = doc([tab("c"), tab("a", { name: "M" }), { ...base.tabs![1]!, frozen: { columns: 9 } }, tab("m")]);
    const t = doc([tab("t"), tab("a", { order: ["q"] }), base.tabs![1]!]);
    const before = JSON.stringify([b, m, t]);
    const { doc: out } = mergeDoc(b, m, t);
    expect(JSON.stringify([b, m, t])).toBe(before);
    for (const x of out.tabs ?? []) {
      (x as { name: string }).name = "changed";
      if (x.order) x.order.push("z");
      if (x.frozen) x.frozen.columns = 99;
    }
    expect(JSON.stringify([b, m, t])).toBe(before);
  });
});

/** A small seeded generator, so a failing case can be replayed. */
function rng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let x = Math.imul(s ^ (s >>> 15), 1 | s);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
}

function randomDoc(next: () => number, from?: WorkbookDoc): WorkbookDoc {
  const pick = <T,>(xs: readonly T[]) => xs[Math.floor(next() * xs.length)]!;
  let tabs = (from?.tabs ?? []).map(t => structuredClone(t));
  tabs = tabs.filter(() => next() > 0.2);
  tabs = tabs.map(t => {
    const copy: SheetTab = { ...t };
    if (next() < 0.3) copy.name = pick(["N1", "N2", "Tổng hợp", "Q4", "Tab a", "tab b"]);
    if (next() < 0.3) copy.frozen = { columns: Math.floor(next() * 4) };
    if (next() < 0.2) copy.order = [pick(["x", "y"]), pick(["z", "w"])];
    if (next() < 0.2) delete copy.order;
    if (next() < 0.3) copy.content = `sha256:${Math.floor(next() * 1000)}`;
    return copy;
  });
  if (next() < 0.4) tabs.sort(() => next() - 0.5);
  const fresh = Math.floor(next() * 3);
  for (let i = 0; i < fresh; i++) {
    const at = Math.floor(next() * (tabs.length + 1));
    tabs.splice(at, 0, tab(`k${Math.floor(next() * 1e6)}`, { kind: pick(["sheet", "data", "pivot"] as const) }));
  }
  if (tabs.length === 0) tabs.push(tab(`k${Math.floor(next() * 1e6)}`));
  // The server keeps tab names unique (case-insensitive): a clash generated above gets its key as its name.
  const seen = new Set<string>();
  for (const t of tabs) {
    if (seen.has(t.name.toLowerCase())) t.name = `T-${t.key}`;
    seen.add(t.name.toLowerCase());
  }
  const active = pick(tabs).key;
  return { schema: 1, tabs, active_tab: active };
}

const withoutContent = (d: WorkbookDoc) => ({ ...d, tabs: (d.tabs ?? []).map(({ content: _c, ...rest }) => rest) });

describe("mergeDoc, tab names", () => {
  const names = (d: WorkbookDoc) => (d.tabs ?? []).map(t => t.name);

  it("my rename onto a name their new tab took gets a free name, listed on field name", () => {
    const mine = doc([tab("a", { name: "Orders" }), base.tabs![1]!, tab("c")]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c"), tab("t", { name: "Orders" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "t")!.name).toBe("Orders");
    expect(byKey(out, "a")!.name).toBe("Orders (2)");
    expect(conflicts).toEqual([{ tab: "a", field: "name" }]);
  });

  it("names clash without regard to case, surrounding spaces or Unicode form, as the server reads them", () => {
    const mine = doc([tab("a", { name: "ORDERS" }), base.tabs![1]!, tab("c"), tab("m", { name: "Tổng hợp" })]);
    // Their names: lower case with a trailing space, and the decomposed form of "Tổng hợp".
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c"), tab("t", { name: "orders " }), tab("u", { name: "To\u0302\u0309ng ho\u031b\u0323p" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "a")!.name).toBe("ORDERS (2)");
    expect(byKey(out, "m")!.name).toBe("Tổng hợp (2)");
    expect(conflicts).toEqual([{ tab: "a", field: "name" }, { tab: "m", field: "name" }]);
  });

  it("my new tab named like their rename gets a free name", () => {
    const mine = doc([...base.tabs!, tab("m", { name: "Q4" })]);
    const theirs = doc([tab("a", { name: "Q4" }), base.tabs![1]!, tab("c")]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(byKey(out, "a")!.name).toBe("Q4");
    expect(byKey(out, "m")!.name).toBe("Q4 (2)");
    expect(conflicts).toEqual([{ tab: "m", field: "name" }]);
  });

  it("the free name skips names already taken and fits 31 letters", () => {
    const long = "A".repeat(31);
    const mine = doc([tab("a", { name: "Orders" }), base.tabs![1]!, tab("c", { name: long })]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c"), tab("t", { name: "Orders" }), tab("u", { name: "Orders (2)" }), tab("v", { name: long.toLowerCase() })]);
    const out = mergeDoc(base, mine, theirs).doc;
    expect(byKey(out, "a")!.name).toBe("Orders (3)");
    expect(byKey(out, "c")!.name).toBe(`${"A".repeat(27)} (2)`);
  });

  it("two of my tabs never take one free name", () => {
    const mine = doc([tab("a", { name: "Orders" }), base.tabs![1]!, tab("c"), tab("m", { name: "Orders (2)" })]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c"), tab("t", { name: "Orders" })]);
    const out = mergeDoc(base, mine, theirs).doc;
    expect(new Set(names(out).map(n => n.toLowerCase())).size).toBe(names(out).length);
    expect(byKey(out, "m")!.name).toBe("Orders (2)");
    expect(byKey(out, "a")!.name).toBe("Orders (3)");
  });

  it("two long names of mine that shorten to one free name still differ", () => {
    const x = `${"A".repeat(30)}x`;
    const y = `${"A".repeat(30)}y`;
    const mine = doc([tab("a", { name: x }), base.tabs![1]!, tab("c", { name: y })]);
    const theirs = doc([tab("a"), base.tabs![1]!, tab("c"), tab("t", { name: x }), tab("u", { name: y })]);
    const out = mergeDoc(base, mine, theirs).doc;
    expect(byKey(out, "a")!.name).toBe(`${"A".repeat(27)} (2)`);
    expect(byKey(out, "c")!.name).toBe(`${"A".repeat(27)} (3)`);
  });

  it("a name I kept is not renamed: their tab is never the one that moves", () => {
    // They renamed b to my tab a's unchanged name. Mine still holds the old name, so the clash is theirs: left alone.
    const theirs = doc([tab("a"), { ...base.tabs![1]!, name: "Tab a" }, tab("c")]);
    const mine = doc([tab("a"), base.tabs![1]!, tab("c", { frozen: { columns: 2 } })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(names(out)).toEqual(["Tab a", "Tab a", "Tab c"]);
    expect(conflicts).toEqual([]);
  });
});

describe("mergeDoc, never an empty document", () => {
  it("I delete a while they delete the other tab: theirs is kept and listed as deleted", () => {
    const two = doc([tab("a"), tab("b")]);
    const mine = doc([tab("b")]);
    const theirs = doc([tab("a")]);
    const { doc: out, conflicts } = mergeDoc(two, mine, theirs);
    expect(keys(out)).toEqual(["a"]);
    expect(out.active_tab).toBe("a");
    expect(conflicts).toEqual([{ tab: "a", field: "deleted" }]);
  });

  it("every tab of theirs comes back, in their order", () => {
    const three = doc([tab("a"), tab("b"), tab("c")]);
    const { doc: out, conflicts } = mergeDoc(three, doc([tab("a")]), doc([tab("c"), tab("b")]));
    expect(keys(out)).toEqual(["c", "b"]);
    expect(conflicts).toEqual([{ tab: "c", field: "deleted" }, { tab: "b", field: "deleted" }]);
  });

  it("my new tab means the document is not empty: nothing comes back", () => {
    const two = doc([tab("a"), tab("b")]);
    const { doc: out, conflicts } = mergeDoc(two, doc([tab("b"), tab("m")]), doc([tab("a")]));
    expect(keys(out)).toEqual(["m"]);
    expect(conflicts).toEqual([]);
  });
});

describe("mergeDoc, properties", () => {
  it("mergeDoc(b, b, t) equals t, with no conflicts", () => {
    for (let seed = 1; seed <= 300; seed++) {
      const next = rng(seed);
      const b = randomDoc(next, randomDoc(next));
      const t = randomDoc(next, b);
      const { doc: out, conflicts } = mergeDoc(b, b, t);
      expect(out, `seed ${seed}`).toEqual(t);
      expect(conflicts, `seed ${seed}`).toEqual([]);
    }
  });

  it("mergeDoc(b, m, b) equals m except content hashes, with no conflicts", () => {
    for (let seed = 1; seed <= 300; seed++) {
      const next = rng(seed * 7919);
      const b = randomDoc(next, randomDoc(next));
      const m = randomDoc(next, b);
      const { doc: out, conflicts } = mergeDoc(b, m, b);
      expect(withoutContent(out), `seed ${seed}`).toEqual(withoutContent(m));
      expect(conflicts, `seed ${seed}`).toEqual([]);
      for (const t of out.tabs ?? []) {
        const inBase = byKey(b, t.key);
        if (inBase !== undefined) expect(t.content, `seed ${seed} ${t.key}`).toBe(inBase.content);
      }
    }
  });

  it("the result's tab names are unique, as the server folds them, and it has a tab whenever theirs does", () => {
    const fold = (n: string) => n.trim().normalize("NFC").toLowerCase();
    for (let seed = 1; seed <= 300; seed++) {
      const next = rng(seed * 15485863);
      const b = randomDoc(next, randomDoc(next));
      const t = randomDoc(next, b);
      const { doc: out } = mergeDoc(b, randomDoc(next, b), t);
      const n = (out.tabs ?? []).map(x => fold(x.name));
      expect(new Set(n).size, `seed ${seed} ${n.join("|")}`).toBe(n.length);
      expect(n.length, `seed ${seed}`).toBeGreaterThan(0);
    }
  });

  it("the result's tab keys are unique and the active tab exists", () => {
    for (let seed = 1; seed <= 300; seed++) {
      const next = rng(seed * 104729);
      const b = randomDoc(next, randomDoc(next));
      const { doc: out } = mergeDoc(b, randomDoc(next, b), randomDoc(next, b));
      const k = keys(out);
      expect(new Set(k).size, `seed ${seed}`).toBe(k.length);
      if (k.length > 0) expect(k, `seed ${seed}`).toContain(out.active_tab);
    }
  });
});
