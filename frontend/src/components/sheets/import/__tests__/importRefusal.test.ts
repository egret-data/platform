import { describe, expect, it } from "vitest";
import { IMPORT_FORMAT_TEXT, importRefusal } from "../useImport";

const f = (name: string, type = "", size = 10) => ({ name, type, size });

describe("importRefusal: the extension decides, the type only without one (S4 F4)", () => {
  it("accepts .xlsx, .csv and .tsv whatever their case or type", () => {
    for (const name of ["a.xlsx", "a.csv", "a.tsv", "A.XLSX", "B.Csv", "c.TSV"]) expect(importRefusal(f(name), 2)).toBeNull();
    expect(importRefusal(f("a.csv", "application/vnd.ms-excel"), 2)).toBeNull();
    expect(importRefusal(f("a.xlsx", "application/octet-stream"), 2)).toBeNull();
  });

  it("refuses another extension even when the browser types it as CSV", () => {
    expect(importRefusal(f("data.txt", "text/csv"), 2)).toBe(IMPORT_FORMAT_TEXT);
    expect(importRefusal(f("sales.xls", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), 2)).toBe(IMPORT_FORMAT_TEXT);
    expect(importRefusal(f("notes.csv.txt", "text/tab-separated-values"), 2)).toBe(IMPORT_FORMAT_TEXT);
  });

  it("without an extension the type decides", () => {
    expect(importRefusal(f("export", "text/csv"), 2)).toBeNull();
    expect(importRefusal(f("export", "text/tab-separated-values"), 2)).toBeNull();
    expect(importRefusal(f("export", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), 2)).toBeNull();
    expect(importRefusal(f("export", "text/plain"), 2)).toBe(IMPORT_FORMAT_TEXT);
    expect(importRefusal(f("export", ""), 2)).toBe(IMPORT_FORMAT_TEXT);
  });

  it("a file over the limit is refused after its format passes", () => {
    expect(importRefusal(f("a.csv", "", 3 * 1024 * 1024), 2)).toBe("This file is 3 MB; the limit is 2 MB.");
  });
});
