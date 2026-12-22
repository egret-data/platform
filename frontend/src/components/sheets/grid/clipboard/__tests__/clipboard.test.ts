// @vitest-environment node
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  ClipboardBudget,
  ClipboardError,
  MAX_CLIPBOARD_BYTES,
  MAX_CLIPBOARD_CELLS,
  parseTsv,
  serializeTsv,
  type ClipboardCell,
  type ClipboardGrid,
} from "../tsv.js";
import {
  parseClipboard,
  parseExcelHtml,
  serializeClipboard,
  serializeExcelHtml,
} from "../excelHtml.js";
import type { Cell } from "../../source/CellSource.js";

const FIXTURE_DIR = path.resolve(import.meta.dirname, "fixtures/clipboard");

type CellExtras = Partial<Pick<ClipboardCell, "format" | "formula" | "bold" | "fill">>;

function cell(value: Cell, display: string, extras: CellExtras = {}): ClipboardCell {
  const result: ClipboardCell = { value, display };
  if (extras.format !== undefined) result.format = extras.format;
  if (extras.formula !== undefined) result.formula = extras.formula;
  if (extras.bold === true) result.bold = true;
  if (extras.fill !== undefined) result.fill = extras.fill;
  return result;
}

const text = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "s", v }, display, extras);
const num = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "n", v }, display, extras);
const date = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "d", v }, display, extras);
const timestamp = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "ts", v }, display, extras);
const boolean = (v: boolean, display?: string, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "b", v }, display ?? (v ? "TRUE" : "FALSE"), extras);
const error = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "e", v }, display, extras);
const blank = (extras: CellExtras = {}): ClipboardCell => cell({ t: "null" }, "", extras);
const grid = (...rows: ClipboardCell[][]): ClipboardGrid => ({ cells: rows });

interface Fixture {
  readonly file: string;
  readonly expected: ClipboardGrid;
}

