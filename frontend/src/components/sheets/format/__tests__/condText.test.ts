import { describe, expect, it } from "vitest";
import { groupDigits, ruleText, skipText } from "../condText";
import type { CondRule, CondWhen } from "../condTypes";

const cells: CondRule["target"] = { kind: "cells", ranges: [{ r0: 0, c0: 0, r1: 19, c1: 0 }, { r0: 4, c0: 4, r1: 4, c1: 4 }] };
const amount: CondRule["target"] = { kind: "columns", columns: ["amount", "gone"] };
const say = (when: CondWhen, target: CondRule["target"] = cells) => ruleText({ id: "cf_1", target, when }, id => (id === "amount" ? "Amount" : id));

describe("a rule as a sentence", () => {
  it.each<[CondWhen, string]>([
    [{ kind: "number", op: "gt", a: "50000" }, "A1:A20, E5 is greater than 50,000"],
    [{ kind: "number", op: "not_between", a: "-1234.50", b: "9" }, "A1:A20, E5 is not between -1,234.50 and 9"],
    [{ kind: "text", op: "contains", value: "late*" }, 'A1:A20, E5 contains "late*"'],
    [{ kind: "empty" }, "A1:A20, E5 is empty"],
    [{ kind: "not_empty" }, "A1:A20, E5 is not empty"],
    [{ kind: "formula", formula: "=$A1>1" }, "A1:A20, E5 where =$A1>1 is true"],
    [{ kind: "scale", min: { kind: "min", color: "#ffffff" }, mid: { kind: "percentile", value: "50", color: "#ffff00" }, max: { kind: "number", value: "1000", color: "#00ff00" } }, "A1:A20, E5 on a colour scale from the lowest value through percentile 50 to 1,000"],
  ])("%o", (when, text) => expect(say(when)).toBe(text));

  it("a table's columns by the names on screen; one that is gone by its id", () => {
    expect(say({ kind: "number", op: "gt", a: "50000" }, amount)).toBe("Amount, gone is greater than 50,000");
  });

  it("digits are grouped one by one, past what a float holds; what is no plain number stays", () => {
    expect(["12345678901234567890.10", "999", "-1000", "1.5e9", "0.0001234", ""].map(groupDigits)).toEqual(["12,345,678,901,234,567,890.10", "999", "-1,000", "1.5e9", "0.0001234", ""]);
  });

  it("each reason a rule was skipped has its own words, also one this client does not know", () => {
    const all = (["masked", "too_slow", "formula_error", "source_unavailable", "new_one"] as never[]).map(r => skipText(r, true));
    expect(new Set(all).size).toBe(5);
    expect(all.every(t => t.startsWith("Not shown"))).toBe(true);
    expect(all[0]).toBe("Not shown: this column is masked for you.");
  });
});
