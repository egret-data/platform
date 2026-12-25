/** The 10 x 6 colour palette: a grey row, the bright hues, then four tints of each hue from light to dark. */
const HUES = ["#ff0000", "#ff9900", "#ffff00", "#00ff00", "#00ffff", "#4a86e8", "#0000ff", "#9900ff", "#ff00ff", "#e6194b"];

function mix(hex: string, towards: number, amount: number): string {
  const channel = (i: number) => {
    const v = parseInt(hex.slice(1 + i * 2, 3 + i * 2), 16);
    return Math.round(v + (towards - v) * amount);
  };
  return `#${[0, 1, 2].map(i => channel(i).toString(16).padStart(2, "0")).join("")}`;
}

const GREYS = ["#000000", "#434343", "#666666", "#999999", "#b7b7b7", "#cccccc", "#d9d9d9", "#efefef", "#f3f3f3", "#ffffff"];

export const PALETTE: readonly string[] = [
  ...GREYS,
  ...HUES,
  ...HUES.map(h => mix(h, 255, 0.8)),
  ...HUES.map(h => mix(h, 255, 0.4)),
  ...HUES.map(h => mix(h, 0, 0.25)),
  ...HUES.map(h => mix(h, 0, 0.5)),
];

export const COLUMNS = 10;

/** A colour the server accepts: `#rrggbb`, in either case. */
export const isHexColor = (value: string): boolean => /^#[0-9a-fA-F]{6}$/.test(value);
