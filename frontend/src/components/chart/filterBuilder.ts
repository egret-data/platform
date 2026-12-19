import type { ChartFilter } from "@/api/charts";
import type { DatasetColumn } from "@/api/datasets";

export type FilterColumnType = "string" | "numeric" | "temporal" | "boolean";

export type FilterOperator =
  | "eq" | "ne" | "contains" | "not_contains" | "starts_with" | "ends_with"
  | "matches" | "not_matches" | "in" | "not_in"
  | "gt" | "ge" | "lt" | "le" | "between"
  | "on" | "before" | "after" | "on_or_before" | "on_or_after"
  | "is_true" | "is_false"
  | "is_null" | "is_not_null";

export interface OperatorOption {
  op: FilterOperator;
  label: string;
}

export const OPERATORS: Record<FilterColumnType, readonly OperatorOption[]> = {
  string: [
    { op: "eq", label: "is" },
    { op: "ne", label: "is not" },
    { op: "contains", label: "contains" },
    { op: "not_contains", label: "does not contain" },
    { op: "starts_with", label: "starts with" },
    { op: "ends_with", label: "ends with" },
    { op: "in", label: "is one of" },
    { op: "not_in", label: "is not one of" },
    { op: "is_null", label: "is empty" },
    { op: "is_not_null", label: "is not empty" },
  ],
  numeric: [
    { op: "eq", label: "=" },
    { op: "ne", label: "≠" },
    { op: "gt", label: ">" },
    { op: "ge", label: "≥" },
    { op: "lt", label: "<" },
    { op: "le", label: "≤" },
    { op: "between", label: "between" },
    { op: "in", label: "is one of" },
    { op: "not_in", label: "is not one of" },
    { op: "is_null", label: "is empty" },
    { op: "is_not_null", label: "is not empty" },
  ],
  temporal: [
    { op: "on", label: "on" },
    { op: "before", label: "before" },
    { op: "after", label: "after" },
    { op: "on_or_before", label: "on or before" },
    { op: "on_or_after", label: "on or after" },
    { op: "between", label: "between" },
    { op: "is_null", label: "is empty" },
    { op: "is_not_null", label: "is not empty" },
  ],
  boolean: [
    { op: "is_true", label: "is true" },
    { op: "is_false", label: "is false" },
    { op: "is_null", label: "is empty" },
    { op: "is_not_null", label: "is not empty" },
  ],
};

const FALLBACK_LABELS: Record<FilterOperator, string> = {
  eq: "is",
  ne: "is not",
  contains: "contains",
  not_contains: "does not contain",
  starts_with: "starts with",
  ends_with: "ends with",
  matches: "matches",
  not_matches: "does not match",
  in: "is one of",
  not_in: "is not one of",
  gt: ">",
  ge: "≥",
  lt: "<",
  le: "≤",
  between: "between",
  on: "on",
  before: "before",
  after: "after",
  on_or_before: "on or before",
  on_or_after: "on or after",
  is_true: "is true",
  is_false: "is false",
  is_null: "is empty",
  is_not_null: "is not empty",
};

export interface FilterUi {
  col: string;
  type: FilterColumnType;
  op: FilterOperator;
  value: string;
  value2: string;
  indices: number[];
  items?: string[];
  missing?: boolean;
  raw?: ChartFilter[];
}

export function filterColumnType(col: Pick<DatasetColumn, "is_temporal" | "type_generic">): FilterColumnType {
  if (col.is_temporal) return "temporal";
  if (col.type_generic === "numeric") return "numeric";
  if (col.type_generic === "boolean") return "boolean";
  return "string";
}

const ISO_DATE = /^(\d{4})-(\d{2})-(\d{2})$/;

export function isIsoDate(text: string): boolean {
  const m = ISO_DATE.exec(text.trim());
  if (!m) return false;
  const y = Number(m[1]);
  const mo = Number(m[2]);
  const d = Number(m[3]);
  const dt = new Date(Date.UTC(y, mo - 1, d));
  return dt.getUTCFullYear() === y && dt.getUTCMonth() === mo - 1 && dt.getUTCDate() === d;
}

function isoToUtc(text: string): number {
  const [y, m, d] = text.trim().split("-").map(Number);
  return Date.UTC(y, m - 1, d);
}

function shiftIsoDate(text: string, days: number): string {
  return new Date(isoToUtc(text) + days * 86_400_000).toISOString().slice(0, 10);
}

function listStrings(raw: string): string[] {
  const out: string[] = [];
  for (const part of raw.split(",")) {
    const t = part.trim();
    if (t && !out.includes(t)) out.push(t);
  }
  return out;
}

