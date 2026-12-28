import { ApiError } from "@/api/client";
import type { CellRange } from "@/api/generated/model";
import { isUnanswered } from "../extract/extractErrors";
import { LayoutMoved } from "../grid/sheet/sheetOpsErrors";
import { objectChangeText } from "../objects/useObjectChange";
import { parseRanges, refusalOf } from "./condModel";
import { rangesText } from "./condText";
import type { Banding } from "./condTypes";

type Colours = Required<Pick<Banding, "first" | "second">> & { header: string };

/** Ready-made colours: a header the rows stand out from, and rows light enough for dark text. */
export const BAND_PRESETS: readonly (Colours & { name: string })[] = [
  { name: "Grey", header: "#bdbdbd", first: "#ffffff", second: "#f3f3f3" },
  { name: "Blue", header: "#5b95f9", first: "#ffffff", second: "#e8f0fe" },
  { name: "Cyan", header: "#4dd0e1", first: "#ffffff", second: "#e0f7fa" },
  { name: "Green", header: "#63d297", first: "#ffffff", second: "#e7f9ef" },
  { name: "Yellow", header: "#f7cb4d", first: "#ffffff", second: "#fef8e3" },
  { name: "Orange", header: "#f46524", first: "#ffffff", second: "#ffe6dd" },
];

/** What the dialog holds, as typed. The header's colour is kept while the header is off. */
export interface BandDraft extends Colours {
  range: string;
  hasHeader: boolean;
}

export function newBandDraft(selected: CellRange | null): BandDraft {
  const { name: _name, ...colours } = BAND_PRESETS[0]!;
  return { range: selected === null ? "" : rangesText([selected]), hasHeader: true, ...colours };
}

export const bandDraftOf = ({ range, header, first, second }: Banding): BandDraft => ({ range: rangesText([range]), hasHeader: header != null, header: header ?? BAND_PRESETS[0]!.header, first, second });

/** The band that has a cell of `selected`; null when none has. */
export function bandAt(bands: readonly Banding[], selected: CellRange | null): Banding | null {
  if (selected === null) return null;
  return bands.find(({ range: r }) => r.r0 <= selected.r1 && r.r1 >= selected.r0 && r.c0 <= selected.c1 && r.c1 >= selected.c0) ?? null;
}

export function bandOf(d: BandDraft, id: string, sheet: { rows: number; cols: number }): { band: Banding } | { error: string } {
  const parsed = parseRanges(d.range, sheet);
  if ("error" in parsed) return parsed;
  if (parsed.ranges.length !== 1) return { error: "Type one range. Each range has colours of its own." };
  return { band: { id, range: parsed.ranges[0]!, ...(d.hasHeader ? { header: d.header } : {}), first: d.first, second: d.second } };
}

/** An id no band of the sheet has. */
export function newBandId(bands: readonly Banding[]): string {
  const used = new Set(bands.map(b => b.id));
  for (;;) {
    const id = `band_${Array.from(crypto.getRandomValues(new Uint8Array(4)), b => b.toString(16).padStart(2, "0")).join("")}`;
    if (!used.has(id)) return id;
  }
}

export interface BandRefusal {
  /** The sentence is about the cells typed, and stands beside them. */
  range: boolean;
  text: string;
}

/** Why the colours were not changed, in the server's words where it has some. */
export function bandRefusal(error: unknown, control: string | null): BandRefusal {
  if (!(error instanceof LayoutMoved) && isUnanswered(error)) return { range: false, text: "No answer came back, so the colours may already have changed. Look at the sheet before you try again." };
  if (error instanceof ApiError) {
    if (error.code === "object_overlap") return { range: true, text: objectChangeText(error, control) };
    const field = (error.body as { details?: { field?: unknown } | null } | undefined)?.details?.field;
    return { range: typeof field === "string" && field.includes(".band.range"), text: refusalOf(error, control).text };
  }
  return { range: false, text: objectChangeText(error, control) };
}
