import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, test } from "vitest";

/**
 * The eight label tints are read as text on their own wash (FE-VISUAL-1,
 * FE-VISUAL-4): their ink has to keep 4.5:1 in both themes. The values are
 * read from `index.css` and converted from OKLCH to sRGB the way the focus
 * indicator test does it.
 */
const CSS = readFileSync(path.resolve(__dirname, "../index.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const COLORS = ["gray", "red", "orange", "yellow", "green", "teal", "blue", "purple"] as const;

function oklchToSrgb(L: number, C: number, hDeg: number): [number, number, number] {
  const h = (hDeg * Math.PI) / 180;
  const a = C * Math.cos(h);
  const b = C * Math.sin(h);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const linear = [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
  const clamp = (x: number) => Math.min(1, Math.max(0, x));
  const encode = (u: number) => (u <= 0.0031308 ? 12.92 * u : 1.055 * Math.pow(u, 1 / 2.4) - 0.055);
  return linear.map((u) => clamp(encode(clamp(u)))) as [number, number, number];
}

function luminance([r, g, b]: [number, number, number]): number {
  const lin = (c: number) => (c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4));
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function ratio(a: [number, number, number], b: [number, number, number]): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

function themeBlock(theme: "light" | "dark"): string {
  const selector = theme === "light" ? ":root" : "\\.dark";
  const match = CSS.match(new RegExp(`(?:^|\\n)${selector}\\s*\\{([\\s\\S]*?)\\n\\}`));
  return match?.[1] ?? "";
}

function token(block: string, name: string): [number, number, number] {
  const match = block.match(new RegExp(`--${name}:\\s*oklch\\(([^)]+)\\)`));
  expect(match, `--${name} is defined`).not.toBeNull();
  const [L, C, H] = (match![1] ?? "").trim().split(/\s+/).map(Number);
  return oklchToSrgb(L!, C!, H!);
}

describe("plan issue state colours", () => {
  for (const theme of ["light", "dark"] as const) {
    test(`open, closed and neutral solids are readable at 4.5:1 in ${theme}`, () => {
      const block = themeBlock(theme);
      for (const state of ["open", "closed", "neutral"]) {
        const bg = token(block, `issue-${state}`);
        const ink = token(block, `issue-${state}-foreground`);
        expect(ratio(bg, ink), `${theme} issue ${state}`).toBeGreaterThanOrEqual(4.5);
      }
    });
  }
});

describe("plan label colours", () => {
  for (const theme of ["light", "dark"] as const) {
    test(`each of the eight label pairs is readable at 4.5:1 in ${theme}`, () => {
      const block = themeBlock(theme);
      for (const color of COLORS) {
        const bg = token(block, `label-${color}`);
        const ink = token(block, `label-${color}-foreground`);
        expect(ratio(bg, ink), `${theme} label ${color}`).toBeGreaterThanOrEqual(4.5);
      }
    });
  }
});
