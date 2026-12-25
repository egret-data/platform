/**
 * Exact decimal arithmetic on the strings a sheet cell carries (`{ t: "n", v: "0.1" }`). A number is a `bigint` scaled by a
 * power of ten, so `0.1 + 0.2` is `0.3` and a 20-digit value keeps every digit; nothing here goes through a double.
 */

const DECIMAL = /^([+-]?)(\d*)(?:\.(\d*))?(?:e([+-]?\d+))?$/i;

/** An exponent past this is not a number a cell can sensibly hold: it would make a `bigint` of thousands of digits. */
const MAX_EXPONENT = 400;

interface Scaled {
  /** The value times `10 ** scale`. */
  int: bigint;
  scale: number;
}

function parseDecimal(text: string): Scaled | null {
  const m = DECIMAL.exec(text.trim());
  if (m === null) return null;
  const [, sign = "", whole = "", frac = "", exp] = m;
  if (whole === "" && frac === "") return null;
  const exponent = exp === undefined ? 0 : Number(exp);
  if (!Number.isInteger(exponent) || Math.abs(exponent) > MAX_EXPONENT) return null;
  let int = BigInt(`${whole}${frac}` || "0");
  let scale = frac.length - exponent;
  if (scale < 0) {
    int *= 10n ** BigInt(-scale);
    scale = 0;
  }
  return { int: sign === "-" ? -int : int, scale };
}

function render(int: bigint, scale: number): string {
  const negative = int < 0n;
  const digits = (negative ? -int : int).toString().padStart(scale + 1, "0");
  const whole = digits.slice(0, digits.length - scale);
  const frac = digits.slice(digits.length - scale).replace(/0+$/, "");
  const text = frac === "" ? whole : `${whole}.${frac}`;
  return negative && /[1-9]/.test(text) ? `-${text}` : text;
}

/** A running exact total of decimal strings. */
export class DecimalSum {
  private int = 0n;
  private scale = 0;

  /** Adds a finite decimal; returns false, leaving the total as it was, for anything else (`NaN`, text, an absurd exponent). */
  add(text: string): boolean {
    const next = parseDecimal(text);
    if (next === null) return false;
    if (next.scale > this.scale) {
      this.int *= 10n ** BigInt(next.scale - this.scale);
      this.scale = next.scale;
    }
    this.int += next.int * 10n ** BigInt(this.scale - next.scale);
    return true;
  }

  toString(): string {
    return render(this.int, this.scale);
  }

  /** Mean over `count` values, rounded half away from zero to `places` decimals. */
  average(count: number, places = 2): string {
    if (count <= 0) return "0";
    const n = BigInt(count);
    const negative = this.int < 0n;
    const numerator = (negative ? -this.int : this.int) * 10n ** BigInt(places);
    const denominator = n * 10n ** BigInt(this.scale);
    let q = numerator / denominator;
    if ((numerator % denominator) * 2n >= denominator) q += 1n;
    return render(negative ? -q : q, places);
  }
}

export function averageDecimal(sum: DecimalSum, count: number, places = 2): string {
  return sum.average(count, places);
}

/** Groups the integer part by thousands and keeps every fraction digit, for a plain decimal string. */
export function formatDecimal(text: string): string {
  const m = /^(-?)(\d+)(\.\d+)?$/.exec(text);
  if (m === null) return text;
  const [, sign = "", whole = "", frac = ""] = m;
  return `${sign}${whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${frac}`;
}

/** Past this many integer digits a figure is written as a short mantissa and an exponent, so it cannot widen the status bar. */
const MAX_PLAIN_DIGITS = 30;

/** `formatDecimal`, but a number of more than 30 integer digits becomes `1.23457e+46` (six significant digits, truncated). */
export function formatDecimalCapped(text: string): string {
  const m = /^(-?)(\d+)(\.\d+)?$/.exec(text);
  if (m === null) return text;
  const [, sign = "", whole = ""] = m;
  const digits = whole.replace(/^0+(?=\d)/, "");
  if (digits.length <= MAX_PLAIN_DIGITS) return formatDecimal(text);
  const mantissa = digits.slice(0, 6).replace(/0+$/, "");
  const head = mantissa.length > 1 ? `${mantissa[0]}.${mantissa.slice(1)}` : mantissa;
  return `${sign}${head}e+${digits.length - 1}`;
}
