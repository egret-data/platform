import { resolveFontFamily } from "@/components/chart/echarts/palette";

/** Inter's digits at one width each, and nothing else (assets/fonts/inter/inter.css). */
const TABULAR_INTER = '"Inter Tabular Digits"';

/**
 * The font the grid paints and measures in: the app's own (`--font-sans`, resolved as the charts do, since a canvas cannot
 * read a CSS variable). While that is Inter, its digits come from the face that lines them up in a column; every other
 * character, and every digit when that face is missing, comes from the app's stack.
 */
export function gridFontFamily(): string {
  const app = resolveFontFamily();
  return /^\s*(["']?)Inter\1\s*(,|$)/i.test(app) ? `${TABULAR_INTER}, ${app}` : app;
}
