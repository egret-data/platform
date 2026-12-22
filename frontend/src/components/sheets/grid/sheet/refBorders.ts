import { REF_PALETTE, type EditorRef } from "../../formula/refColors";

/** The shape Glide's `highlightRegions` takes. */
export interface RefRegion {
  color: string;
  range: { x: number; y: number; width: number; height: number };
  style: "solid-outline";
}

function colNumber(letters: string): number {
  let n = 0;
  for (const ch of letters.toUpperCase()) n = n * 26 + (ch.charCodeAt(0) - 64);
  return n - 1;
}

interface Box {
  c0: number;
  r0: number;
  c1: number;
  r1: number;
}

function parse(text: string, rows: number, cols: number): Box | null {
  const plain = text.replace(/\$/g, "");
  const parts = plain.split(":");
  const point = (p: string): { c?: number; r?: number } | null => {
    const cell = /^([A-Za-z]{1,3})(\d+)$/.exec(p);
    if (cell !== null) return { c: colNumber(cell[1]!), r: Number(cell[2]) - 1 };
    if (/^[A-Za-z]{1,3}$/.test(p)) return { c: colNumber(p) };
    if (/^\d+$/.test(p)) return { r: Number(p) - 1 };
    return null;
  };
  const a = point(parts[0]!);
  const b = parts.length > 1 ? point(parts[1]!) : a;
  if (a === null || b === null) return null;
  const cs = [a.c, b.c].filter((v): v is number => v !== undefined);
  const rs = [a.r, b.r].filter((v): v is number => v !== undefined);
  const box: Box = {
    c0: cs.length ? Math.min(...cs) : 0,
    c1: cs.length ? Math.max(...cs) : cols - 1,
    r0: rs.length ? Math.min(...rs) : 0,
    r1: rs.length ? Math.max(...rs) : rows - 1,
  };
  return box.c1 >= cols || box.r1 >= rows || box.c0 < 0 || box.r0 < 0 ? null : box;
}

/** One coloured border per distinct reference to a cell or range of this tab; the same target shares one region. */
export function refRegions(refs: readonly EditorRef[], opts: { tab: string; dark: boolean; rows: number; cols: number }): RefRegion[] {
  const out: RefRegion[] = [];
  const seen = new Set<string>();
  for (const ref of refs) {
    if (ref.kind === "structured") continue;
    if (ref.sheet !== null && ref.sheet.toLowerCase() !== opts.tab.toLowerCase()) continue;
    const box = parse(ref.text.includes("!") ? ref.text.slice(ref.text.lastIndexOf("!") + 1) : ref.text, opts.rows, opts.cols);
    if (box === null) continue;
    const id = `${box.c0}:${box.r0}:${box.c1}:${box.r1}`;
    if (seen.has(id)) continue;
    seen.add(id);
    const palette = REF_PALETTE[ref.color % REF_PALETTE.length]!;
    out.push({ color: opts.dark ? palette.dark : palette.light, range: { x: box.c0, y: box.r0, width: box.c1 - box.c0 + 1, height: box.r1 - box.r0 + 1 }, style: "solid-outline" });
  }
  return out;
}
