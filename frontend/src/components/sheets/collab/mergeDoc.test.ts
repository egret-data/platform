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

  it("tab added by both with the same key and different fields: theirs is kept, one conflict", () => {
    const mine = doc([...base.tabs!, tab("n", { name: "Mine", kind: "pivot" })]);
    const theirs = doc([...base.tabs!, tab("n", { name: "Theirs" })]);
    const { doc: out, conflicts } = mergeDoc(base, mine, theirs);
    expect(keys(out)).toEqual(["a", "b", "c", "n"]);
    expect(byKey(out, "n")).toMatchObject({ name: "Theirs", kind: "sheet" });
    expect(conflicts).toEqual([{ tab: "n", field: "added" }]);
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
    if (next() < 0.3) copy.name = pick(["N1", "N2", "Tổng hợp", "Q4"]);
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
  const active = tabs.length > 0 ? pick(tabs).key : "";
  return { schema: 1, tabs, active_tab: active };
}

const withoutContent = (d: WorkbookDoc) => ({ ...d, tabs: (d.tabs ?? []).map(({ content: _c, ...rest }) => rest) });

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