function stringsOf(ui: FilterUi): string[] {
  return ui.items ?? listStrings(ui.value);
}

function parseNumbers(parts: string[]): { ok: true; values: number[] } | { ok: false; empty: boolean } {
  const nonEmpty = parts.map((s) => s.trim()).filter(Boolean);
  if (nonEmpty.length === 0) return { ok: false, empty: true };
  const out: number[] = [];
  for (const p of nonEmpty) {
    const n = Number(p);
    if (!Number.isFinite(n)) return { ok: false, empty: false };
    if (!out.includes(n)) out.push(n);
  }
  return { ok: true, values: out };
}

function numericList(ui: FilterUi): { ok: true; values: number[] } | { ok: false; empty: boolean } {
  return parseNumbers(ui.items ?? ui.value.split(","));
}

function rawValue(v: unknown): string {
  if (typeof v === "string") return v;
  if (v == null) return "";
  return String(v);
}

function valueOf(f: ChartFilter): unknown {
  return "value" in f ? f.value : undefined;
}

export function validateFilter(ui: FilterUi): string | null {
  if (!ui.col) return "Pick a column.";
  const { op, type } = ui;
  if (op === "is_null" || op === "is_not_null") return null;
  if (op === "matches" || op === "not_matches") {
    return ui.value.trim() ? null : "Enter a pattern.";
  }
  if (type === "boolean") {
    return op === "is_true" || op === "is_false" ? null : "This operator is not available for this column.";
  }
  if (type === "string") {
    if (op === "eq" || op === "ne" || op === "contains" || op === "not_contains" || op === "starts_with" || op === "ends_with") {
      return ui.value.trim() ? null : "Enter a value.";
    }
    if (op === "in" || op === "not_in") {
      return stringsOf(ui).some((item) => item.trim().length > 0) ? null : "Enter at least one value.";
    }
    return "This operator is not available for a text column.";
  }
  if (type === "numeric") {
    if (op === "eq" || op === "ne" || op === "gt" || op === "ge" || op === "lt" || op === "le") {
      if (!ui.value.trim()) return "Enter a number.";
      return Number.isFinite(Number(ui.value.trim())) ? null : "Enter a valid number.";
    }
    if (op === "between") {
      if (!ui.value.trim() || !ui.value2.trim()) return "Enter both bounds.";
      const a = Number(ui.value.trim());
      const b = Number(ui.value2.trim());
      if (!Number.isFinite(a) || !Number.isFinite(b)) return "Enter a valid number.";
      return a <= b ? null : "The lower bound must be at most the upper bound.";
    }
    if (op === "in" || op === "not_in") {
      const parsed = numericList(ui);
      if (!parsed.ok) return parsed.empty ? "Enter at least one value." : "Enter a valid number.";
      return null;
    }
    return "This operator is not available for a number column.";
  }
  if (op === "on" || op === "before" || op === "after" || op === "on_or_before" || op === "on_or_after") {
    if (!ui.value.trim()) return "Enter a date as YYYY-MM-DD.";
    return isIsoDate(ui.value) ? null : "Enter a date as YYYY-MM-DD.";
  }
  if (op === "between") {
    if (!ui.value.trim() || !ui.value2.trim()) return "Enter both dates.";
    if (!isIsoDate(ui.value) || !isIsoDate(ui.value2)) return "Enter a date as YYYY-MM-DD.";
    return ui.value.trim() <= ui.value2.trim() ? null : "The start date must be on or before the end date.";
  }
  return "This operator is not available for a date column.";
}

