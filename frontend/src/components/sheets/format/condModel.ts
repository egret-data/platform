import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import type { CellRange } from "@/api/generated/model";
import { leaseCode } from "../collab/leaseErrors";
import { EarlierChange, isUnanswered } from "../extract/extractErrors";
import type { CellOp } from "../grid/sheet/types";
import { isMovedOn } from "../grid/sheet/readRetry";
import { LayoutMoved } from "../grid/sheet/sheetOpsErrors";
import { objectChangeText } from "../objects/useObjectChange";
import { rangesText, type NumberOp, type TextOp } from "./condText";
import type { CondPointKind, CondRule, CondScalePoint, CondStyle, CondWhen } from "./condTypes";

/** Where a list of rules belongs: the sheet's cells, or one connected table. */
export type Place = { kind: "cells" } | { kind: "table"; id: string };

export type When = `number.${NumberOp}` | `text.${TextOp}` | "empty" | "not_empty" | "formula" | "scale";
export interface PointDraft {
  kind: CondPointKind;
  value: string;
  color: string;
}

/** All the form holds, as typed: nothing is lost when another condition is looked at, and no number is ever parsed. */
export interface RuleDraft {
  ranges: string;
  columns: string[];
  when: When;
  a: string;
  b: string;
  text: string;
  formula: string;
  min: PointDraft;
  mid: PointDraft | null;
  max: PointDraft;
  style: CondStyle;
  stop: boolean;
}

/** The part of the form a refusal is about; `form` when it is about none. */
export type Field = "target" | "when" | "a" | "b" | "text" | "formula" | "min" | "mid" | "max" | "style" | "form";
export interface Refusal {
  field: Field;
  text: string;
}

const MID: PointDraft = { kind: "percent", value: "50", color: "#ffffff" };
const EMPTY: Omit<RuleDraft, "ranges" | "columns"> = {
  when: "number.gt",
  a: "",
  b: "",
  text: "",
  formula: "=",
  min: { kind: "min", value: "", color: "#ffffff" },
  mid: null,
  max: { kind: "max", value: "", color: "#57bb8a" },
  style: { fill: "#fde2e1" },
  stop: false,
};
export const newMid = (): PointDraft => ({ ...MID });

export function newDraft(ranges: readonly CellRange[], columns: readonly string[]): RuleDraft {
  return { ...EMPTY, ranges: rangesText(ranges), columns: [...columns] };
}

const pointDraft = (p: CondScalePoint): PointDraft => ({ kind: p.kind, value: p.value ?? "", color: p.color });

export function draftOf(rule: CondRule): RuleDraft {
  const { target, when } = rule;
  const draft: RuleDraft = { ...EMPTY, ranges: target.kind === "cells" ? rangesText(target.ranges) : "", columns: target.kind === "columns" ? [...target.columns] : [], style: { ...(rule.style ?? EMPTY.style) }, stop: rule.stop === true };
  switch (when.kind) {
    case "number":
      return { ...draft, when: `number.${when.op}`, a: when.a, b: when.b ?? "" };
    case "text":
      return { ...draft, when: `text.${when.op}`, text: when.value };
    case "formula":
      return { ...draft, when: "formula", formula: when.formula };
    case "scale":
      return { ...draft, when: "scale", min: pointDraft(when.min), mid: when.mid == null ? null : pointDraft(when.mid), max: pointDraft(when.max) };
    default:
      return { ...draft, when: when.kind };
  }
}

const letters = (text: string) => [...text.toUpperCase()].reduce((n, ch) => n * 26 + ch.charCodeAt(0) - 64, 0) - 1;
const RANGE_HELP = "Type cells such as A1:C20, a column such as B:B, or several with commas.";

/** `A1:C20, E5, B:B` as ranges of the sheet; whole columns and rows end where the sheet does. */
export function parseRanges(text: string, sheet: { rows: number; cols: number }): { ranges: CellRange[] } | { error: string } {
  const parts = text.split(/[,;]/).map(p => p.trim().replace(/\$/g, "")).filter(p => p !== "");
  if (parts.length === 0) return { error: RANGE_HELP };
  const ranges: CellRange[] = [];
  for (const part of parts) {
    const cells = /^([a-z]{1,3})(\d{1,7})(?::([a-z]{1,3})(\d{1,7}))?$/i.exec(part);
    const cols = /^([a-z]{1,3}):([a-z]{1,3})$/i.exec(part);
    const rows = /^(\d{1,7}):(\d{1,7})$/.exec(part);
    let r: [number, number];
    let c: [number, number];
    if (cells !== null) {
      r = [Number(cells[2]) - 1, Number(cells[4] ?? cells[2]) - 1];
      c = [letters(cells[1]!), letters(cells[3] ?? cells[1]!)];
    } else if (cols !== null) {
      r = [0, sheet.rows - 1];
      c = [letters(cols[1]!), letters(cols[2]!)];
    } else if (rows !== null) {
      r = [Number(rows[1]) - 1, Number(rows[2]) - 1];
      c = [0, sheet.cols - 1];
    } else return { error: `"${part}" is not a range of cells. ${RANGE_HELP}` };
    const range = { r0: Math.min(...r), c0: Math.min(...c), r1: Math.max(...r), c1: Math.max(...c) };
    if (range.r0 < 0) return { error: `"${part}" is not a range of cells: rows start at 1.` };
    ranges.push(range);
  }
  return { ranges };
}