const FIXTURES: Fixture[] = [
  // ---- Excel for Windows HTML (20) ----
  { file: "excel-01.html", expected: grid([num("17.5", "17.50", { format: "0.00" }), num("42"), num("7")]) },
  {
    file: "excel-02.html",
    expected: grid([
      num("1234.5", "$1,234.50", { format: "$#,##0.00", bold: true }),
      num("-42.5", "(42.50)", { format: "#,##0.00;(#,##0.00)" }),
    ]),
  },
  {
    file: "excel-03.html",
    expected: grid([
      num("0.25", "25%", { format: "0%" }),
      num("0.125", "12.5%", { format: "0.0%" }),
      num("1", "100%", { format: "0%" }),
    ]),
  },
  {
    file: "excel-04.html",
    expected: grid([
      date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" }),
      date("2025-01-01", "2025-01-01", { format: "yyyy-mm-dd" }),
      date("2024-11-11", "2024/11/11", { format: "yyyy/mm/dd" }),
    ]),
  },
  {
    file: "excel-05.html",
    expected: grid([
      date("2024-11-11", "2024-11-11", { format: "yyyy-mm-dd" }),
      date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" }),
    ]),
  },
  {
    file: "excel-06.html",
    expected: grid([
      text("007", "007", { format: "@" }),
      text("00123", "00123", { format: "@" }),
      text("007", "007", { format: "@" }),
    ]),
  },
  {
    file: "excel-07.html",
    expected: grid([text("00042", "00042", { format: "@" }), text("007", "007")]),
  },
  {
    file: "excel-08.html",
    expected: grid([text("line 1\nline 2 & <tag>"), text("first\nsecond")]),
  },
  { file: "excel-09.html", expected: grid([text("col\ttab"), text("a\tb")]) },
  {
    file: "excel-10.html",
    expected: grid([
      text("Header 1", "Header 1", { bold: true, fill: "#ffeb9c" }),
      text("Green", "Green", { bold: true, fill: "#c6efce" }),
    ]),
  },
  {
    file: "excel-11.html",
    expected: grid([
      text("Orange bold", "Orange bold", { bold: true, fill: "#ed7d31" }),
      text("Normal white", "Normal white", { fill: "#ffffff" }),
    ]),
  },
  {
    file: "excel-12.html",
    expected: grid([
      text("Bold plain", "Bold plain", { bold: true }),
      text("Strong", "Strong", { bold: true }),
      text("Span rest", "Span rest", { bold: true }),
    ]),
  },
  {
    file: "excel-13.html",
    expected: grid([
      text("Yellow", "Yellow", { fill: "#ffff00" }),
      text("Blue", "Blue", { fill: "#0f9ed5" }),
      text("Red", "Red", { fill: "rgb(255, 0, 0)" }),
    ]),
  },
  {
    file: "excel-14.html",
    expected: grid([
      num("3703.5", "$3,703.50", {
        format: "$#,##0.00",
        bold: true,
        fill: "#c6efce",
        formula: "=B2*C2",
      }),
    ]),
  },
  {
    file: "excel-15.html",
    expected: grid([
      num("5473.38", "$5,473.38", { format: "$#,##0.00", formula: "=SUM(D2:D4)" }),
      num("3", "3", { format: "0", formula: "=SUM(D2:D4)" }),
    ]),
  },
  { file: "excel-16.html", expected: grid([num("9", "9", { formula: "=MAX(A1:A3)" })]) },
  {
    file: "excel-17.html",
    expected: grid([text("yes", "yes", { formula: '=IF(A1>0,"yes","no")' })]),
  },
  {
    file: "excel-18.html",
    expected: grid([
      blank(),
      blank({ bold: true, fill: "#ffff00" }),
      blank({ format: "0.00" }),
    ]),
  },
  {
    file: "excel-19.html",
    expected: grid([text('A & B < C > D "quoted" 😀'), text("\u00a0spaced\u00a0")]),
  },
  {
    file: "excel-20.html",
    expected: grid(
      [
        text("Name", "Name", { bold: true, fill: "#ffeb9c" }),
        text("Qty", "Qty", { bold: true, fill: "#ffeb9c" }),
        text("Price", "Price", { bold: true, fill: "#ffeb9c" }),
        text("Date", "Date", { bold: true, fill: "#ffeb9c" }),
      ],
      [
        text("Widget"),
        num("3"),
        num("12.5", "12.50", { format: "0.00" }),
        date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" }),
      ],
      [
        text("007", "007", { format: "@" }),
        num("6", "6", { formula: "=B2*2" }),
        num("0.5", "50%", { format: "0%" }),
        text("line 1\nline 2"),
      ]
    ),
  },
  {
    file: "excel-cfhtml-01.html",
    expected: grid(
      [
        num("1234.5", "$1,234.50", { format: '"$"#,##0.00', bold: true, fill: "#ffeb9c" }),
        num("42"),
        num("0.25", "25%", { format: "0%" }),
      ],
      [text("text"), text("00123"), date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" })]
    ),
  },
  {
    file: "excel-cfhtml-02.html",
    expected: grid(
      [text("A1:B1", "A1:B1", { format: "0.00", bold: true, fill: "#c6efce" }), blank(), text("Right")],
      [text("Tall"), num("1.5", "1.50", { format: "0.00" }), text("B")],
      [blank(), text("C"), text("D")]
    ),
  },
  {
    file: "excel-cfhtml-03.html",
    expected: grid([
      boolean(true, "TRUE"),
      boolean(false, "FALSE"),
      error("#DIV/0!"),
      error("#N/A"),
      num("3", "3", { formula: "=SUM(A1:A2)" }),
    ]),
  },

  // ---- Google Sheets HTML (10) ----
  {
    file: "google-01.html",
    expected: grid([
      num("150000", "150,000", { format: "#,##0" }),
      num("155700", "155,700"),
    ]),
  },
  {
    file: "google-02.html",
    expected: grid([
      num("3.14", "3.14", { format: "0.00" }),
      num("0.125", "0.125", { format: "0.000" }),
    ]),
  },
  {
    file: "google-03.html",
    expected: grid([
      num("1.038", "103.8%", { format: "0.0%" }),
      num("0.8725", "87.3%", { format: "0.0%" }),
    ]),
  },
  {
    file: "google-04.html",
    expected: grid([
      date("2024-11-11", "2024/11/11", { format: "yyyy/m/d" }),
      date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" }),
    ]),
  },
  {
    file: "google-05.html",
    expected: grid([text("007", "007", { format: "@" }), text("00123", "00123")]),
  },
  {
    file: "google-06.html",
    expected: grid([
      text("Region", "Region", { bold: true, fill: "#d9ead3" }),
      text("Warm", "Warm", { fill: "#fff2cc" }),
    ]),
  },
  { file: "google-07.html", expected: grid([num("6", "6")]) },
  { file: "google-08.html", expected: grid([text("line 1\nline 2"), text("a\tb")]) },
  { file: "google-09.html", expected: grid([boolean(false, "FALSE"), boolean(true, "TRUE")]) },
  {
    file: "google-10.html",
    expected: grid(
      [
        text("Region", "Region", { bold: true, fill: "#d9ead3" }),
        text("Target", "Target", { bold: true, fill: "#d9ead3" }),
        text("Actual", "Actual", { bold: true, fill: "#d9ead3" }),
        text("Attainment", "Attainment", { bold: true, fill: "#d9ead3" }),
      ],
      [
        text("North"),
        num("150000", "150,000", { format: "#,##0" }),
        num("155700", "155,700", { format: "#,##0" }),
        num("1.038", "103.8%", { format: "0.0%" }),
      ]
    ),
  },

  // ---- LibreOffice HTML (5) ----
  {
    file: "libreoffice-01.html",
    expected: grid([num("1"), num("2.50", "2.50"), text("hello")], [num("-3.5"), blank(), text("world")]),
  },
  {
    file: "libreoffice-02.html",
    expected: grid([
      text("Bold yellow", "Bold yellow", { bold: true, fill: "#ffff00" }),
      text("Pale blue", "Pale blue", { fill: "#cfe2f3" }),
    ]),
  },
  {
    file: "libreoffice-03.html",
    expected: grid([
      date("2024-02-29"),
      text("007", "007"),
      num("0.125", "12.5%", { format: "0.0%" }),
      num("42"),
    ]),
  },
  {
    file: "libreoffice-04.html",
    expected: grid([text("first\nsecond & third"), text("col\ttwo"), text("<tag>")]),
  },
  {
    file: "libreoffice-05.html",
    expected: grid(
      [
        text("Item", "Item", { bold: true, fill: "#e6b8af" }),
        text("Qty", "Qty", { bold: true, fill: "#e6b8af" }),
        text("Date", "Date", { bold: true, fill: "#e6b8af" }),
      ],
      [text("Widget"), num("12"), date("2024-12-31")],
      [text("Bolt"), num("0.5"), date("2025-01-01")]
    ),
  },

  // ---- Plain TSV (5) ----
  {
    file: "tsv-01.tsv",
    expected: grid([num("1"), num("2.5"), text("hello"), blank()], [num("-3"), num("0.25"), text("world"), blank()]),
  },
  {
    file: "tsv-02.tsv",
    expected: grid(
      [text("007"), text("007"), text("'abc"), num("-12")],
      [text("00123"), num("42"), text("text"), num("3.14")]
    ),
  },
  {
    file: "tsv-03.tsv",
    expected: grid(
      [text("line 1\nline 2"), text("plain"), text('quoted "word"')],
      [text('single"quote'), text("trailing"), text("x")]
    ),
  },
  {
    file: "tsv-04.tsv",
    expected: grid([text("col\t1"), text("tab\tinside"), text("plain"), text("end\t")]),
  },
  {
    file: "tsv-05.tsv",
    expected: grid(
      [date("2024-01-15"), timestamp("2024-01-15T10:15:00Z"), error("#DIV/0!"), num("17.50", "17.50")],
      [error("#N/A"), error("#VALUE!"), text("TRUE"), text("FALSE")]
    ),
  },
  {
    file: "tsv-06.tsv",
    expected: grid([
      text("=1+1"),
      text("+cmd"),
      text("-1x"),
      text("@user"),
      text("123"),
      text("007"),
    ]),
  },
];

const fixtureText = (file: string): string => fs.readFileSync(path.join(FIXTURE_DIR, file), "utf8");

function clipboardErrorCode(fn: () => unknown): string {
  try {
    fn();
  } catch (error) {
    expect(error).toBeInstanceOf(ClipboardError);
    return (error as ClipboardError).code;
  }
  throw new Error("expected a ClipboardError");
}

describe("clipboard fixtures", () => {
  it("contains exactly 44 fixture files across Excel, Google Sheets, LibreOffice and TSV", () => {
    const onDisk = fs
      .readdirSync(FIXTURE_DIR)
      .filter(name => name.endsWith(".html") || name.endsWith(".tsv"))
      .sort();
    expect(FIXTURES).toHaveLength(44);
    expect(onDisk).toEqual(FIXTURES.map(fixture => fixture.file).sort());
    expect(FIXTURES.filter(f => f.file.startsWith("excel-"))).toHaveLength(23);
    expect(FIXTURES.filter(f => f.file.startsWith("google-"))).toHaveLength(10);
    expect(FIXTURES.filter(f => f.file.startsWith("libreoffice-"))).toHaveLength(5);
    expect(FIXTURES.filter(f => f.file.startsWith("tsv-"))).toHaveLength(6);
  });

  it("covers integers, decimals, %, dates, leading zeros, multiline, tabs, bold, fill and formulas", () => {
    const allCells = FIXTURES.flatMap(fixture => fixture.expected.cells.flat());
    expect(allCells.some(cell => cell.value.t === "n" && /^-?\d+(?:\.\d+)?$/.test(cell.value.v))).toBe(true);
    expect(allCells.some(cell => cell.value.t === "n" && cell.value.v.includes("."))).toBe(true);
    expect(allCells.some(cell => cell.display.includes("%"))).toBe(true);
    expect(allCells.some(cell => cell.value.t === "d")).toBe(true);
    expect(allCells.some(cell => cell.value.t === "ts")).toBe(true);
    expect(allCells.some(cell => cell.value.t === "s" && /^0\d+$/.test(cell.value.v))).toBe(true);
    expect(allCells.some(cell => cell.display.includes("\n"))).toBe(true);
    expect(allCells.some(cell => cell.display.includes("\t"))).toBe(true);
    expect(allCells.some(cell => cell.bold === true)).toBe(true);
    expect(allCells.some(cell => cell.fill !== undefined)).toBe(true);
    expect(allCells.some(cell => cell.formula?.startsWith("="))).toBe(true);
    expect(allCells.some(cell => cell.value.t === "b")).toBe(true);
    expect(allCells.some(cell => cell.value.t === "e")).toBe(true);

    const htmlFixtures = FIXTURES.filter(fixture => fixture.file.endsWith(".html")).map(fixture =>
      fixtureText(fixture.file)
    );
    expect(htmlFixtures.some(html => html.includes("mso-number-format"))).toBe(true);
    expect(htmlFixtures.some(html => html.includes("x:fmla"))).toBe(true);
    expect(htmlFixtures.some(html => html.includes("data-sheets-formula"))).toBe(true);
    expect(htmlFixtures.some(html => html.includes("data-sheets-value"))).toBe(true);
    expect(htmlFixtures.some(html => html.includes("data-sheets-numberformat"))).toBe(true);
  });

  for (const fixture of FIXTURES) {
    it(`${fixture.file} parses and round-trips through serialize`, () => {
      const raw = fixtureText(fixture.file);
      if (fixture.file.endsWith(".html")) {
        const parsed = parseExcelHtml(raw);
        expect(parsed).toEqual(fixture.expected);
        const serialized = serializeExcelHtml(parsed);
        expect(parseExcelHtml(serialized)).toEqual(fixture.expected);
        expect(serialized).not.toMatch(/<script/i);
        const cells = fixture.expected.cells.flat();
        if (cells.some(c => c.value.t === "n")) expect(serialized).toContain("x:num=");
        if (cells.some(c => c.format !== undefined)) expect(serialized).toContain("mso-number-format");
        if (cells.some(c => c.formula !== undefined)) {
          expect(serialized).toContain("x:fmla=");
          expect(serialized).toContain("data-sheets-formula=");
        }
        if (cells.some(c => c.bold === true)) expect(serialized).toContain("font-weight:700");
        if (cells.some(c => c.fill !== undefined)) expect(serialized).toContain("background-color:");
      } else {
        const parsed = parseTsv(raw);
        expect(parsed).toEqual(fixture.expected);
        const serialized = serializeTsv(parsed);
        expect(parseTsv(serialized)).toEqual(fixture.expected);
      }
    });
  }
});

describe("clipboard payload selection and negatives", () => {
  it("prefers text/html and falls back to TSV when HTML is absent or malformed", () => {
    const html = fixtureText("excel-01.html");
    const tsv = fixtureText("tsv-01.tsv");
    expect(parseClipboard({ html, text: tsv })).toEqual(FIXTURES[0].expected);
    expect(parseClipboard({ text: tsv })).toEqual(FIXTURES.find(f => f.file === "tsv-01.tsv")?.expected);
    expect(parseClipboard({ html: "<div>no table</div>", text: tsv })).toEqual(
      FIXTURES.find(f => f.file === "tsv-01.tsv")?.expected
    );
    expect(clipboardErrorCode(() => parseClipboard({ html: "<div>no table</div>" }))).toBe("malformed_html");
    expect(clipboardErrorCode(() => parseClipboard({}))).toBe("empty_clipboard");
  });

  it("serializeClipboard writes both html and text that parse back to the same grid", () => {
    const expected = FIXTURES.find(f => f.file === "excel-14.html")?.expected;
    if (expected === undefined) throw new Error("missing fixture");
    const payload = serializeClipboard(expected);
    expect(payload.html).toContain("x:num=");
    expect(payload.text).toContain("$3,703.50");
    expect(parseClipboard(payload)).toEqual(expected);
    expect(parseTsv(payload.text)).toEqual({
      cells: [[text("$3,703.50", "$3,703.50", {})]],
    });
  });

  it("rejects malformed HTML with ClipboardError(malformed_html)", () => {
    const badInputs = [
      "<div>not a table</div>",
      "<table><tr><td>unclosed",
      '<table><tr><td title="unclosed>text</td></tr></table>',
    ];
    for (const input of badInputs) {
      expect(clipboardErrorCode(() => parseExcelHtml(input))).toBe("malformed_html");
    }
  });

  it("rejects malformed TSV with ClipboardError(malformed_tsv)", () => {
    expect(clipboardErrorCode(() => parseTsv('"unterminated text'))).toBe("malformed_tsv");
  });

  it("ignores script/style elements and event attributes; nothing is kept or executed", () => {
    const malicious = `<style>.xl1 { mso-number-format:"0.00"; background-color:#123456; }</style>
<table><tr>
<td class="xl1" onclick="steal()">safe<script>window.__pwned = true; <b>bad</b></script></td>
<td><style>.evil { color: red; }</style>after<img src=x onerror="steal()"></td>
</tr></table>`;
    const parsed = parseExcelHtml(malicious);
    expect(parsed).toEqual(
      grid(
        [text("safe", "safe", { format: "0.00", fill: "#123456" }), text("after")],
      )
    );
    const serialized = serializeExcelHtml(parsed);
    expect(serialized).not.toMatch(/script|pwned|onclick|onerror|steal|<img|<style/i);
    expect(serialized).not.toContain("bad");
    expect((globalThis as unknown as { __pwned?: boolean }).__pwned).toBeUndefined();
  });

  it("rejects oversized pastes by cells and bytes (default limits and overrides)", () => {
    expect(MAX_CLIPBOARD_CELLS).toBe(100_000);
    expect(MAX_CLIPBOARD_BYTES).toBe(10_000_000);
    const table = "<table><tr><td>a</td><td>b</td><td>c</td></tr></table>";
    expect(clipboardErrorCode(() => parseExcelHtml(table, { maxCells: 2 }))).toBe("too_large");
    expect(clipboardErrorCode(() => parseTsv("a\tb\tc", { maxCells: 2 }))).toBe("too_large");
    expect(clipboardErrorCode(() => parseExcelHtml(table, { maxBytes: 10 }))).toBe("too_large");
    expect(clipboardErrorCode(() => parseTsv("abcdef", { maxBytes: 5 }))).toBe("too_large");
    const manyCells = `<table><tr>${"<td>1</td>".repeat(MAX_CLIPBOARD_CELLS + 1)}</tr></table>`;
    expect(clipboardErrorCode(() => parseExcelHtml(manyCells))).toBe("too_large");
    expect(clipboardErrorCode(() => parseTsv("a".repeat(MAX_CLIPBOARD_BYTES + 1)))).toBe("too_large");
  });

  it("rejects ASCII payloads longer than maxBytes before invoking TextEncoder", () => {
    const originalTextEncoder = globalThis.TextEncoder;
    try {
      vi.stubGlobal("TextEncoder", class {
        encode(): Uint8Array {
          throw new Error("TextEncoder should not be invoked");
        }
      });
      expect(clipboardErrorCode(() => parseTsv("a".repeat(11), { maxBytes: 10 }))).toBe("too_large");
    } finally {
      vi.unstubAllGlobals();
      globalThis.TextEncoder = originalTextEncoder;
    }
  });
});

describe("clipboard rework regressions (Excel realism, serial dates, wrappers, limits)", () => {
  it("parses realistic Excel CF_HTML headers, col, tr height and decodes CSS hex escapes", () => {
    const parsed = parseExcelHtml(fixtureText("excel-cfhtml-01.html"));
    expect(parsed.cells[0]?.[0]).toEqual(
      num("1234.5", "$1,234.50", { format: '"$"#,##0.00', bold: true, fill: "#ffeb9c" })
    );
    expect(parsed.cells[0]?.[1]).toEqual(num("42"));
    expect(parsed.cells[0]?.[2]).toEqual(num("0.25", "25%", { format: "0%" }));
    expect(parsed.cells[1]?.[1]).toEqual(text("00123"));
    expect(parsed.cells[1]?.[2]).toEqual(
      date("2024-01-01", "2024-01-01", { format: "yyyy-mm-dd" })
    );
  });

  it("fills colspan and rowspan spanned cells with empty cells", () => {
    const html =
      "<table><tr><td colspan=2>wide</td><td>r</td></tr>" +
      "<tr><td rowspan=2>tall</td><td>a</td><td>b</td></tr>" +
      "<tr><td>c</td><td>d</td></tr></table>";
    expect(parseExcelHtml(html)).toEqual(
      grid(
        [text("wide"), blank(), text("r")],
        [text("tall"), text("a"), text("b")],
        [blank(), text("c"), text("d")]
      )
    );
  });

  it("parses Excel x:bool and x:err cells", () => {
    expect(parseExcelHtml(fixtureText("excel-cfhtml-03.html"))).toEqual(
      grid([
        boolean(true, "TRUE"),
        boolean(false, "FALSE"),
        error("#DIV/0!"),
        error("#N/A"),
        num("3", "3", { formula: "=SUM(A1:A2)" }),
      ])
    );
  });

  it("drops Google R1C1 data-sheets-formula and keeps the cached value", () => {
    const parsed = parseExcelHtml(fixtureText("google-07.html"));
    expect(parsed).toEqual(grid([num("6", "6")]));
    expect(parsed.cells[0]?.[0]?.formula).toBeUndefined();
  });

  it("handles Excel 1900 leap-year serials 1, 59, 60, 61", () => {
    const cases: Array<[number, string]> = [
      [1, "1900-01-01"],
      [59, "1900-02-28"],
      [60, "1900-02-29"],
      [61, "1900-03-01"],
    ];
    for (const [serial, iso] of cases) {
      const html = `<table><tr><td x:num="${serial}" style='mso-number-format:"yyyy-mm-dd"'>${iso}</td></tr></table>`;
      expect(parseExcelHtml(html)).toEqual(grid([date(iso, iso, { format: "yyyy-mm-dd" })]));
    }
    const fakeLeapDay = grid([date("1900-02-29", "1900-02-29", { format: "yyyy-mm-dd" })]);
    expect(serializeExcelHtml(fakeLeapDay)).toContain('x:num="60"');
    const displayOnly =
      `<table><tr><td style='mso-number-format:"yyyy-mm-dd"'>1900-02-29</td></tr></table>`;
    expect(parseExcelHtml(displayOnly)).toEqual(fakeLeapDay);
  });

  it("protects formula-leading text in TSV and HTML but leaves real formulas alone", () => {
    const leading = grid([text("=1+1"), text("+cmd"), text("-1x"), text("@user")]);
    expect(serializeTsv(leading)).toBe("'=1+1\t'+cmd\t'-1x\t'@user");
    expect(parseTsv(serializeTsv(leading))).toEqual(leading);
    const html = serializeExcelHtml(leading);
    expect(html).toContain("mso-number-format:'\\@'");
    expect(parseExcelHtml(html)).toEqual(leading);

    const formulas = grid(
      [num("2", "2", { formula: "=1+1" })],
      [text("yes", "yes", { formula: '=IF(A1>0,"yes","no")' })]
    );
    expect(serializeTsv(formulas)).toBe("2\r\nyes");
    expect(serializeExcelHtml(formulas)).not.toContain("mso-number-format:'\\@'");
    expect(parseExcelHtml(serializeExcelHtml(formulas))).toEqual(formulas);
  });

  it("protects digit-leading text in TSV round trips for 123 and 007", () => {
    const parsed = parseTsv(fixtureText("tsv-06.tsv"));
    expect(parsed).toEqual(FIXTURES.find(fixture => fixture.file === "tsv-06.tsv")?.expected);
    expect(serializeTsv(parsed)).toBe("'=1+1\t'+cmd\t'-1x\t'@user\t'123\t'007");
    const digits = grid([text("123"), text("007")]);
    expect(serializeTsv(digits)).toBe("'123\t'007");
    expect(parseTsv(serializeTsv(digits))).toEqual(digits);
  });

  it("keeps 100% as numeric value 1 with display 100%", () => {
    const html =
      `<table><tr>` +
      `<td x:num="1" style='mso-number-format:"0%"'>100%</td>` +
      `<td style='mso-number-format:"0%"'>100%</td>` +
      `</tr></table>`;
    expect(parseExcelHtml(html)).toEqual(
      grid([num("1", "100%", { format: "0%" }), num("1", "100%", { format: "0%" })])
    );
  });

  it("ignores unmatched close tags in O(1) and enforces the HTML token limit", () => {
    const closeBomb = "</u>".repeat(600_000);
    const started = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(closeBomb))).toBe("too_large");
    expect(performance.now() - started).toBeLessThan(2000);

    const quadraticBomb = `${"<i>".repeat(80_000)}${"</u>".repeat(80_000)}`;
    const quadraticStarted = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(quadraticBomb))).toBe("malformed_html");
    expect(performance.now() - quadraticStarted).toBeLessThan(2000);
  });

  it("handles the QA 100k <i> + 1.5M </u> token bomb within two seconds and falls back to TSV", () => {
    const payload = `${"<i>".repeat(100_000)}${"</u>".repeat(1_500_000)}`;
    const started = performance.now();
    expect(() => parseExcelHtml(payload)).toThrow(ClipboardError);
    expect(performance.now() - started).toBeLessThan(2000);
    expect(parseClipboard({ html: payload, text: "a\tb" })).toEqual(grid([text("a"), text("b")]));
  });

  const depthPayloads: Array<[string, string]> = [
    ["1M nested div", "<div>".repeat(1_000_000)],
    ["150k nested table", `${"<table>".repeat(150_000)}${"</table>".repeat(150_000)}`],
  ];
  for (const [name, payload] of depthPayloads) {
    it(`rejects ${name} with ClipboardError and falls back to TSV`, () => {
      const started = performance.now();
      expect(clipboardErrorCode(() => parseExcelHtml(payload))).toBe("malformed_html");
      expect(parseClipboard({ html: payload, text: "a\tb" })).toEqual(grid([text("a"), text("b")]));
      expect(performance.now() - started).toBeLessThan(2000);
    });
  }

  it("rejects a 100k colspan=1000 bomb with ClipboardError(too_large) in under two seconds", () => {
    const colspanBomb = `<table><tr>${"<td colspan=1000></td>".repeat(100_000)}</tr></table>`;
    expect(colspanBomb.length).toBeLessThan(MAX_CLIPBOARD_BYTES);
    const started = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(colspanBomb))).toBe("too_large");
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it("rejects a 20k colspan=1000 rowspan=1000 bomb with ClipboardError(too_large) in under two seconds", () => {
    const spanAreaBomb = `<table><tr>${"<td colspan=1000 rowspan=1000></td>".repeat(20_000)}</tr></table>`;
    expect(spanAreaBomb.length).toBeLessThan(MAX_CLIPBOARD_BYTES);
    const started = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(spanAreaBomb))).toBe("too_large");
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it("parseClipboard falls back to TSV or throws ClipboardError on span bombs, never RangeError", () => {
    const colspanBomb = `<table><tr>${"<td colspan=1000></td>".repeat(100_000)}</tr></table>`;
    expect(parseClipboard({ html: colspanBomb, text: "a\tb" })).toEqual(grid([text("a"), text("b")]));
    const spanAreaBomb = `<table><tr>${"<td colspan=1000 rowspan=1000></td>".repeat(20_000)}</tr></table>`;
    expect(clipboardErrorCode(() => parseClipboard({ html: spanAreaBomb }))).toBe("too_large");
  });

  it("keeps quoted RC-like text in a Google Sheets formula instead of treating it as R1C1", () => {
    const html =
      `<table><tr><td data-sheets-value='{"1":3,"3":1}' ` +
      `data-sheets-formula='=IF(A1="RC",1,2)'>1</td></tr></table>`;
    expect(parseExcelHtml(html)).toEqual(
      grid([num("1", "1", { formula: '=IF(A1="RC",1,2)' })])
    );
  });

  const paddingBomb = (width: number, rows: number): string => {
    const wideRow = `<tr>${"<td colspan=1000></td>".repeat(width / 1000)}</tr>`;
    const narrowRows = "<tr><td>1</td></tr>".repeat(rows - 1);
    return `<table>${wideRow}${narrowRows}</table>`;
  };

  it("rejects a 5000x5000 rectangular padding bomb with ClipboardError(too_large) in under two seconds", () => {
    const bomb = paddingBomb(5000, 5000);
    expect(bomb.length).toBeLessThan(MAX_CLIPBOARD_BYTES);
    const started = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(bomb))).toBe("too_large");
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it("rejects a 10000x10000 rectangular padding bomb with ClipboardError(too_large) in under two seconds", () => {
    const bomb = paddingBomb(10_000, 10_000);
    expect(bomb.length).toBeLessThan(MAX_CLIPBOARD_BYTES);
    const started = performance.now();
    expect(clipboardErrorCode(() => parseExcelHtml(bomb))).toBe("too_large");
    expect(performance.now() - started).toBeLessThan(2000);
  });

  it("falls back to TSV when a rectangular padding bomb exceeds the cap", () => {
    expect(parseClipboard({ html: paddingBomb(5000, 5000), text: "a\tb" })).toEqual(
      grid([text("a"), text("b")])
    );
  });

  it("does not count rowspan rows past the last row", () => {
    const html = "<table><tr><td rowspan=1000 colspan=200>x</td></tr></table>";
    const parsed = parseExcelHtml(html, { maxCells: 200 });
    expect(parsed.cells).toHaveLength(1);
    expect(parsed.cells[0]).toHaveLength(200);
    expect(parsed.cells[0]?.[0]).toEqual(text("x"));
    expect(parsed.cells[0]?.[199]).toEqual(blank());
    expect(clipboardErrorCode(() => parseExcelHtml(html, { maxCells: 199 }))).toBe("too_large");
  });

  it("counts overlapping rowspans and occupied columns once at a tight maxCells boundary", () => {
    const html =
      "<table>" +
      "<tr><td>A</td><td>B</td><td rowspan=3>C</td></tr>" +
      "<tr><td colspan=3 rowspan=2>D</td></tr>" +
      "<tr></tr>" +
      "</table>";
    const parsed = parseExcelHtml(html, { maxCells: 9 });
    expect(parsed).toEqual(
      grid(
        [text("A"), text("B"), text("C")],
        [text("D"), blank(), blank()],
        [blank(), blank(), blank()]
      )
    );
    expect(clipboardErrorCode(() => parseExcelHtml(html, { maxCells: 8 }))).toBe("too_large");
  });
});

