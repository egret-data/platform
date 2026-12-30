import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { WorkbookDoc } from "@/api/generated/model";
import type { CellOp } from "../grid/sheet/types";
import { UNSENT_MAX_BYTES, clearAllUnsent, clearUnsent, clearUnsentExcept, listCoeditUnsentTabs, loadCoeditUnsent, loadUnsent, saveCoeditUnsent, saveUnsent, type CoeditUnsentTab, type Unsent } from "./unsentStore";

const U1 = "11111111-1111-4111-8111-111111111111";
const U2 = "22222222-2222-4222-8222-222222222222";
const WB = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const WB2 = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", tab: "s1", r, c, input });
const unsent = (over: Partial<Unsent> = {}): Unsent => ({ baseRev: 7, ops: [set(0, 0, "1")], ...over });

beforeEach(() => sessionStorage.clear());
afterEach(() => {
  vi.restoreAllMocks();
  sessionStorage.clear();
});

describe("saveUnsent and loadUnsent", () => {
  it("round-trips ops and the pending document change", () => {
    const docBase: WorkbookDoc = { schema: 1, active_tab: "s1", tabs: [{ key: "s1", name: "Sheet 1", kind: "sheet" }] };
    const u = unsent({ doc: { base: docBase, mine: { ...docBase, active_tab: "s1" } } });
    expect(saveUnsent(U1, WB, u)).toBe("saved");
    expect(loadUnsent(U1, WB)).toEqual(u);
  });

  it("round-trips Vietnamese text exactly", () => {
    const text = "Tổng doanh thu quý 4 — Đà Nẵng, Hà Nội (ước tính) 🇻🇳";
    expect(saveUnsent(U1, WB, unsent({ ops: [set(2, 3, text)] }))).toBe("saved");
    expect(loadUnsent(U1, WB)!.ops[0]).toEqual(set(2, 3, text));
  });

  it("is kept in sessionStorage, never in localStorage", () => {
    saveUnsent(U1, WB, unsent());
    expect(sessionStorage.length).toBe(1);
    expect(localStorage.length).toBe(0);
  });

  it("other user on the same browser sees nothing", () => {
    saveUnsent(U1, WB, unsent());
    expect(loadUnsent(U2, WB)).toBeNull();
    expect(loadUnsent(U1, WB2)).toBeNull();
  });

  it("a user whose id is a prefix of another's sees nothing of theirs", () => {
    saveUnsent("u1", WB, unsent());
    expect(loadUnsent("u", WB)).toBeNull();
    saveUnsent("u", WB, unsent({ baseRev: 1 }));
    clearUnsent("u");
    expect(loadUnsent("u1", WB)).not.toBeNull();
  });

  it("a later save replaces the earlier one", () => {
    saveUnsent(U1, WB, unsent({ baseRev: 1 }));
    saveUnsent(U1, WB, unsent({ baseRev: 2 }));
    expect(loadUnsent(U1, WB)!.baseRev).toBe(2);
    expect(sessionStorage.length).toBe(1);
  });

  it("nothing saved gives null", () => {
    expect(loadUnsent(U1, WB)).toBeNull();
  });
});

describe("the 1 MB cap", () => {
  it("refuses a copy over 1 MB and keeps the older copy, not dropping another tab's text", () => {
    saveUnsent(U1, WB, unsent({ baseRev: 1, ops: [set(3, 4, "other tab")] }));
    const big = "x".repeat(UNSENT_MAX_BYTES);
    expect(saveUnsent(U1, WB, unsent({ ops: [set(0, 0, big)] }))).toBe("too_large");
    expect(loadUnsent(U1, WB)?.ops).toEqual([set(3, 4, "other tab")]);
  });

  it("counts bytes, not characters: 400,000 Vietnamese letters are over 1 MB", () => {
    expect(UNSENT_MAX_BYTES).toBe(1024 * 1024);
    // "ổ" is 3 bytes in UTF-8: 1.2 MB, though only 400,000 characters.
    expect(saveUnsent(U1, WB, unsent({ ops: [set(0, 0, "ổ".repeat(400_000))] }))).toBe("too_large");
  });

  it("keeps a copy just under the cap", () => {
    const overhead = JSON.stringify(unsent({ ops: [set(0, 0, "")] })).length;
    const fill = "x".repeat(UNSENT_MAX_BYTES - overhead - 64);
    expect(saveUnsent(U1, WB, unsent({ ops: [set(0, 0, fill)] }))).toBe("saved");
  });
});

