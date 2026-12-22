// The S0/S1 clipboard fixtures with the grid each one must parse to; shared by the S1 parser tests and the S2 paste plan.
import type { ClipboardCell, ClipboardGrid } from "../tsv.js";
import type { Cell } from "../../source/CellSource.js";
import path from "node:path";

export const FIXTURE_DIR = path.resolve(import.meta.dirname, "fixtures/clipboard");

type CellExtras = Partial<Pick<ClipboardCell, "format" | "formula" | "bold" | "fill">>;

export function cell(value: Cell, display: string, extras: CellExtras = {}): ClipboardCell {
  const result: ClipboardCell = { value, display };
  if (extras.format !== undefined) result.format = extras.format;
  if (extras.formula !== undefined) result.formula = extras.formula;
  if (extras.bold === true) result.bold = true;
  if (extras.fill !== undefined) result.fill = extras.fill;
  return result;
}

export const text = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "s", v }, display, extras);
export const num = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "n", v }, display, extras);
export const date = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "d", v }, display, extras);
export const timestamp = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "ts", v }, display, extras);
export const boolean = (v: boolean, display?: string, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "b", v }, display ?? (v ? "TRUE" : "FALSE"), extras);
export const error = (v: string, display: string = v, extras: CellExtras = {}): ClipboardCell =>
  cell({ t: "e", v }, display, extras);
export const blank = (extras: CellExtras = {}): ClipboardCell => cell({ t: "null" }, "", extras);
export const grid = (...rows: ClipboardCell[][]): ClipboardGrid => ({ cells: rows });

export interface Fixture {
  readonly file: string;
  readonly expected: ClipboardGrid;
}

export const FIXTURES: Fixture[] = [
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
