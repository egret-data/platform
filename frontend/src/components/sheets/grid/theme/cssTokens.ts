import type { SheetTokens } from "./sheetTheme";

type Rgba = [number, number, number, number];

let probe: CanvasRenderingContext2D | null | undefined;

/** Any CSS colour the browser understands (oklch included) as sRGB bytes plus alpha, read back through a 1px canvas. */
function resolve(css: string): Rgba | null {
  if (probe === undefined) {
    probe = typeof document === "undefined" ? null : document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  }
  if (probe === null || probe === undefined || css.trim() === "") return null;
  probe.clearRect(0, 0, 1, 1);
  probe.fillStyle = "#000";
  probe.fillStyle = css;
  probe.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = probe.getImageData(0, 0, 1, 1).data;
  return a === undefined || a === 0 ? null : [r!, g!, b!, a / 255];
}

/** `fg` laid over the opaque `bg`; a translucent border or muted token becomes the colour that is actually seen. */
export function compositeOver(fg: Rgba, bg: Rgba): string {
  const [fr, fgreen, fb, fa] = fg;
  const mix = (f: number, b: number) => Math.round(f * fa + b * (1 - fa));
  const hex = (n: number) => n.toString(16).padStart(2, "0");
  return `#${hex(mix(fr, bg[0]))}${hex(mix(fgreen, bg[1]))}${hex(mix(fb, bg[2]))}`;
}

function token(style: CSSStyleDeclaration, name: string, over: Rgba): string | null {
  const color = resolve(style.getPropertyValue(name));
  return color === null ? null : compositeOver(color, over);
}

/** The app's own colours for the grid, so it follows the active theme; null when the page has none (a test, no canvas). */
export function readSheetTokens(): SheetTokens | null {
  if (typeof document === "undefined") return null;
  const style = getComputedStyle(document.documentElement);
  const page = resolve(style.getPropertyValue("--background"));
  if (page === null) return null;
  const base: Rgba = [page[0], page[1], page[2], 1];
  const border = token(style, "--border", base);
  const header = token(style, "--muted", base);
  const ink = token(style, "--foreground", base);
  const inkMuted = token(style, "--muted-foreground", base);
  if (border === null || header === null || ink === null || inkMuted === null) return null;
  return { border, header, cell: compositeOver(base, [255, 255, 255, 1]), ink, inkMuted };
}
