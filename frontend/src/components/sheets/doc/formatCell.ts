import type { Cell, ColumnFormat } from "@/api/generated/model";

const MAX_SAFE_DIGITS = 15;

function groupThousands(integer: string): string {
  return integer.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** Rounds a decimal string half away from zero to `decimals` places, on the digits, never through a double. */
function roundDecimalString(value: string, decimals: number): string | null {
  const m = /^(-?)(\d+)(?:\.(\d+))?$/.exec(value.trim());
  if (m === null) return null;
  const sign = m[1] ?? "";
  const whole = m[2] ?? "0";
  const frac = m[3] ?? "";
  const padded = frac.padEnd(decimals, "0");
  let digits = BigInt(whole + padded.slice(0, decimals));
  if (padded.length > decimals && padded.charCodeAt(decimals) >= 53) digits += 1n;
  const text = digits.toString().padStart(decimals + 1, "0");
  const intPart = decimals === 0 ? text : text.slice(0, text.length - decimals);
  const fracPart = decimals === 0 ? "" : text.slice(text.length - decimals);
  const isZero = /^0*$/.test(intPart + fracPart);
  return `${isZero ? "" : sign}${intPart}${fracPart === "" ? "" : `.${fracPart}`}`;
}

function formatNumberString(value: string, decimals: number, thousands: boolean): string {
  const rounded = roundDecimalString(value, Math.max(0, Math.floor(decimals)));
  if (rounded === null) return value;
  const negative = rounded.startsWith("-");
  const [int = "", frac] = (negative ? rounded.slice(1) : rounded).split(".");
  const body = `${thousands ? groupThousands(int) : int}${frac === undefined ? "" : `.${frac}`}`;
  return negative ? `-${body}` : body;
}

function significantDigits(value: string): number {
  return value.replace(/^-/, "").replace(".", "").replace(/^0+/, "").length;
}


const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function formatDatePattern(iso: string, pattern: string): string | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso);
  if (m === null) return null;
  const [, y = "", mo = "", d = ""] = m;
  const monthName = MONTHS[Number(mo) - 1] ?? mo;
  return pattern
    .replace(/YYYY/g, y)
    .replace(/MMM/g, monthName)
    .replace(/MM/g, mo)
    .replace(/DD/g, d)
    .replace(/\bD\b/g, String(Number(d)))
    .replace(/(^|[^A-Za-z])M(?![A-Za-z])/g, `$1${Number(mo)}`);
}

/** The text of a plain cell, no format: what a copy, a filter value and the "general" format all show. */
export function cellText(cell: Cell | undefined): string {
  if (cell === undefined || cell.t === "null") return "";
  if (cell.t === "b") return cell.v ? "TRUE" : "FALSE";
  if (cell.t === "ts") return cell.v.includes("T") ? cell.v.replace("T", " ").replace(/Z$/, "") : cell.v;
  return cell.v;
}

/**
 * The text a cell shows under the column's format. A number stays a decimal string end to end, so a
 * value beyond 2^53 keeps every digit; a format that does not fit the cell's type shows the plain text.
 */
export function formatCell(cell: Cell | undefined, format: ColumnFormat | undefined): string {
  const plain = cellText(cell);
  if (cell === undefined || cell.t === "null" || format === undefined) return plain;
  switch (format.kind) {
    case "general":
    case "text":
      return plain;
    case "number":
      return cell.t === "n" ? formatNumberString(cell.v, format.decimals, format.thousands === true) : plain;
    case "percent": {
      if (cell.t !== "n") return plain;
      if (significantDigits(cell.v) > MAX_SAFE_DIGITS) return plain;
      const shifted = (Number(cell.v) * 100).toFixed(Math.max(0, Math.floor(format.decimals)));
      return `${shifted}%`;
    }
    case "currency": {
      if (cell.t !== "n") return plain;
      if (significantDigits(cell.v) > MAX_SAFE_DIGITS) return plain;
      try {
        return new Intl.NumberFormat("en-US", {
          style: "currency",
          currency: format.code,
          minimumFractionDigits: format.decimals,
          maximumFractionDigits: format.decimals,
        }).format(Number(cell.v));
      } catch {
        return plain;
      }
    }
    case "date": {
      if (cell.t !== "d" && cell.t !== "ts") return plain;
      return formatDatePattern(cell.v, format.pattern) ?? plain;
    }
  }
}

/** Number formats the column menu offers, in menu order. */
export const FORMAT_CHOICES: readonly { label: string; format: ColumnFormat; types: readonly string[] }[] = [
  { label: "General", format: { kind: "general" }, types: ["n", "s", "b", "d", "ts"] },
  { label: "Number (1,234)", format: { kind: "number", decimals: 0, thousands: true }, types: ["n"] },
  { label: "Number (1,234.56)", format: { kind: "number", decimals: 2, thousands: true }, types: ["n"] },
  { label: "Percent (12.3%)", format: { kind: "percent", decimals: 1 }, types: ["n"] },
  { label: "US dollar ($1,234.56)", format: { kind: "currency", code: "USD", decimals: 2 }, types: ["n"] },
  { label: "Date (2026-12-22)", format: { kind: "date", pattern: "YYYY-MM-DD" }, types: ["d", "ts"] },
  { label: "Date (22/12/2026)", format: { kind: "date", pattern: "DD/MM/YYYY" }, types: ["d", "ts"] },
  { label: "Date (Dec 22, 2026)", format: { kind: "date", pattern: "MMM D, YYYY" }, types: ["d", "ts"] },
  { label: "Plain text", format: { kind: "text" }, types: ["n", "s", "b", "d", "ts"] },
];

