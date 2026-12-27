import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { LayoutMoved } from "../../grid/sheet/sheetOpsErrors";
import { draftOf, newDraft, newRuleId, parseRanges, refusalOf, ruleOf } from "../condModel";
import type { CondRule, CondWhen } from "../condTypes";

const SHEET = { rows: 100, cols: 26 };
const at = (r0: number, c0: number, r1 = r0, c1 = c0) => ({ r0, c0, r1, c1 });
const bad = (field: string, reason?: string, message = "no") => new ApiError(400, message, "invalid_input", { details: { field, ...(reason === undefined ? {} : { reason }) } });

describe("the ranges as typed", () => {
  it.each([
    ["A1:C20, e5", [at(0, 0, 19, 2), at(4, 4)]],
    ["C20:A1", [at(0, 0, 19, 2)]],
    ["$B$2 ; B:C", [at(1, 1), at(0, 1, 99, 2)]],
    ["3:4,", [at(2, 0, 3, 25)]],
  ])("%s", (text, ranges) => expect(parseRanges(text, SHEET)).toEqual({ ranges }));

  it.each(["", " , ", "Amount", "A0", "A1:B", "A1 B2"])("%o is refused with what to type", text => {
    expect(parseRanges(text, SHEET)).toMatchObject({ error: expect.stringMatching(/A1:C20|start at 1/) });
  });
});

describe("the form and the rule", () => {
  const whens: CondWhen[] = [
    { kind: "number", op: "lte", a: "-1.50" },
    { kind: "number", op: "between", a: "1", b: "12345678901234567890.10" },
    { kind: "text", op: "starts_with", value: " a " },
    { kind: "empty" },
    { kind: "not_empty" },
    { kind: "formula", formula: "=A1>AVERAGE(A:A)" },
    { kind: "scale", min: { kind: "min", color: "#ffffff" }, max: { kind: "percent", value: "90", color: "#00ff00" } },
    { kind: "scale", min: { kind: "number", value: "0", color: "#ffffff" }, mid: { kind: "percentile", value: "50", color: "#ffff00" }, max: { kind: "max", color: "#00ff00" } },
  ];
  it.each(whens)("%o goes through the form unchanged", when => {
    const rule: CondRule = { id: "cf_1", target: { kind: "cells", ranges: [at(0, 0, 19, 0)] }, when, ...(when.kind === "scale" ? {} : { style: { b: true, fill: "#fde2e1" } }), stop: true };
    expect(ruleOf(draftOf(rule), "cf_1", { kind: "cells" }, SHEET)).toEqual({ rule });
  });

  it("a rule of a table names columns; a second number stays out of a rule that takes one; nothing chosen is an empty style, for the server to refuse", () => {
    const d = { ...newDraft([], ["amount"]), a: " 1.5 ", b: "9", style: { b: null, fill: null } };
    expect(ruleOf(d, "cf_2", { kind: "table", id: "o1" }, SHEET)).toEqual({ rule: { id: "cf_2", target: { kind: "columns", columns: ["amount"] }, when: { kind: "number", op: "gt", a: "1.5" }, style: {} } });
  });

  it("an id is new to the list and one the server takes", () => {
    expect(newRuleId([])).toMatch(/^cf_[0-9a-f]{8}$/);
  });
});

describe("why a change was refused", () => {
  it.each([
    ["target.ranges[1]", "target"],
    ["target.columns", "target"],
    ["when.a", "a"],
    ["when.b", "b"],
    ["when.value", "text"],
    ["when.formula", "formula"],
    ["when.kind", "when"],
    ["when.min.value", "min"],
    ["when.mid.kind", "mid"],
    ["when.max.color", "max"],
    ["style", "style"],
    ["style.fill", "style"],
    ["id", "form"],
  ])("%s is said at %s", (path, field) => expect(refusalOf(bad(`ops[0].rule.${path}`, "Said"), null)).toEqual({ field, text: "Said." }));

  it("the server's sentence with or without the path before it; a limit of the list is about no field", () => {
    expect(refusalOf(bad("ops[0].rule.when.a", undefined, "ops[0].rule.when.a: Type a number"), null)).toEqual({ field: "a", text: "Type a number." });
    expect(refusalOf(bad("ops[0].rule", undefined, "A sheet can have up to 100 rules"), null)).toEqual({ field: "form", text: "A sheet can have up to 100 rules." });
  });

  it("control lost, moved rows, a conflict, no answer: each in its own words, about no field", () => {
    const text = (e: unknown, control: string | null = null) => refusalOf(e, control);
    expect(text(new ApiError(409, "locked", "edit_locked"), "Bo is editing.")).toEqual({ field: "form", text: "Bo is editing." });
    expect(text(new LayoutMoved()).text).toMatch(/moved/);
    expect(text(new ApiError(409, "x", "version_conflict")).text).toMatch(/Reload/);
    expect(text(new TypeError("network")).text).toBe("No answer came back, so the rule may already be saved. Look at the list before you try again.");
    expect(text(new ApiError(400, "x", "invalid_op", { details: { index: 0, reason: "No rule `cf_1` here" } })).text).toBe("No rule `cf_1` here.");
  });
});

describe("a refusal of the server without a reason of its own", () => {
  const refused = (message: string) => refusalOf(new ApiError(400, message, "invalid_input", { details: { field: "ops[0].rule.when.a" } }), null);
  it("is a plain sentence when the message is not for a reader", () => {
    expect(refused('ops[0].rule.when.a: ERROR: duplicate key value violates unique constraint "x"')).toEqual({ field: "a", text: "The rule was not saved." });
  });
});