describe("storage that fails", () => {
  it("full storage does not throw and says the copy is not kept", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    expect(() => saveUnsent(U1, WB, unsent())).not.toThrow();
    expect(saveUnsent(U1, WB, unsent())).toBe("too_large");
  });

  it("forbidden storage (a sandboxed frame) does not throw anywhere", () => {
    const spy = vi.spyOn(window, "sessionStorage", "get").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    expect(saveUnsent(U1, WB, unsent())).toBe("too_large");
    expect(loadUnsent(U1, WB)).toBeNull();
    expect(() => clearUnsent(U1, WB)).not.toThrow();
    expect(() => clearUnsent(U1)).not.toThrow();
    expect(spy).toHaveBeenCalled();
  });

  it("reads that throw give null", () => {
    saveUnsent(U1, WB, unsent());
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("boom");
    });
    expect(loadUnsent(U1, WB)).toBeNull();
  });

  it("broken JSON gives null", () => {
    saveUnsent(U1, WB, unsent());
    const key = sessionStorage.key(0)!;
    sessionStorage.setItem(key, "{not json");
    expect(loadUnsent(U1, WB)).toBeNull();
  });

  it.each([
    ["null", "null"],
    ["a number", "42"],
    ["no ops", JSON.stringify({ baseRev: 1 })],
    ["ops not a list", JSON.stringify({ baseRev: 1, ops: {} })],
    ["baseRev a string", JSON.stringify({ baseRev: "1", ops: [] })],
    ["baseRev negative", JSON.stringify({ baseRev: -1, ops: [] })],
    ["an op that is not an object", JSON.stringify({ baseRev: 1, ops: [1] })],
    ["doc without base", JSON.stringify({ baseRev: 1, ops: [], doc: { mine: {} } })],
  ])("a stored value of the wrong shape (%s) gives null", (_name, raw) => {
    saveUnsent(U1, WB, unsent());
    sessionStorage.setItem(sessionStorage.key(0)!, raw);
    expect(loadUnsent(U1, WB)).toBeNull();
  });
});

describe("clearUnsent", () => {
  it("clears one workbook", () => {
    saveUnsent(U1, WB, unsent());
    saveUnsent(U1, WB2, unsent());
    clearUnsent(U1, WB);
    expect(loadUnsent(U1, WB)).toBeNull();
    expect(loadUnsent(U1, WB2)).not.toBeNull();
  });

  it("without a workbook clears every copy of that user (sign-out), and only theirs", () => {
    saveUnsent(U1, WB, unsent());
    saveUnsent(U1, WB2, unsent());
    saveUnsent(U2, WB, unsent());
    sessionStorage.setItem("other-app", "keep");
    clearUnsent(U1);
    expect(loadUnsent(U1, WB)).toBeNull();
    expect(loadUnsent(U1, WB2)).toBeNull();
    expect(loadUnsent(U2, WB)).not.toBeNull();
    expect(sessionStorage.getItem("other-app")).toBe("keep");
  });
});

describe("listCoeditUnsentTabs", () => {
  it("lists the tabs of this user and workbook with a stored copy only", () => {
    const write = (input: string, writeId: string) => ({ writes: [{ ops: [set(0, 0, input)], baseRev: 1, writeId }] });
    saveCoeditUnsent(U1, WB, "s1", write("a", "w1"));
    saveCoeditUnsent(U1, WB, "s2", { writes: [], kept: { ops: [set(0, 0, "b")], why: null } });
    saveCoeditUnsent(U1, WB2, "s3", write("c", "w3"));
    saveCoeditUnsent(U2, WB, "s4", write("d", "w4"));
    expect(listCoeditUnsentTabs(U1, WB).sort()).toEqual(["s1", "s2"]);
  });
});

describe("sign-out and a different user (S5 §5.1)", () => {
  const ops = [{ op: "set", r: 0, c: 0, input: "x" }] as Unsent["ops"];
  beforeEach(() => sessionStorage.clear());

  it("clearAllUnsent drops every user's copy and nothing else", () => {
    saveUnsent("u1", "wb1", { baseRev: 1, ops });
    saveUnsent("u2", "wb2", { baseRev: 1, ops });
    sessionStorage.setItem("other", "keep");
    clearAllUnsent();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(loadUnsent("u2", "wb2")).toBeNull();
    expect(sessionStorage.getItem("other")).toBe("keep");
  });

  it("clearUnsentExcept keeps the signed-in user's copy and drops the others", () => {
    saveUnsent("u1", "wb1", { baseRev: 1, ops });
    saveUnsent("u2", "wb1", { baseRev: 2, ops });
    clearUnsentExcept("u2");
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(loadUnsent("u2", "wb1")?.baseRev).toBe(2);
  });

  it("does not throw when storage is forbidden", () => {
    vi.spyOn(window, "sessionStorage", "get").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    expect(() => clearAllUnsent()).not.toThrow();
    expect(() => clearUnsentExcept("u1")).not.toThrow();
    vi.restoreAllMocks();
  });
});

describe("saveCoeditUnsent over 1 MB", () => {
  it("keeps the oldest writes that fit instead of dropping the copy", () => {
    const big = "x".repeat(Math.floor(UNSENT_MAX_BYTES * 0.6));
    const value: CoeditUnsentTab = {
      writes: [
        { ops: [{ op: "set", r: 0, c: 0, input: big }], baseRev: 1, writeId: "w1" },
        { ops: [{ op: "set", r: 0, c: 1, input: big }], baseRev: 2, writeId: "w2" },
      ],
      kept: { ops: [{ op: "set", r: 0, c: 2, input: big }], why: null },
    };
    expect(saveCoeditUnsent(U1, WB, "s1", value)).toBe("trimmed");
    const got = loadCoeditUnsent(U1, WB, "s1");
    expect(got).not.toBeNull();
    expect(got!.writes.map(w => w.writeId)).toEqual(["w1"]);
    expect(got!.kept).toBeUndefined();
  });
});
