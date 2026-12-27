import type { CellRange } from "@/api/generated/model";
import { formatAddress } from "../shell/nameBoxParse";
import type { CondPointKind, CondRule, CondScalePoint, CondSkipReason, CondWhen } from "./condTypes";

export const RULES_VISIBLE_TEXT = "Rules are visible to everyone who can open this workbook, with the values in them.";
export const OWN_VALUES_TEXT = "Colours come from the values each person may see, so two people may see different colours.";

export type NumberOp = Extract<CondWhen, { kind: "number" }>["op"];
export type TextOp = Extract<CondWhen, { kind: "text" }>["op"];

export const NUMBER_OPS: Record<NumberOp, string> = {
  gt: "is greater than",
  gte: "is at least",
  lt: "is less than",
  lte: "is at most",
  eq: "is equal to",
  ne: "is not equal to",
  between: "is between",
  not_between: "is not between",
};
export const TEXT_OPS: Record<TextOp, string> = {
  contains: "contains",
  not_contains: "does not contain",
  starts_with: "starts with",
  ends_with: "ends with",
  equals: "is exactly",
};
export const POINTS: Record<CondPointKind, string> = { min: "Lowest value", max: "Highest value", number: "Number", percent: "Percent", percentile: "Percentile" };

/** A typed decimal with its thousands apart, digit for digit: never through a float. Anything else is shown as it is. */
export function groupDigits(n: string): string {
  const m = /^([+-]?)(\d+)(\.\d+)?$/.exec(n);
  return m === null ? n : `${m[1]}${m[2]!.replace(/\B(?=(\d{3})+$)/g, ",")}${m[3] ?? ""}`;
}

export const rangesText = (ranges: readonly CellRange[]) => ranges.map(r => formatAddress(r.r0, r.c0, r.r1, r.c1)).join(", ");

function pointText(p: CondScalePoint): string {
  if (p.kind === "min") return "the lowest value";
  if (p.kind === "max") return "the highest value";
  const n = groupDigits(p.value ?? "");
  return p.kind === "number" ? n : p.kind === "percent" ? `${n}%` : `percentile ${n}`;
}

/** What the rule colours: ranges of cells, or the table's columns by the names on screen. */
export function targetText(rule: CondRule, titleOf: (column: string) => string): string {
  return rule.target.kind === "cells" ? rangesText(rule.target.ranges) : rule.target.columns.map(titleOf).join(", ");
}

/** The rule as one sentence: "Amount is greater than 50,000". */
export function ruleText(rule: CondRule, titleOf: (column: string) => string): string {
  const what = targetText(rule, titleOf);
  const { when } = rule;
  switch (when.kind) {
    case "number":
      return `${what} ${NUMBER_OPS[when.op]} ${groupDigits(when.a)}${when.op === "between" || when.op === "not_between" ? ` and ${groupDigits(when.b ?? "")}` : ""}`;
    case "text":
      return `${what} ${TEXT_OPS[when.op]} "${when.value}"`;
    case "empty":
      return `${what} is empty`;
    case "not_empty":
      return `${what} is not empty`;
    case "formula":
      return `${what} where ${when.formula} is true`;
    case "scale":
      return `${what} on a colour scale from ${pointText(when.min)}${when.mid == null ? "" : ` through ${pointText(when.mid)}`} to ${pointText(when.max)}`;
  }
}

/** Why a rule set no colours for this viewer. */
export function skipText(reason: CondSkipReason, onTable: boolean): string {
  switch (reason) {
    case "masked":
      return onTable ? "Not shown: this column is masked for you." : "Not shown: it reads a column that is masked for you.";
    case "too_slow":
      return "Not shown: this rule takes too long to calculate here. The values are not affected.";
    case "formula_error":
      return "Not shown: its formula could not be calculated.";
    case "source_unavailable":
      return "Not shown: a source it reads is not available to you now.";
    default:
      return "Not shown for you.";
  }
}
