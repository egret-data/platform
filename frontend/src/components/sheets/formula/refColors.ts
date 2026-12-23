import { tokenize } from "./tokenize";

/**
 * Eight reference colours, the order Google Sheets uses (blue, red, green, purple, orange, teal, pink, brown).
 * Hex, not tokens: the grid draws them on a canvas, where a CSS variable cannot reach. Dark values are the same
 * hues lifted for contrast on the dark grid.
 */
export const REF_PALETTE: readonly { light: string; dark: string }[] = [
  { light: "#1a73e8", dark: "#8ab4f8" },
  { light: "#d93025", dark: "#f28b82" },
  { light: "#188038", dark: "#81c995" },
  { light: "#9334e6", dark: "#c58af9" },
  { light: "#e8710a", dark: "#fcad70" },
  { light: "#129eaf", dark: "#78d9ec" },
  { light: "#d01884", dark: "#ff8bcb" },
  { light: "#795548", dark: "#bcaaa4" },
];

export interface EditorRef {
  text: string;
  start: number;
  end: number;
  /** Index into `REF_PALETTE`. */
  color: number;
  /** Cell / range / column / row ref on the grid, or a structured ref to a column. */
  kind: "cell" | "range" | "column" | "row" | "structured";
  sheet: string | null;
  tab: string | null;
  column: string | null;
}

const key = (text: string) => text.replace(/\$/g, "").toUpperCase();

/** Refs in formula order. The same target (ignoring `$`) shares a colour; new targets take the next of eight, wrapping. */
export function colorRefs(formula: string): EditorRef[] {
  const colors = new Map<string, number>();
  const out: EditorRef[] = [];
  for (const t of tokenize(formula)) {
    if (t.kind !== "ref" || t.ref === undefined) continue;
    const k = key(t.text);
    let color = colors.get(k);
    if (color === undefined) {
      color = colors.size % REF_PALETTE.length;
      colors.set(k, color);
    }
    out.push({ text: t.text, start: t.start, end: t.end, color, kind: t.ref.kind, sheet: t.ref.sheet, tab: t.ref.tab, column: t.ref.column });
  }
  return out;
}