describe("clipboard budget — one global limit across tables (S0 finding 6)", () => {
  const wideRow = `<tr>${"<td colspan=1000></td>".repeat(6)}</tr>`;
  const table6000 = `<table>${wideRow.repeat(10)}</table>`;

  it("accepts one table under the default budget", () => {
    const parsed = parseExcelHtml(table6000);
    expect(parsed.cells).toHaveLength(10);
    expect(parsed.cells[0]).toHaveLength(6000);
  });

  it("charges every table in a multi-table payload to the single global budget", () => {
    expect(clipboardErrorCode(() => parseExcelHtml(table6000 + table6000))).toBe("too_large");
    expect(clipboardErrorCode(() => parseExcelHtml(table6000 + table6000, { maxCells: 119_999 }))).toBe(
      "too_large"
    );
    const parsed = parseExcelHtml(table6000 + table6000, { maxCells: 120_000 });
    expect(parsed.cells).toHaveLength(20);
    expect(parsed.cells.reduce((count, row) => count + row.length, 0)).toBe(120_000);
  });

  it("charges several tables serialized in one copy to one shared budget object", () => {
    const budget = new ClipboardBudget(100_000);
    const first: ClipboardGrid = { cells: [new Array(60_000).fill(text("a"))] };
    const second: ClipboardGrid = { cells: [new Array(40_000).fill(text("b"))] };
    const extra: ClipboardGrid = { cells: [[text("c")]] };
    expect(() => serializeClipboard(first, { budget })).not.toThrow();
    expect(() => serializeClipboard(second, { budget })).not.toThrow();
    expect(budget.used).toBe(100_000);
    expect(clipboardErrorCode(() => serializeTsv(extra, { budget }))).toBe("too_large");
  });

  it("does not charge the failed HTML attempt when parseClipboard falls back to TSV", () => {
    const budget = new ClipboardBudget(4);
    const html = `<table><tr>${"<td>1</td>".repeat(5)}</tr></table>`;
    const parsed = parseClipboard({ html, text: "a\tb\tc\td" }, { budget });
    expect(parsed).toEqual(grid([text("a"), text("b"), text("c"), text("d")]));
    expect(budget.used).toBe(4);
  });
});