function pointOf(p: PointDraft): CondScalePoint {
  return p.kind === "min" || p.kind === "max" ? { kind: p.kind, color: p.color } : { kind: p.kind, value: p.value.trim(), color: p.color };
}

function whenOf(d: RuleDraft): CondWhen {
  const [kind, op] = d.when.split(".") as [string, string | undefined];
  if (kind === "number") return { kind: "number", op: op as NumberOp, a: d.a.trim(), ...(op === "between" || op === "not_between" ? { b: d.b.trim() } : {}) };
  if (kind === "text") return { kind: "text", op: op as TextOp, value: d.text };
  if (kind === "formula") return { kind: "formula", formula: d.formula.trim() };
  if (kind === "scale") return { kind: "scale", min: pointOf(d.min), ...(d.mid === null ? {} : { mid: pointOf(d.mid) }), max: pointOf(d.max) };
  return { kind: kind as "empty" | "not_empty" };
}

/** Only what is set: an absent property is left as the cell has it. */
function styleOf(style: CondStyle): CondStyle {
  return Object.fromEntries(Object.entries(style).filter(([, v]) => v != null)) as CondStyle;
}

/** The rule the form says. The server judges what is in it; only cells that are no address are refused here. */
export function ruleOf(d: RuleDraft, id: string, place: Place, sheet: { rows: number; cols: number }): { rule: CondRule } | { refusal: Refusal } {
  let target: CondRule["target"];
  if (place.kind === "cells") {
    const parsed = parseRanges(d.ranges, sheet);
    if ("error" in parsed) return { refusal: { field: "target", text: parsed.error } };
    target = { kind: "cells", ranges: parsed.ranges };
  } else target = { kind: "columns", columns: d.columns };
  return { rule: { id, target, when: whenOf(d), ...(d.when === "scale" ? {} : { style: styleOf(d.style) }), ...(d.stop ? { stop: true } : {}) } };
}

/** An id no rule of the list has. */
export function newRuleId(rules: readonly CondRule[]): string {
  const used = new Set(rules.map(r => r.id));
  for (;;) {
    const id = `cf_${Array.from(crypto.getRandomValues(new Uint8Array(4)), b => b.toString(16).padStart(2, "0")).join("")}`;
    if (!used.has(id)) return id;
  }
}

const on = (place: Place) => (place.kind === "table" ? { object: place.id } : {});
export const insertOp = (place: Place, rule: CondRule, at: number): CellOp => ({ op: "cond_insert", ...on(place), rule, at });
export const updateOp = (place: Place, rule: CondRule): CellOp => ({ op: "cond_update", ...on(place), rule });
export const deleteOp = (place: Place, id: string): CellOp => ({ op: "cond_delete", ...on(place), id });
export const moveOp = (place: Place, id: string, to: number): CellOp => ({ op: "cond_move", ...on(place), id, to });

function fieldOf(path: string): Field {
  const at = path.replace(/^ops\[\d+\]\.rule\.?/, "");
  if (at.startsWith("target")) return "target";
  if (at.startsWith("style")) return "style";
  const [, part] = /^when\.(\w+)/.exec(at) ?? [];
  switch (part) {
    case "a":
    case "b":
    case "formula":
    case "min":
    case "mid":
    case "max":
      return part;
    case "value":
      return "text";
    case "kind":
    case "op":
      return "when";
    default:
      return "form";
  }
}

const sentence = (text: string) => (/[.!?]$/.test(text) ? text : `${text}.`);

/** Why a change of the rules was refused, in the server's words where it has some, and the field it is about. */
export function refusalOf(error: unknown, control: string | null): Refusal {
  const form = (text: string): Refusal => ({ field: "form", text });
  if (error instanceof EarlierChange || error instanceof LayoutMoved || leaseCode(error) !== null || isMovedOn(error)) return form(objectChangeText(error, control));
  if (isUnanswered(error)) return form("No answer came back, so the rule may already be saved. Look at the list before you try again.");
  if (error instanceof ApiError) {
    const { field, reason } = ((error.body as { details?: { field?: unknown; reason?: unknown } | null } | undefined)?.details ?? {}) as { field?: unknown; reason?: unknown };
    if (error.code === "invalid_input" && typeof field === "string") {
      // The message may begin with the field's path, which says nothing to a person.
      const plain = errorText(error, "The rule was not saved.");
      const said = typeof reason === "string" ? reason : plain.startsWith(`${field}: `) ? plain.slice(field.length + 2) : plain;
      return { field: fieldOf(field), text: sentence(said) };
    }
    if (error.code === "invalid_op" && typeof reason === "string") return form(sentence(reason));
  }
  return form(objectChangeText(error, control));
}