export function toFilters(ui: FilterUi): ChartFilter[] {
  const error = validateFilter(ui);
  if (error) throw new Error(error);
  const { col, op } = ui;
  if (op === "is_null" || op === "is_not_null") return [{ col, op }];
  if (op === "matches" || op === "not_matches") {
    return [{ col, op: op === "matches" ? "like" : "not_like", value: ui.value }];
  }
  if (ui.type === "boolean") {
    return [{ col, op: "eq", value: op === "is_true" }];
  }
  if (ui.type === "string") {
    switch (op) {
      case "eq":
      case "ne":
        return [{ col, op, value: ui.value }];
      case "contains":
        return [{ col, op: "like", value: `%${ui.value}%` }];
      case "not_contains":
        return [{ col, op: "not_like", value: `%${ui.value}%` }];
      case "starts_with":
        return [{ col, op: "like", value: `${ui.value}%` }];
      case "ends_with":
        return [{ col, op: "like", value: `%${ui.value}` }];
      case "in":
      case "not_in":
        return [{ col, op, value: stringsOf(ui) }];
      default:
        break;
    }
  }
  if (ui.type === "numeric") {
    switch (op) {
      case "eq":
      case "ne":
      case "gt":
      case "ge":
      case "lt":
      case "le":
        return [{ col, op, value: Number(ui.value.trim()) }];
      case "between": {
        const a = Number(ui.value.trim());
        const b = Number(ui.value2.trim());
        return [{ col, op: "ge", value: a }, { col, op: "le", value: b }];
      }
      case "in":
      case "not_in": {
        const parsed = numericList(ui);
        if (!parsed.ok) throw new Error("Enter a valid number.");
        return [{ col, op, value: parsed.values }];
      }
      default:
        break;
    }
  }
  if (ui.type === "temporal") {
    const d = ui.value.trim();
    switch (op) {
      case "on":
        return [{ col, op: "ge", value: d }, { col, op: "lt", value: shiftIsoDate(d, 1) }];
      case "before":
        return [{ col, op: "lt", value: d }];
      case "after":
        return [{ col, op: "ge", value: shiftIsoDate(d, 1) }];
      case "on_or_before":
        return [{ col, op: "lt", value: shiftIsoDate(d, 1) }];
      case "on_or_after":
        return [{ col, op: "ge", value: d }];
      case "between":
        return [
          { col, op: "ge", value: d },
          { col, op: "lt", value: shiftIsoDate(ui.value2.trim(), 1) },
        ];
      default:
        break;
    }
  }
  throw new Error(`Unsupported filter operator: ${op}`);
}

function parseLikePattern(pattern: string): { kind: "contains" | "starts" | "ends"; value: string } | { kind: "raw" } {
  if (pattern.length >= 3 && pattern.startsWith("%") && pattern.endsWith("%")) {
    const value = pattern.slice(1, -1);
    if (value.length > 0) return { kind: "contains", value };
  }
  if (pattern.length >= 2 && pattern.endsWith("%") && !pattern.startsWith("%")) {
    const value = pattern.slice(0, -1);
    if (value.length > 0) return { kind: "starts", value };
  }
  if (pattern.length >= 2 && pattern.startsWith("%") && !pattern.endsWith("%")) {
    const value = pattern.slice(1);
    if (value.length > 0) return { kind: "ends", value };
  }
  return { kind: "raw" };
}

function singleUi(f: ChartFilter, index: number, column: DatasetColumn): FilterUi {
  const type = filterColumnType(column);
  const base = { col: f.col, type, value: "", value2: "", indices: [index] };
  if (f.op === "is_null" || f.op === "is_not_null") return { ...base, op: f.op };
  if (f.op === "like" || f.op === "not_like") {
    const negated = f.op === "not_like";
    const pattern = typeof f.value === "string" ? f.value : rawValue(f.value);
    const parsed = parseLikePattern(pattern);
    if (parsed.kind === "contains") {
      return { ...base, op: negated ? "not_contains" : "contains", value: parsed.value };
    }
    if (!negated && parsed.kind === "starts") return { ...base, op: "starts_with", value: parsed.value };
    if (!negated && parsed.kind === "ends") return { ...base, op: "ends_with", value: parsed.value };
    return { ...base, op: negated ? "not_matches" : "matches", value: pattern };
  }
  if (f.op === "in" || f.op === "not_in") {
    const arr = Array.isArray(f.value) ? f.value : [];
    const items = arr.map(rawValue);
    return { ...base, op: f.op, value: items.join(", "), items };
  }
  const raw = rawValue(valueOf(f));
  if (type === "boolean") {
    const truthy = raw === "true" || raw === "1";
    if (f.op === "eq") return { ...base, op: truthy ? "is_true" : "is_false" };
    if (f.op === "ne") return { ...base, op: truthy ? "is_false" : "is_true" };
  }
  if (type === "temporal") {
    switch (f.op) {
      case "eq": return { ...base, op: "on", value: raw };
      case "lt": return { ...base, op: "before", value: raw };
      case "gt": return { ...base, op: "after", value: raw };
      case "le": return { ...base, op: "on_or_before", value: raw };
      case "ge": return { ...base, op: "on_or_after", value: raw };
    }
  }
  if (f.op === "eq" || f.op === "ne" || f.op === "gt" || f.op === "ge" || f.op === "lt" || f.op === "le") {
    return { ...base, op: f.op, value: raw };
  }
  return { ...base, op: "eq", value: raw };
}

