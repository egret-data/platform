import { describe, expect, it } from "vitest";
import { tokenize, type Token } from "./tokenize";

function spans(formula: string): [string, string, number, number][] {
  return tokenize(formula)
    .filter((t) => t.kind !== "ws")
    .map((t) => [t.kind, t.text, t.start, t.end]);
}
function refs(formula: string): Token[] {
  return tokenize(formula).filter((t) => t.kind === "ref");
}

describe("tokenize: references", () => {
  it("plain, absolute and mixed cells", () => {
    expect(spans("=A1+$A$1+A$1+$A1")).toEqual([
      ["op", "=", 0, 1],
      ["ref", "A1", 1, 3],
      ["op", "+", 3, 4],
      ["ref", "$A$1", 4, 8],
      ["op", "+", 8, 9],
      ["ref", "A$1", 9, 12],
      ["op", "+", 12, 13],
      ["ref", "$A1", 13, 16],
    ]);
  });

  it("a range is one token", () => {
    const [r] = refs("=SUM(A1:C9)");
    expect(r).toMatchObject({ text: "A1:C9", start: 5, end: 10 });
    expect(r.ref).toMatchObject({ kind: "range", sheet: null });
  });

  it("whole-column and whole-row ranges", () => {
    expect(refs("=SUM(A:A)")[0]).toMatchObject({ text: "A:A", start: 5, end: 8, ref: { kind: "column" } });
    expect(refs("=SUM($B:D)")[0]).toMatchObject({ text: "$B:D", ref: { kind: "column" } });
    expect(refs("=SUM(2:5)")[0]).toMatchObject({ text: "2:5", ref: { kind: "row" } });
  });

  it("sheet-qualified: bare and quoted names", () => {
    expect(refs("=Inputs!B2")[0]).toMatchObject({ text: "Inputs!B2", start: 1, end: 10, ref: { kind: "cell", sheet: "Inputs" } });
    expect(refs("='Q1 plan'!B2")[0]).toMatchObject({ text: "'Q1 plan'!B2", start: 1, end: 13, ref: { kind: "cell", sheet: "Q1 plan" } });
    expect(refs("=Inputs!A1:B2")[0]).toMatchObject({ text: "Inputs!A1:B2", ref: { kind: "range", sheet: "Inputs" } });
    expect(refs("='It''s'!A1")[0]).toMatchObject({ ref: { sheet: "It's" } });
  });

  it("structured: this-row, tab column and quoted tab", () => {
    expect(refs("=[@Net]*2")[0]).toMatchObject({ text: "[@Net]", start: 1, end: 7, ref: { kind: "structured", tab: null, column: "Net", thisRow: true } });
    expect(refs("=SUM(Sales[Revenue])")[0]).toMatchObject({ text: "Sales[Revenue]", start: 5, end: 19, ref: { kind: "structured", tab: "Sales", column: "Revenue", thisRow: false } });
    expect(refs("='Sales 2026'[Unit price]")[0]).toMatchObject({
      text: "'Sales 2026'[Unit price]",
      start: 1,
      end: 25,
      ref: { kind: "structured", tab: "Sales 2026", column: "Unit price" },
    });
    expect(refs("=[@[Unit price]]")[0]).toMatchObject({ text: "[@[Unit price]]", ref: { column: "Unit price", thisRow: true } });
  });

  it("a table name with accents, written without quotes", () => {
    expect(refs("=SUM(Đơn_hàng[Tiền])")[0]).toMatchObject({ text: "Đơn_hàng[Tiền]", start: 5, ref: { kind: "structured", tab: "Đơn_hàng", column: "Tiền" } });
    expect(refs("=A1đ")).toEqual([]);
  });

  it("a function name that looks like a cell is still a function", () => {
    expect(spans("=LOG10(A1)")[1]).toEqual(["function", "LOG10", 1, 6]);
  });
});

describe("tokenize: everything else", () => {
  it("strings with doubled quotes keep exact spans", () => {
    expect(spans('="a ""q"" b"&A1')).toEqual([
      ["op", "=", 0, 1],
      ["string", '"a ""q"" b"', 1, 12],
      ["op", "&", 12, 13],
      ["ref", "A1", 13, 15],
    ]);
  });

  it("an unterminated string runs to the end and is flagged", () => {
    const t = tokenize('="abc');
    expect(t[1]).toMatchObject({ kind: "string", text: '"abc', start: 1, end: 5, unterminated: true });
  });

  it("numbers, exponent, percent", () => {
    expect(spans("=1e5+2.5E-3*50%")).toEqual([
      ["op", "=", 0, 1],
      ["number", "1e5", 1, 4],
      ["op", "+", 4, 5],
      ["number", "2.5E-3", 5, 11],
      ["op", "*", 11, 12],
      ["number", "50", 12, 14],
      ["op", "%", 14, 15],
    ]);
  });

  it("functions, parens, commas, comparison operators, booleans", () => {
    expect(spans("=IF(A1>=1,TRUE,\"n\")")).toEqual([
      ["op", "=", 0, 1],
      ["function", "IF", 1, 3],
      ["paren", "(", 3, 4],
      ["ref", "A1", 4, 6],
      ["op", ">=", 6, 8],
      ["number", "1", 8, 9],
      ["comma", ",", 9, 10],
      ["bool", "TRUE", 10, 14],
      ["comma", ",", 14, 15],
      ["string", '"n"', 15, 18],
      ["paren", ")", 18, 19],
    ]);
    expect(spans("=A1<>B1")[2]).toEqual(["op", "<>", 3, 5]);
  });

  it("whitespace is kept so spans cover the whole text", () => {
    const t = tokenize("= SUM( A1 , 2 )");
    expect(t.map((x) => x.text).join("")).toBe("= SUM( A1 , 2 )");
    expect(t.at(-1)?.end).toBe(15);
  });

  it("an unknown word is a name; lowercase refs are refs", () => {
    expect(spans("=foo+a1")[1]).toEqual(["name", "foo", 1, 4]);
    expect(refs("=foo+a1")[0]).toMatchObject({ text: "a1" });
  });

  it("a non-formula yields no tokens past the text and never throws", () => {
    expect(tokenize("hello")[0]).toMatchObject({ kind: "name", start: 0, end: 5 });
    expect(() => tokenize("=((()),,#@[")).not.toThrow();
  });

  it("`;` is not a separator: only `,` is", () => {
    const t = tokenize("=SUM(A1;B2)");
    expect(t.some((x) => x.kind === "comma")).toBe(false);
    expect(t.find((x) => x.text === ";")?.kind).toBe("unknown");
    expect(t.map((x) => x.text).join("")).toBe("=SUM(A1;B2)");
  });
});