describe("clipboard ragged table boundary — 100,000 / 100,001 cells", () => {
  it("accepts a ragged HTML table padded to exactly 100,000 cells", () => {
    const wideRow = `<tr>${"<td colspan=1000></td>".repeat(50)}</tr>`;
    const parsed = parseExcelHtml(`<table>${wideRow}<tr><td>tail</td></tr></table>`);
    expect(parsed.cells.map(row => row.length)).toEqual([50_000, 50_000]);
    expect(parsed.cells[1]?.[0]).toEqual(text("tail"));
    expect(parsed.cells[1]?.[1]).toEqual(blank());
  });

  it("rejects a ragged HTML table padded to 100,001 cells", () => {
    const wideRow = `<tr>${"<td colspan=1000></td>".repeat(9)}${"<td></td>".repeat(91)}</tr>`;
    const html = `<table>${wideRow.repeat(10)}<tr><td>tail</td></tr></table>`;
    expect(clipboardErrorCode(() => parseExcelHtml(html))).toBe("too_large");
  });

  it("counts ragged TSV rows at the 100,000 / 100,001 boundary", () => {
    const row = (cells: number): string => new Array(cells).fill("v").join("\t");
    const atLimit = `${row(99_999)}\n${row(1)}`;
    const parsed = parseTsv(atLimit);
    expect(parsed.cells.map(cells => cells.length)).toEqual([99_999, 1]);
    const overLimit = `${row(99_999)}\n${row(2)}`;
    expect(clipboardErrorCode(() => parseTsv(overLimit))).toBe("too_large");
  });
});