export function fromFilters(filters: ChartFilter[], columns: DatasetColumn[]): FilterUi[] {
  const byName = new Map(columns.map((c) => [c.column_name, c]));
  const groups = new Map<string, number[]>();
  filters.forEach((f, i) => {
    const list = groups.get(f.col);
    if (list) list.push(i);
    else groups.set(f.col, [i]);
  });

  const pairs = new Map<number, { indices: number[]; ui: FilterUi }>();
  for (const [name, idxs] of groups) {
    const column = byName.get(name);
    if (!column) continue;
    const type = filterColumnType(column);
    if (type === "numeric") {
      const ges = idxs.filter((i) => filters[i].op === "ge");
      const les = idxs.filter((i) => filters[i].op === "le");
      if (ges.length === 1 && les.length === 1) {
        const indices = [ges[0], les[0]].sort((a, b) => a - b);
        pairs.set(indices[0], {
          indices,
          ui: {
            col: name,
            type,
            op: "between",
            value: rawValue(valueOf(filters[ges[0]])),
            value2: rawValue(valueOf(filters[les[0]])),
            indices,
          },
        });
      }
    } else if (type === "temporal") {
      const ges = idxs.filter((i) => filters[i].op === "ge");
      const lts = idxs.filter((i) => filters[i].op === "lt");
      if (ges.length === 1 && lts.length === 1) {
        const startRaw = rawValue(valueOf(filters[ges[0]]));
        const ltRaw = rawValue(valueOf(filters[lts[0]]));
        if (isIsoDate(startRaw) && isIsoDate(ltRaw)) {
          const start = startRaw.trim();
          const end = shiftIsoDate(ltRaw, -1);
          if (end >= start) {
            const indices = [ges[0], lts[0]].sort((a, b) => a - b);
            pairs.set(indices[0], {
              indices,
              ui: {
                col: name,
                type,
                op: end === start ? "on" : "between",
                value: start,
                value2: end === start ? "" : end,
                indices,
              },
            });
          }
        }
      }
    }
  }

  const out: FilterUi[] = [];
  const used = new Set<number>();
  filters.forEach((f, i) => {
    if (used.has(i)) return;
    const pair = pairs.get(i);
    if (pair && pair.indices.every((k) => !used.has(k))) {
      pair.indices.forEach((k) => used.add(k));
      out.push(pair.ui);
      return;
    }
    const column = byName.get(f.col);
    if (!column) {
      out.push({
        col: f.col,
        type: "string",
        op: "eq",
        value: "",
        value2: "",
        indices: [i],
        missing: true,
        raw: [f],
      });
      return;
    }
    out.push(singleUi(f, i, column));
  });
  return out;
}

export function operatorLabel(type: FilterColumnType, op: FilterOperator): string {
  return OPERATORS[type].find((o) => o.op === op)?.label ?? FALLBACK_LABELS[op] ?? op;
}

function rawFilterText(f: ChartFilter): string {
  const v = "value" in f ? f.value : undefined;
  switch (f.op) {
    case "is_null": return "is empty";
    case "is_not_null": return "is not empty";
    case "like": return `matches "${String(v ?? "")}"`;
    case "not_like": return `does not match "${String(v ?? "")}"`;
    case "eq": return `= ${rawValue(v)}`;
    case "ne": return `≠ ${rawValue(v)}`;
    case "gt": return `> ${rawValue(v)}`;
    case "ge": return `≥ ${rawValue(v)}`;
    case "lt": return `< ${rawValue(v)}`;
    case "le": return `≤ ${rawValue(v)}`;
    case "in": return `is one of ${Array.isArray(v) ? v.map(rawValue).join(", ") : rawValue(v)}`;
    case "not_in": return `is not one of ${Array.isArray(v) ? v.map(rawValue).join(", ") : rawValue(v)}`;
  }
}

export function operatorText(ui: FilterUi): string {
  if (ui.missing && ui.raw?.[0]) return rawFilterText(ui.raw[0]);
  const label = operatorLabel(ui.type, ui.op);
  switch (ui.op) {
    case "is_null":
    case "is_not_null":
    case "is_true":
    case "is_false":
      return label;
    case "between":
      return `${label} ${ui.value} and ${ui.value2}`;
    case "in":
    case "not_in":
      return `${label} ${stringsOf(ui).join(", ")}`;
    case "matches":
    case "not_matches":
    case "contains":
    case "not_contains":
    case "starts_with":
    case "ends_with":
      return `${label} "${ui.value}"`;
    default:
      return `${label} ${ui.value}`;
  }
}

export function chipLabel(ui: FilterUi): string {
  return `${ui.col} ${operatorText(ui)}`;
}
