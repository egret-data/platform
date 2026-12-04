import { describe, expect, it } from "vitest";
import { parseCsvPreview } from "../csvPreview";

describe("parseCsvPreview", () => {
  it("header, rows, CRLF and a trailing newline", () => {
    const p = parseCsvPreview("id,name\r\n1,Ann\r\n2,Bob\r\n");
    expect(p.header).toEqual(["id", "name"]);
    expect(p.rows).toEqual([["1", "Ann"], ["2", "Bob"]]);
    expect(p.moreRows).toBe(false);
  });
  it("quoted fields: commas, doubled quotes and newlines", () => {
    const p = parseCsvPreview('a,b\n"x, y","say ""hi"""\n"line1\nline2",z');
    expect(p.rows).toEqual([["x, y", 'say "hi"'], ["line1\nline2", "z"]]);
  });
  it("a BOM, blank lines and ragged rows", () => {
    const p = parseCsvPreview("﻿a,b,c\n\n1,2\n4,5,6,7\n");
    expect(p.header).toEqual(["a", "b", "c", ""]);
    expect(p.rows).toEqual([["1", "2", "", ""], ["4", "5", "6", "7"]]);
  });
  it("stops at maxRows and says there is more", () => {
    const text = "n\n" + Array.from({ length: 1000 }, (_, i) => String(i)).join("\n");
    const p = parseCsvPreview(text, { maxRows: 5 });
    expect(p.rows).toHaveLength(5);
    expect(p.rows[4]).toEqual(["4"]);
    expect(p.moreRows).toBe(true);
  });
  it("exactly maxRows rows is not 'more'", () => {
    expect(parseCsvPreview("n\n1\n2\n3", { maxRows: 3 })).toMatchObject({ moreRows: false });
    expect(parseCsvPreview("n\n1\n2\n3\n", { maxRows: 3 }).rows).toHaveLength(3);
  });
  it("caps columns", () => {
    const p = parseCsvPreview("a,b,c,d\n1,2,3,4", { maxCols: 2 });
    expect(p.header).toEqual(["a", "b"]);
    expect(p.moreColumns).toBe(true);
  });
  it("an empty file has no header", () => expect(parseCsvPreview("").header).toEqual([]));
});
