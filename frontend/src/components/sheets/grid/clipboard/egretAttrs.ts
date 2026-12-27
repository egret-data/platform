// Egret's own clipboard marks (spec §9 "Clipboard"): the copied table names where it came from, so a paste inside the
// same workbook can become a `copy`/`move` op with references shifted on the server. The marks are plain HTML any page
// can write, so they are only trusted for the workspace and workbook the paste lands in; anything else is pasted as
// values. A forged mark can at most copy cells of the same workbook the user can already read.
import type { CellRange } from "../sheet/types";

export interface EgretOrigin {
  ws: string;
  workbook: string;
  tab: string;
  /** A sheet tab (inputs and formulas) or a data tab (governed values, decision O2). */
  kind: "sheet" | "data";
  range: CellRange;
  /** What was typed in each copied cell (`=…` for formulas); sheet tabs only. */
  inputs?: string[][];
}

/** Where a paste lands. */
export interface PasteTarget {
  ws: string;
  workbook: string;
}

/** `internal`: a sheet-tab copy of this workbook (`copy`/`move` ops); `data_tab`: values of a data tab of this
 * workspace (`from_data_tab`); `foreign`: anything else, pasted as values. */
export type OriginTrust = "internal" | "data_tab" | "foreign";

function escapeAttr(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\r/g, "&#13;")
    .replace(/\n/g, "&#10;")
    .replace(/\t/g, "&#9;");
}

const ENTITIES: Record<string, string> = { amp: "&", quot: '"', lt: "<", gt: ">", apos: "'", nbsp: "\u00a0" };

function decodeAttr(value: string): string {
  return value.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (whole, body: string) => {
    if (body.startsWith("#x") || body.startsWith("#X")) return String.fromCodePoint(Number.parseInt(body.slice(2), 16));
    if (body.startsWith("#")) return String.fromCodePoint(Number.parseInt(body.slice(1), 10));
    return ENTITIES[body.toLowerCase()] ?? whole;
  });
}

/** The attributes to put on the copied `<table>`. */
export function originAttrs(origin: EgretOrigin): string {
  const { r0, c0, r1, c1 } = origin.range;
  const parts = [
    `data-egret-ws="${escapeAttr(origin.ws)}"`,
    `data-egret-workbook="${escapeAttr(origin.workbook)}"`,
    `data-egret-tab="${escapeAttr(origin.tab)}"`,
    `data-egret-kind="${origin.kind}"`,
    `data-egret-range="${r0},${c0},${r1},${c1}"`,
  ];
  if (origin.inputs !== undefined) parts.push(`data-egret-inputs="${escapeAttr(JSON.stringify(origin.inputs))}"`);
  return parts.join(" ");
}

/** Adds the origin to the first `<table` of an HTML flavour written by `serializeExcelHtml`. */
export function withOrigin(html: string, origin: EgretOrigin): string {
  const at = html.indexOf("<table");
  if (at < 0) return html;
  return `${html.slice(0, at + 6)} ${originAttrs(origin)}${html.slice(at + 6)}`;
}

function isRange(parts: number[]): boolean {
  return parts.length === 4 && parts.every(n => Number.isInteger(n) && n >= 0) && parts[0]! <= parts[2]! && parts[1]! <= parts[3]!;
}

function readInputs(raw: string | undefined, range: CellRange): string[][] | undefined {
  if (raw === undefined) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed) || parsed.length !== range.r1 - range.r0 + 1) return undefined;
    const width = range.c1 - range.c0 + 1;
    for (const row of parsed) {
      if (!Array.isArray(row) || row.length !== width || !row.every(v => typeof v === "string")) return undefined;
    }
    return parsed as string[][];
  } catch {
    return undefined;
  }
}

/** The origin written by `originAttrs` on the first table of `html`, or null when it is missing or malformed. */
export function readOrigin(html: string): EgretOrigin | null {
  const match = /<table\b([^>]*)>/i.exec(html);
  if (match === null) return null;
  const attrs: Record<string, string> = {};
  const re = /([\w:-]+)\s*=\s*("([^"]*)"|'([^']*)')/g;
  for (let m = re.exec(match[1]!); m !== null; m = re.exec(match[1]!)) {
    attrs[m[1]!.toLowerCase()] = decodeAttr(m[3] ?? m[4] ?? "");
  }
  const ws = attrs["data-egret-ws"];
  const workbook = attrs["data-egret-workbook"];
  const tab = attrs["data-egret-tab"];
  const kind = attrs["data-egret-kind"];
  const rangeRaw = attrs["data-egret-range"];
  if (ws === undefined || workbook === undefined || tab === undefined || rangeRaw === undefined) return null;
  if (kind !== "sheet" && kind !== "data") return null;
  const parts = rangeRaw.split(",").map(s => Number(s.trim()));
  if (!isRange(parts)) return null;
  const range = { r0: parts[0]!, c0: parts[1]!, r1: parts[2]!, c1: parts[3]! };
  const origin: EgretOrigin = { ws, workbook, tab, kind, range };
  const inputs = readInputs(attrs["data-egret-inputs"], range);
  if (inputs !== undefined) origin.inputs = inputs;
  return origin;
}

/** How far a paste may trust an origin: refs are shifted only inside one workbook, data-tab values only within one workspace. */
export function trustOrigin(origin: EgretOrigin | null, target: PasteTarget): OriginTrust {
  if (origin === null || origin.ws !== target.ws) return "foreign";
  if (origin.kind === "data") return "data_tab";
  return origin.workbook === target.workbook ? "internal" : "foreign";
}

/**
 * The last copy this page wrote. Chrome's Ctrl+Shift+V hands the page only the text flavour, so the text is matched
 * against what we wrote to recover the origin; a copy from anywhere else will not match. Only a mark of the text is kept:
 * its values may be ones the person can no longer see when the copy is long done.
 */
let lastCopy: { mark: string; origin: EgretOrigin } | null = null;

/** The length and a 53-bit hash (cyrb53). */
function markOf(text: string): string {
  let a = 0xdeadbeef;
  let b = 0x41c6ce57;
  for (let i = 0; i < text.length; i++) {
    const ch = text.charCodeAt(i);
    a = Math.imul(a ^ ch, 2654435761);
    b = Math.imul(b ^ ch, 1597334677);
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
  return `${text.length}.${(4294967296 * (2097151 & b) + (a >>> 0)).toString(36)}`;
}

export function rememberCopy(text: string, origin: EgretOrigin): void {
  lastCopy = { mark: markOf(text), origin };
}

export function recallCopy(text: string): EgretOrigin | null {
  return lastCopy !== null && lastCopy.mark === markOf(text) ? lastCopy.origin : null;
}

export function forgetCopy(): void {
  lastCopy = null;
}

/** Tests: everything this page keeps of the last copy. */
export function copyMemory(): unknown {
  return lastCopy;
}
