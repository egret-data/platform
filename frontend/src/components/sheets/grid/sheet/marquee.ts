// The dashed "marching ants" box around the last copied or cut range of a sheet tab. A cut box ends with its one
// paste (the paste was a `move`); a copy box stays for repeated pastes; Esc or typing into a cell clears either.
import type { CellRange } from "./types";

export type Marquee = { kind: "copy" | "cut"; tab: string; range: CellRange } | null;

export type MarqueeEvent =
  | { type: "copy" | "cut"; tab: string; range: CellRange }
  | { type: "pasted" }
  | { type: "escape" }
  | { type: "edited" };

export function reduceMarquee(marquee: Marquee, event: MarqueeEvent): Marquee {
  switch (event.type) {
    case "copy":
    case "cut":
      return { kind: event.type, tab: event.tab, range: { ...event.range } };
    case "pasted":
      return marquee?.kind === "cut" ? null : marquee;
    case "escape":
    case "edited":
      return null;
  }
}

/** The grid highlight for the marquee on `tab`, if it is there. */
export function marqueeRegion(
  marquee: Marquee,
  tab: string,
  color: string,
): { color: string; range: { x: number; y: number; width: number; height: number }; style: "dashed" } | undefined {
  if (marquee === null || marquee.tab !== tab) return undefined;
  const { r0, c0, r1, c1 } = marquee.range;
  return { color, range: { x: c0, y: r0, width: c1 - c0 + 1, height: r1 - r0 + 1 }, style: "dashed" };
}
