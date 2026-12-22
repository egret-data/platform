/**
 * Adapted from Univer (https://github.com/dream-num/univer):
 * - packages/sheets-ui/src/services/clipboard/html-to-usm/converter.ts
 * - packages/sheets-ui/src/services/clipboard/usm-to-html/convertor.ts
 * - packages/ui/src/utils/html.ts
 *
 * Copyright 2023-present DreamNum Co., Ltd.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
import {
  ClipboardError,
  assertClipboardSize,
  defaultDisplayCell,
  gridCellCount,
  isErrorLiteral,
  isIsoDate,
  isIsoTimestamp,
  isPlainNumber,
  parseTsv,
  resolveClipboardBudget,
  serializeTsvUnchecked,
  type ClipboardBudget,
  type ClipboardCell,
  type ClipboardGrid,
  type ClipboardOptions,
} from "./tsv.js";
import type { Cell } from "../source/CellSource.js";

type Attrs = Record<string, string>;
type Declarations = Record<string, string>;

interface HtmlNode {
  kind: "text" | "element";
  text?: string;
  tag?: string;
  attrs?: Attrs;
  children: HtmlNode[];
}

const VOID_TAGS = new Set([
  "area",
  "base",
  "br",
  "col",
  "embed",
  "hr",
  "img",
  "input",
  "link",
  "meta",
  "param",
  "source",
  "track",
  "wbr",
]);

const NAMED_ENTITIES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00a0",
};

const MAX_HTML_DEPTH = 256;
const MAX_HTML_TOKENS = 500_000;

function malformed(message: string): never {
  throw new ClipboardError("malformed_html", message);
}

function decodeHtmlEntities(input: string): string {
  return input.replace(/&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z][a-zA-Z0-9]+);/g, (match, body: string) => {
    if (body.startsWith("#")) {
      const hex = body[1]?.toLowerCase() === "x";
      const code = Number.parseInt(hex ? body.slice(2) : body.slice(1), hex ? 16 : 10);
      if (Number.isFinite(code) && code >= 0 && code <= 0x10ffff) {
        try {
          return String.fromCodePoint(code);
        } catch {
          return match;
        }
      }
      return match;
    }
    return NAMED_ENTITIES[body.toLowerCase()] ?? match;
  });
}

function parseOpenTag(
  html: string,
  start: number
): { tag: string; attrs: Attrs; selfClosing: boolean; end: number } {
  let i = start + 1;
  let tag = "";
  while (i < html.length && /[a-zA-Z0-9:_-]/.test(html[i] ?? "")) {
    tag += html[i];
    i++;
  }
  if (tag === "") malformed("invalid tag name");
  const attrs: Attrs = {};
  let selfClosing = false;

  while (i < html.length) {
    while (i < html.length && /\s/.test(html[i] ?? "")) i++;
    if (i >= html.length) malformed("unterminated tag");
    const char = html[i];
    if (char === ">") {
      return { tag: tag.toLowerCase(), attrs, selfClosing, end: i + 1 };
    }
    if (char === "/" && html[i + 1] === ">") {
      selfClosing = true;
      return { tag: tag.toLowerCase(), attrs, selfClosing, end: i + 2 };
    }
    if (char === "/") {
      i++;
      continue;
    }
    let name = "";
    while (i < html.length && !/[\s=/>]/.test(html[i] ?? "")) {
      name += html[i];
      i++;
    }
    if (name === "") malformed("invalid attribute name");
    while (i < html.length && /\s/.test(html[i] ?? "")) i++;
    let value = "";
    if (html[i] === "=") {
      i++;
      while (i < html.length && /\s/.test(html[i] ?? "")) i++;
      const quote = html[i];
      if (quote === '"' || quote === "'") {
        i++;
        const endQuote = html.indexOf(quote, i);
        if (endQuote < 0) malformed("unterminated attribute quote");
        value = decodeHtmlEntities(html.slice(i, endQuote));
        i = endQuote + 1;
      } else {
        while (i < html.length && !/[\s>]/.test(html[i] ?? "")) {
          value += html[i];
          i++;
        }
        value = decodeHtmlEntities(value);
      }
    }
    attrs[name.toLowerCase()] = value;
  }
  malformed("unterminated tag");
}

function findTagEnd(html: string, start: number): number {
  for (let i = start; i < html.length; i++) {
    if (html[i] === ">") return i;
  }
  malformed("unterminated tag");
}

function parseHtmlTree(html: string, styleParts: string[]): HtmlNode {
  const root: HtmlNode = { kind: "element", tag: "#root", attrs: {}, children: [] };
  const stack: HtmlNode[] = [root];
  let i = 0;
  let tokenCount = 0;
  const bumpToken = (): void => {
    tokenCount += 1;
    if (tokenCount > MAX_HTML_TOKENS) {
      throw new ClipboardError("too_large", `HTML has more than ${MAX_HTML_TOKENS} tokens`);
    }
  };

  const appendText = (raw: string): void => {
    if (raw === "") return;
    bumpToken();
    const parent = stack[stack.length - 1];
    const decoded = decodeHtmlEntities(raw);
    const last = parent.children[parent.children.length - 1];
    if (last?.kind === "text") {
      last.text = (last.text ?? "") + decoded;
    } else {
      parent.children.push({ kind: "text", text: decoded, children: [] });
    }
  };

  while (i < html.length) {
    const lt = html.indexOf("<", i);
    if (lt < 0) {
      appendText(html.slice(i));
      break;
    }
    if (lt > i) appendText(html.slice(i, lt));

    if (html.startsWith("<!--", lt)) {
      bumpToken();
      const end = html.indexOf("-->", lt + 4);
      if (end < 0) malformed("unterminated comment");
      i = end + 3;
      continue;
    }
    if (html.startsWith("<![CDATA[", lt)) {
      bumpToken();
      const end = html.indexOf("]]>", lt + 9);
      if (end < 0) malformed("unterminated CDATA");
      i = end + 3;
      continue;
    }
    if (html.startsWith("<!", lt) || html.startsWith("<?", lt)) {
      bumpToken();
      i = findTagEnd(html, lt + 2) + 1;
      continue;
    }
    if (html[lt + 1] === "/") {
      bumpToken();
      const end = findTagEnd(html, lt + 2);
      const name = html.slice(lt + 2, end).trim().toLowerCase();
      if (stack.length > 1 && stack[stack.length - 1].tag === name) {
        stack.pop();
      }
      i = end + 1;
      continue;
    }
    if (!/[a-zA-Z]/.test(html[lt + 1] ?? "")) {
      appendText("<");
      i = lt + 1;
      continue;
    }

    const open = parseOpenTag(html, lt);
    bumpToken();
    if (open.tag === "script" || open.tag === "style") {
      if (!open.selfClosing) {
        const closingRe = new RegExp(`</${open.tag}\\s*>`, "i");
        const closing = closingRe.exec(html.slice(open.end));
        if (closing === null) {
          i = html.length;
        } else {
          if (open.tag === "style") {
            styleParts.push(html.slice(open.end, open.end + closing.index));
          }
          i = open.end + closing.index + closing[0].length;
        }
      } else {
        i = open.end;
      }
      continue;
    }
    const node: HtmlNode = {
      kind: "element",
      tag: open.tag,
      attrs: open.attrs,
      children: [],
    };
    stack[stack.length - 1].children.push(node);
    if (!open.selfClosing && !VOID_TAGS.has(open.tag)) {
      if (stack.length >= MAX_HTML_DEPTH) malformed("HTML nesting is too deep");
      stack.push(node);
    }
    i = open.end;
  }

  if (stack.some(node => node.tag === "table")) {
    malformed("unclosed table");
  }
  return root;
}

function splitCssDeclarations(text: string): string[] {
  const parts: string[] = [];
  let current = "";
  let quote: string | null = null;
  let depth = 0;
  for (let i = 0; i < text.length; i++) {
    const char = text[i];
    if (quote !== null) {
      current += char;
      if (char === "\\" && i + 1 < text.length) {
        current += text[i + 1];
        i++;
      } else if (char === quote) {
        quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      current += char;
      continue;
    }
    if (char === "(") {
      depth++;
    } else if (char === ")") {
      depth = Math.max(0, depth - 1);
    }
    if (char === ";" && depth === 0) {
      parts.push(current);
      current = "";
    } else {
      current += char;
    }
  }
  if (current.trim() !== "") parts.push(current);
  return parts;
}

function parseCssDeclarations(cssText: string): Declarations {
  const result: Declarations = {};
  for (const part of splitCssDeclarations(cssText)) {
    const colon = part.indexOf(":");
    if (colon < 0) continue;
    const name = part.slice(0, colon).trim().toLowerCase();
    if (name === "") continue;
    const value = part
      .slice(colon + 1)
      .trim()
      .replace(/\s*!important\s*$/i, "")
      .trim();
    result[name] = value;
  }
  return result;
}

function parseCssRules(styleParts: readonly string[]): Map<string, Declarations> {
  const rules = new Map<string, Declarations>();
  const cssText = styleParts.join("\n").replace(/<!--/g, "").replace(/-->/g, "").replace(/\/\*[\s\S]*?\*\//g, "");
  const blockRe = /([^{}]+)\{([^{}]*)\}/g;
  let match: RegExpExecArray | null;
  while ((match = blockRe.exec(cssText)) !== null) {
    const selectors = (match[1] ?? "")
      .split(",")
      .map(selector => selector.trim())
      .filter(selector => selector !== "");
    const declarations = parseCssDeclarations(match[2] ?? "");
    for (const selector of selectors) {
      const existing = rules.get(selector);
      if (existing === undefined) {
        rules.set(selector, declarations);
      } else {
        Object.assign(existing, declarations);
      }
    }
  }
  return rules;
}

function resolveDeclarations(
  node: HtmlNode,
  css: Map<string, Declarations>,
  includeTagSelector: boolean
): Declarations {
  const attrs = node.attrs ?? {};
  const result: Declarations = {};
  const tag = node.tag;
  if (includeTagSelector && tag !== undefined) {
    const tagRules = css.get(tag);
    if (tagRules !== undefined) Object.assign(result, tagRules);
  }
  const classAttr = attrs["class"] ?? attrs["className"];
  if (classAttr !== undefined) {
    for (const cls of classAttr.split(/\s+/).filter(Boolean)) {
      const classRules = css.get(`.${cls}`);
      if (classRules !== undefined) Object.assign(result, classRules);
    }
  }
  const styleAttr = attrs["style"];
  if (styleAttr !== undefined) Object.assign(result, parseCssDeclarations(styleAttr));
  return result;
}

function readFontWeightBold(decls: Declarations): boolean | null {
  const raw = decls["font-weight"];
  if (raw === undefined) return null;
  const value = raw.trim().toLowerCase();
  if (value === "bold" || value === "bolder") return true;
  if (value === "normal" || value === "lighter") return false;
  const numeric = Number.parseInt(value, 10);
  if (Number.isFinite(numeric)) return numeric >= 600;
  return null;
}

function decodeCssEscapes(value: string): string {
  return value.replace(
    /\\([0-9a-fA-F]{1,6})\s?|\\(.)/g,
    (_match: string, hex: string | undefined, literal: string | undefined): string => {
      if (hex !== undefined) {
        const code = Number.parseInt(hex, 16);
        if (Number.isFinite(code) && code > 0 && code <= 0x10ffff) {
          try {
            return String.fromCodePoint(code);
          } catch {
            return "";
          }
        }
        return "";
      }
      return literal ?? "";
    }
  );
}

function normalizeNumberFormat(raw: string): string | undefined {
  let value = raw.trim();
  if (
    value.length >= 2 &&
    ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'")))
  ) {
    value = value.slice(1, -1);
  }
  value = decodeCssEscapes(value).trim();
  if (value === "" || /^general$/i.test(value)) return undefined;
  if (/^percent$/i.test(value)) return "0%";
  if (/^short date$/i.test(value)) return "yyyy-mm-dd";
  return value;
}

function extractFormat(decls: Declarations, attrs: Attrs): string | undefined {
  const mso = decls["mso-number-format"];
  if (mso !== undefined) {
    const format = normalizeNumberFormat(mso);
    if (format !== undefined) return format;
  }
  const sheetsNumberFormat = attrs["data-sheets-numberformat"];
  if (sheetsNumberFormat !== undefined) {
    try {
      const parsed = JSON.parse(sheetsNumberFormat) as Record<string, unknown>;
      if (typeof parsed["2"] === "string") return normalizeNumberFormat(parsed["2"]);
    } catch {
      // ignore malformed Google metadata
    }
  }
  return undefined;
}

function isDateFormat(format: string | undefined): boolean {
  if (format === undefined || format === "@" || format.includes("%")) return false;
  const cleaned = format.replace(/"[^"]*"/g, "").replace(/'[^']*'/g, "");
  return /y/i.test(cleaned) && /[md]/i.test(cleaned);
}

function normalizeColor(raw: string): string | undefined {
  const value = raw
    .trim()
    .toLowerCase()
    .replace(/\s*!important\s*$/i, "")
    .trim();
  if (value === "" || value === "transparent" || value === "auto" || value === "none") return undefined;
  const rgb = /^rgba?\([^)]*\)/.exec(value);
  if (rgb !== null) return rgb[0].replace(/\s+/g, " ");
  for (const token of value.split(/\s+/)) {
    if (/^#[0-9a-f]{3,8}$/.test(token)) return token;
    if (/^[a-z]+$/.test(token) && !["repeat", "no-repeat", "scroll", "fixed", "url"].includes(token)) {
      return token;
    }
  }
  return undefined;
}

function extractFill(decls: Declarations): string | undefined {
  const raw = decls["background-color"] ?? decls["background"];
  return raw === undefined ? undefined : normalizeColor(raw);
}

function excelSerialToIsoDate(serial: number): string | undefined {
  if (!Number.isFinite(serial)) return undefined;
  const days = Math.floor(serial);
  if (days < 1) return undefined;
  if (days === 60) return "1900-02-29";
  if (days < 60) {
    const date = new Date(Date.UTC(1899, 11, 31) + days * 86_400_000);
    if (Number.isNaN(date.getTime())) return undefined;
    return date.toISOString().slice(0, 10);
  }
  const ms = (days - 25569) * 86_400_000;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return undefined;
  const iso = date.toISOString().slice(0, 10);
  return isIsoDate(iso) ? iso : undefined;
}

function isoDateToExcelSerial(value: string): number | undefined {
  if (value === "1900-02-29") return 60;
  if (!isIsoDate(value)) return undefined;
  const ms = Date.parse(`${value}T00:00:00Z`);
  if (!Number.isFinite(ms)) return undefined;
  if (value < "1900-03-01") {
    return Math.round((ms - Date.UTC(1899, 11, 31)) / 86_400_000);
  }
  return Math.round((ms - Date.UTC(1899, 11, 30)) / 86_400_000);
}

function parseDateDisplay(display: string, format: string | undefined): string | undefined {
  if (isIsoDate(display)) return display;
  if (!isDateFormat(format)) return undefined;
  if (display.trim() === "1900-02-29") return "1900-02-29";
  const match = /^(\d{4})\/(\d{1,2})\/(\d{1,2})$/.exec(display.trim());
  if (match === null) return undefined;
  const iso = `${match[1]}-${(match[2] ?? "").padStart(2, "0")}-${(match[3] ?? "").padStart(2, "0")}`;
  return isIsoDate(iso) ? iso : undefined;
}

function shiftDecimalLeft(value: string, places: number): string | undefined {
  const match = /^(-?)(\d+)(?:\.(\d+))?$/.exec(value);
  if (match === null) return undefined;
  const sign = match[1] ?? "";
  const whole = match[2] ?? "";
  const fraction = match[3] ?? "";
  let digits = whole + fraction;
  let point = whole.length - places;
  while (point < 0) {
    digits = `0${digits}`;
    point++;
  }
  const intPart = (digits.slice(0, point) || "0").replace(/^0+(?=\d)/, "");
  const fracPart = digits.slice(point).replace(/0+$/, "");
  const result = fracPart === "" ? intPart : `${intPart}.${fracPart}`;
  return sign === "-" ? `-${result}` : result;
}

function numericFromFormattedDisplay(display: string, format: string | undefined): string | undefined {
  if (format === undefined || format === "@") return undefined;
  const trimmed = display.trim();
  if (trimmed === "") return undefined;
  if (format.includes("%")) {
    if (!trimmed.endsWith("%")) return undefined;
    const cleaned = trimmed.slice(0, -1).replace(/,/g, "").replace(/[^\d+\-.eE]/g, "");
    if (!/^-?(?:\d+)(?:\.\d+)?$/.test(cleaned)) return undefined;
    return shiftDecimalLeft(cleaned, 2);
  }
  if (!/[0#?]/.test(format)) return undefined;
  const cleaned = trimmed.replace(/,/g, "").replace(/[^\d+\-.eE]/g, "");
  if (!/^-?(?:\d+)(?:\.\d+)?(?:[eE][+-]?\d+)?$/.test(cleaned)) return undefined;
  return cleaned;
}

function parseSheetsValue(raw: string | undefined): { type: number; value: number | string | boolean | undefined } | undefined {
  if (raw === undefined || raw.trim() === "") return undefined;
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const type = parsed["1"];
    if (typeof type !== "number") return undefined;
    if (type === 2) {
      const value = parsed["2"];
      return { type, value: typeof value === "string" ? value : String(value ?? "") };
    }
    if (type === 3) {
      const value = parsed["3"];
      if (typeof value === "number" || typeof value === "string") return { type, value };
      return undefined;
    }
    if (type === 4) {
      const value = parsed["4"];
      return { type, value: value === 1 || value === true };
    }
    return { type, value: undefined };
  } catch {
    return undefined;
  }
}

function normalizeFormula(raw: string | undefined): string | undefined {
  if (raw === undefined) return undefined;
  let formula = raw.trim();
  if (formula === "") return undefined;
  if (!formula.startsWith("=")) formula = `=${formula}`;
  return formula;
}

// Google Sheets' data-sheets-formula is R1C1 relative to the paste anchor. This
// parser has no anchor, so R1C1 formulas are dropped and the cached value is
// kept rather than exposing a formula with wrong references.
function stripQuotedFormulaText(formula: string): string {
  let result = "";
  let quote: string | null = null;
  for (let i = 0; i < formula.length; i++) {
    const char = formula[i];
    if (quote !== null) {
      if (char === quote) {
        if (formula[i + 1] === quote) {
          i++;
        } else {
          quote = null;
        }
      }
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    result += char;
  }
  return result;
}

function isR1C1Formula(formula: string): boolean {
  return /\bR(?:\[-?\d+\]|\d+)?C(?:\[-?\d+\]|\d+)?/i.test(stripQuotedFormulaText(formula));
}

function parseValueWithoutEgret(attrs: Attrs, display: string, format: string | undefined): Cell {
  const sheets = parseSheetsValue(attrs["data-sheets-value"]);
  if (sheets !== undefined) {
    if (sheets.type === 2) {
      const value = typeof sheets.value === "string" ? sheets.value : display;
      return { t: "s", v: value };
    }
    if (sheets.type === 3) {
      const raw = typeof sheets.value === "number" ? String(sheets.value) : String(sheets.value ?? "");
      if (isDateFormat(format)) {
        const iso = excelSerialToIsoDate(Number(raw));
        if (iso !== undefined) return { t: "d", v: iso };
      }
      return { t: "n", v: raw };
    }
    if (sheets.type === 4) {
      return { t: "b", v: sheets.value === true };
    }
  }

  const xBool = attrs["x:bool"];
  if (xBool !== undefined) {
    const normalized = xBool.trim().toLowerCase();
    return { t: "b", v: normalized === "1" || normalized === "true" };
  }
  const xErr = attrs["x:err"];
  if (xErr !== undefined) return { t: "e", v: xErr.trim() !== "" ? xErr.trim() : display };

  const xStr = attrs["x:str"];
  if (xStr !== undefined) return { t: "s", v: xStr };

  const xNum = attrs["x:num"];
  if (xNum !== undefined) {
    const raw = xNum.trim();
    if (isDateFormat(format)) {
      const iso = excelSerialToIsoDate(Number(raw));
      if (iso !== undefined) return { t: "d", v: iso };
    }
    return { t: "n", v: raw };
  }

  if (format === "@") return { t: "s", v: display };
  if (display === "") return { t: "null" };
  if (isDateFormat(format)) {
    const iso = parseDateDisplay(display, format);
    if (iso !== undefined) return { t: "d", v: iso };
    if (isPlainNumber(display)) {
      const fromSerial = excelSerialToIsoDate(Number(display));
      if (fromSerial !== undefined) return { t: "d", v: fromSerial };
    }
  }
  if (isIsoDate(display)) return { t: "d", v: display };
  if (isIsoTimestamp(display)) return { t: "ts", v: display };
  if (isErrorLiteral(display)) return { t: "e", v: display };
  const formatted = numericFromFormattedDisplay(display, format);
  if (formatted !== undefined) return { t: "n", v: formatted };
  if (isPlainNumber(display)) return { t: "n", v: display };
  return { t: "s", v: display };
}

function parseValueFromEgret(type: string, raw: string, attrs: Attrs, display: string, format: string | undefined): Cell {
  switch (type) {
    case "n":
      return { t: "n", v: raw };
    case "s":
      return { t: "s", v: raw };
    case "b":
      return { t: "b", v: raw.toLowerCase() === "true" };
    case "d":
      return { t: "d", v: raw };
    case "ts":
      return { t: "ts", v: raw };
    case "e":
      return { t: "e", v: raw };
    case "null":
      return { t: "null" };
    default:
      return parseValueWithoutEgret(attrs, display, format);
  }
}

function normalizeHtmlText(raw: string): string {
  return raw.replace(/^[\t\r\n ]+/, "").replace(/[\t\r\n ]+$/, "");
}

function collectHtmlText(
  node: HtmlNode,
  css: Map<string, Declarations>,
  inheritedBold: boolean,
  state: { boldSeen: boolean }
): string {
  if (node.kind === "text") {
    if (inheritedBold && (node.text ?? "") !== "") state.boldSeen = true;
    return node.text ?? "";
  }
  if (node.tag === "br") return "\n";
  if (node.tag === "script" || node.tag === "style") return "";
  let bold = inheritedBold;
  if (node.tag === "b" || node.tag === "strong") bold = true;
  const decls = resolveDeclarations(node, css, true);
  const weight = readFontWeightBold(decls);
  if (weight !== null) bold = weight;
  let text = "";
  for (const child of node.children) {
    text += collectHtmlText(child, css, bold, state);
  }
  return text;
}

function parseCellNode(node: HtmlNode, css: Map<string, Declarations>): ClipboardCell {
  const attrs = node.attrs ?? {};
  const decls = resolveDeclarations(node, css, true);
  const baseBold = readFontWeightBold(decls) === true;
  const boldState = { boldSeen: false };
  const rawText = collectHtmlText(node, css, baseBold, boldState);
  const textDisplay = normalizeHtmlText(rawText);
  const egretDisplay = attrs["data-egret-display"];
  const display = egretDisplay !== undefined ? egretDisplay : textDisplay;

  const extractedFormat = extractFormat(decls, attrs);
  const egretFormat = attrs["data-egret-format"];
  const format = egretFormat !== undefined ? (egretFormat === "" ? undefined : egretFormat) : extractedFormat;
  const excelFormula = normalizeFormula(attrs["x:fmla"]);
  const googleFormula = normalizeFormula(attrs["data-sheets-formula"]);
  const formula =
    excelFormula ?? (googleFormula !== undefined && !isR1C1Formula(googleFormula) ? googleFormula : undefined);
  const fill = extractFill(decls);
  const egretType = attrs["data-egret-type"];
  const value =
    egretType !== undefined
      ? parseValueFromEgret(egretType, attrs["data-egret-value"] ?? "", attrs, display, format)
      : parseValueWithoutEgret(attrs, display, format);

  const cell: ClipboardCell = { value, display };
  if (format !== undefined) cell.format = format;
  if (formula !== undefined) cell.formula = formula;
  if (baseBold || boldState.boldSeen) cell.bold = true;
  if (fill !== undefined) cell.fill = fill;
  return cell;
}

function collectElements(node: HtmlNode, tagName: string): HtmlNode[] {
  const result: HtmlNode[] = [];
  for (const child of node.children) {
    if (child.kind !== "element") continue;
    if (child.tag === tagName) {
      result.push(child);
    } else {
      result.push(...collectElements(child, tagName));
    }
  }
  return result;
}

function collectRowCells(tr: HtmlNode): HtmlNode[] {
  const cells: HtmlNode[] = [];
  for (const child of tr.children) {
    if (child.kind !== "element") continue;
    if (child.tag === "td" || child.tag === "th") {
      cells.push(child);
    } else if (child.tag !== "table" && child.tag !== "tr") {
      cells.push(...collectRowCells(child));
    }
  }
  return cells;
}

function positiveSpanAttr(node: HtmlNode, name: string): number {
  const raw = node.attrs?.[name];
  if (raw === undefined) return 1;
  const value = Number.parseInt(raw, 10);
  return Number.isFinite(value) && value > 1 ? Math.min(value, 1000) : 1;
}

function emptyClipboardCell(): ClipboardCell {
  return { value: { t: "null" }, display: "" };
}

function parseTableRows(table: HtmlNode, css: Map<string, Declarations>, budget: ClipboardBudget): ClipboardCell[][] {
  const rows: ClipboardCell[][] = [];
  const occupied = new Map<number, Set<number>>();
  const trs = collectElements(table, "tr");
  const totalRows = trs.length;
  let rowIndex = 0;

  const countCells = (amount: number): void => {
    budget.consume(amount);
  };

  for (const tr of trs) {
    const cellNodes = collectRowCells(tr);
    const occupiedCols = occupied.get(rowIndex);
    if (cellNodes.length === 0 && (occupiedCols === undefined || occupiedCols.size === 0)) {
      rowIndex++;
      continue;
    }
    const cellsByCol = new Map<number, ClipboardCell>();
    let col = 0;
    for (const node of cellNodes) {
      while (occupiedCols?.has(col) === true || cellsByCol.has(col)) col++;
      const colSpan = positiveSpanAttr(node, "colspan");
      const rowSpan = positiveSpanAttr(node, "rowspan");
      let newRowCells = 0;
      for (let offset = 0; offset < colSpan; offset++) {
        if (occupiedCols?.has(col + offset) !== true) newRowCells++;
      }
      countCells(newRowCells);
      const cell = parseCellNode(node, css);
      cellsByCol.set(col, cell);
      for (let offset = 1; offset < colSpan; offset++) {
        cellsByCol.set(col + offset, emptyClipboardCell());
      }
      if (rowSpan > 1) {
        const maxOffset = Math.min(rowSpan, totalRows - rowIndex);
        for (let rOffset = 1; rOffset < maxOffset; rOffset++) {
          const targetRow = rowIndex + rOffset;
          let occupiedSet = occupied.get(targetRow);
          if (occupiedSet === undefined) {
            occupiedSet = new Set<number>();
            occupied.set(targetRow, occupiedSet);
          }
          for (let cOffset = 0; cOffset < colSpan; cOffset++) {
            const targetCol = col + cOffset;
            if (!occupiedSet.has(targetCol)) {
              countCells(1);
              occupiedSet.add(targetCol);
            }
          }
        }
      }
      col += colSpan;
    }
    let maxCol = -1;
    for (const c of cellsByCol.keys()) if (c > maxCol) maxCol = c;
    if (occupiedCols !== undefined) for (const c of occupiedCols) if (c > maxCol) maxCol = c;
    if (maxCol < 0) {
      rowIndex++;
      continue;
    }
    let countedCols = 0;
    for (let c = 0; c <= maxCol; c++) {
      if (cellsByCol.has(c) || occupiedCols?.has(c) === true) countedCols++;
    }
    countCells(maxCol + 1 - countedCols);
    const row: ClipboardCell[] = [];
    for (let c = 0; c <= maxCol; c++) row.push(cellsByCol.get(c) ?? emptyClipboardCell());
    rows.push(row);
    rowIndex++;
  }
  return rows;
}

export function parseExcelHtml(html: string, options?: ClipboardOptions): ClipboardGrid {
  assertClipboardSize(html, options);
  const styleParts: string[] = [];
  const root = parseHtmlTree(html, styleParts);
  const tables = collectElements(root, "table");
  if (tables.length === 0) malformed("no table found");
  const css = parseCssRules(styleParts);
  const budget = resolveClipboardBudget(options);
  const rows: ClipboardCell[][] = [];
  let tableCells = 0;
  for (const table of tables) {
    const tableRows = parseTableRows(table, css, budget);
    for (const row of tableRows) tableCells += row.length;
    rows.push(...tableRows);
  }
  if (rows.length === 0) malformed("table has no rows");
  const width = Math.max(...rows.map(row => row.length));
  budget.consume(width * rows.length - tableCells);
  for (const row of rows) {
    while (row.length < width) row.push({ value: { t: "null" }, display: "" });
  }
  return { cells: rows };
}

function cellValueRaw(value: Cell): string {
  switch (value.t) {
    case "null":
      return "";
    case "b":
      return value.v ? "true" : "false";
    default:
      return value.v;
  }
}

function escapeHtmlAttr(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\r/g, "&#13;")
    .replace(/\n/g, "&#10;")
    .replace(/\t/g, "&#9;");
}

function escapeHtmlText(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/\r/g, "&#13;")
    .replace(/\n/g, "<br>")
    .replace(/\t/g, "&#9;");
}

function escapeCssSingleQuoted(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/'/g, "\\'").replace(/\r/g, "\\a ").replace(/\n/g, "\\a ");
}

function serializeCellHtml(cell: ClipboardCell): string {
  const attrs: string[] = [];
  const styles: string[] = [];
  // OWASP CSV injection (spec §10): text Excel would run as a formula is marked text with `x:str` and `\@`.
  const formulaLikeText =
    cell.value.t === "s" && cell.formula === undefined && /^[=+\-@\t\r]/.test(cell.value.v);
  if (formulaLikeText) {
    styles.push("mso-number-format:'\\@'");
  } else if (cell.format !== undefined) {
    const format = cell.format === "@" ? "\\@" : escapeCssSingleQuoted(cell.format);
    styles.push(`mso-number-format:'${format}'`);
  }
  if (cell.bold === true) styles.push("font-weight:700");
  if (cell.fill !== undefined) styles.push(`background-color:${cell.fill}`);
  if (styles.length > 0) attrs.push(`style="${escapeHtmlAttr(`${styles.join(";")};`)}"`);

  attrs.push(`data-egret-type="${cell.value.t}"`);
  attrs.push(`data-egret-format="${escapeHtmlAttr(cell.format ?? "")}"`);
  attrs.push(`data-egret-value="${escapeHtmlAttr(cellValueRaw(cell.value))}"`);
  attrs.push(`data-egret-display="${escapeHtmlAttr(cell.display)}"`);

  if (formulaLikeText && cell.value.t === "s") {
    attrs.push(`x:str="${escapeHtmlAttr(cell.value.v)}"`);
  } else if (cell.value.t === "n") {
    attrs.push(`x:num="${escapeHtmlAttr(cell.value.v)}"`);
  } else if (cell.value.t === "b") {
    attrs.push(`x:bool="${cell.value.v ? "1" : "0"}"`);
  } else if (cell.value.t === "e") {
    attrs.push(`x:err="${escapeHtmlAttr(cell.value.v)}"`);
  } else if (cell.value.t === "d" && cell.format !== undefined && isDateFormat(cell.format)) {
    const serial = isoDateToExcelSerial(cell.value.v);
    if (serial !== undefined) attrs.push(`x:num="${serial}"`);
  }
  if (cell.formula !== undefined) {
    const formula = normalizeFormula(cell.formula) ?? cell.formula;
    attrs.push(`x:fmla="${escapeHtmlAttr(formula)}"`);
    attrs.push(`data-sheets-formula="${escapeHtmlAttr(formula)}"`);
  }
  const display = cell.display !== "" ? cell.display : defaultDisplayCell(cell.value);
  return `<td ${attrs.join(" ")}>${escapeHtmlText(display)}</td>`;
}

export function serializeExcelHtml(grid: ClipboardGrid, options?: ClipboardOptions): string {
  resolveClipboardBudget(options).consume(gridCellCount(grid));
  return serializeExcelHtmlUnchecked(grid);
}

/** Callers charge the clipboard budget first. */
export function serializeExcelHtmlUnchecked(grid: ClipboardGrid): string {
  const rows = grid.cells
    .map(row => `<tr>${row.map(serializeCellHtml).join("")}</tr>`)
    .join("");
  return `<table border="1" cellspacing="0" cellpadding="0" xmlns:x="urn:schemas-microsoft-com:office:excel"><tbody>${rows}</tbody></table>`;
}

export function serializeClipboard(grid: ClipboardGrid, options?: ClipboardOptions): { html: string; text: string } {
  resolveClipboardBudget(options).consume(gridCellCount(grid));
  return { html: serializeExcelHtmlUnchecked(grid), text: serializeTsvUnchecked(grid) };
}

export function parseClipboard(
  payload: { html?: string; text?: string },
  options?: ClipboardOptions
): ClipboardGrid {
  const html = payload.html ?? "";
  const text = payload.text ?? "";
  const budget = resolveClipboardBudget(options);
  const withBudget: ClipboardOptions = { ...options, budget };
  if (html.trim() !== "") {
    const mark = budget.mark();
    try {
      return parseExcelHtml(html, withBudget);
    } catch (error) {
      if (
        error instanceof ClipboardError &&
        (error.code === "malformed_html" || error.code === "too_large") &&
        text.trim() !== ""
      ) {
        budget.rewind(mark);
        return parseTsv(text, withBudget);
      }
      throw error;
    }
  }
  if (text !== "") return parseTsv(text, withBudget);
  throw new ClipboardError("empty_clipboard", "clipboard has no HTML or text payload");
}
