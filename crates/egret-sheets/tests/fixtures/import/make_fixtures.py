#!/usr/bin/env python3
"""Generate the S4 import fixtures (B5). Standard library only; no hand-edited binaries.

Run from anywhere:  python3 -I crates/egret-sheets/tests/fixtures/import/make_fixtures.py
Every file is rebuilt byte-for-byte the same (fixed zip timestamps), so a re-run leaves git clean.
"""

import os
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
STAMP = (2024, 1, 1, 0, 0, 0)

CONTENT_TYPES = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
{sheets}
</Types>"""

ROOT_RELS = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"""

# Style indexes (cellXfs): 0 general, 1 yyyy-mm-dd (custom 164), 2 0.0% (custom 165),
# 3 built-in 9 (0%), 4 yyyy-mm-dd hh:mm (custom 166).
STYLES = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="3"><numFmt numFmtId="164" formatCode="yyyy\\-mm\\-dd"/><numFmt numFmtId="165" formatCode="0.0%"/><numFmt numFmtId="166" formatCode="yyyy\\-mm\\-dd\\ hh:mm"/></numFmts>
<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
<fills count="1"><fill><patternFill patternType="none"/></fill></fills>
<borders count="1"><border/></borders>
<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
<cellXfs count="5">
<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
<xf numFmtId="165" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
<xf numFmtId="9" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
<xf numFmtId="166" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
</cellXfs>
</styleSheet>"""

NS = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ' \
     'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'


def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def col_name(c):
    s = ""
    c += 1
    while c:
        c, r = divmod(c - 1, 26)
        s = chr(65 + r) + s
    return s


class Book:
    """A minimal SpreadsheetML writer: cells are (kind, value, style, formula)."""

    def __init__(self, date1904=False):
        self.date1904 = date1904
        self.sheets = []  # (name, state, rows, merges)
        self.strings = []
        self.index = {}

    def sst(self, s):
        if s not in self.index:
            self.index[s] = len(self.strings)
            self.strings.append(s)
        return self.index[s]

    def sheet(self, name, rows, state=None, merges=()):
        self.sheets.append((name, state, rows, list(merges)))

    def cell_xml(self, ref, cell):
        if cell is None:
            return ""
        kind, value = cell[0], cell[1]
        style = cell[2] if len(cell) > 2 else 0
        formula = cell[3] if len(cell) > 3 else None
        s = f' s="{style}"' if style else ""
        f = f"<f>{esc(formula)}</f>" if formula else ""
        if kind == "s":
            return f'<c r="{ref}" t="s"{s}>{f}<v>{self.sst(value)}</v></c>'
        if kind == "str":  # formula string result
            return f'<c r="{ref}" t="str"{s}>{f}<v>{esc(value)}</v></c>'
        if kind == "b":
            return f'<c r="{ref}" t="b"{s}>{f}<v>{1 if value else 0}</v></c>'
        if kind == "e":
            return f'<c r="{ref}" t="e"{s}>{f}<v>{esc(value)}</v></c>'
        return f'<c r="{ref}"{s}>{f}<v>{value}</v></c>'  # number

    def sheet_xml(self, rows, merges):
        out = [f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<worksheet {NS}><sheetData>']
        for r, row in enumerate(rows):
            cells = "".join(self.cell_xml(f"{col_name(c)}{r + 1}", cell) for c, cell in enumerate(row))
            out.append(f'<row r="{r + 1}">{cells}</row>')
        out.append("</sheetData>")
        if merges:
            out.append(f'<mergeCells count="{len(merges)}">')
            out.extend(f'<mergeCell ref="{m}"/>' for m in merges)
            out.append("</mergeCells>")
        out.append("</worksheet>")
        return "".join(out)

    def save(self, name):
        parts = []
        for i, (_, _, rows, merges) in enumerate(self.sheets):
            parts.append((f"xl/worksheets/sheet{i + 1}.xml", self.sheet_xml(rows, merges)))
        sheets = "".join(
            f'<sheet name="{esc(n)}" sheetId="{i + 1}"{f" state={chr(34)}{st}{chr(34)}" if st else ""} r:id="rId{i + 1}"/>'
            for i, (n, st, _, _) in enumerate(self.sheets))
        pr = '<workbookPr date1904="1"/>' if self.date1904 else "<workbookPr/>"
        workbook = (f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
                    f"<workbook {NS}>{pr}<sheets>{sheets}</sheets></workbook>")
        n = len(self.sheets)
        rels = "".join(
            f'<Relationship Id="rId{i + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i + 1}.xml"/>'
            for i in range(n))
        rels += (f'<Relationship Id="rId{n + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>'
                 f'<Relationship Id="rId{n + 2}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>')
        wb_rels = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
                   f'<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>')
        sst = "".join(f'<si><t xml:space="preserve">{esc(s)}</t></si>' for s in self.strings)
        shared = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
                  f'<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{len(self.strings)}" uniqueCount="{len(self.strings)}">{sst}</sst>')
        overrides = "".join(
            f'<Override PartName="/xl/worksheets/sheet{i + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
            for i in range(n))
        files = [("[Content_Types].xml", CONTENT_TYPES.format(sheets=overrides)),
                 ("_rels/.rels", ROOT_RELS),
                 ("xl/workbook.xml", workbook),
                 ("xl/_rels/workbook.xml.rels", wb_rels),
                 ("xl/styles.xml", STYLES),
                 ("xl/sharedStrings.xml", shared)] + parts
        write_zip(name, files)


def write_zip(name, files):
    with zipfile.ZipFile(os.path.join(HERE, name), "w", zipfile.ZIP_DEFLATED) as z:
        for fname, data in files:
            info = zipfile.ZipInfo(fname, STAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data.encode("utf-8"))


NFC_NAME = "Nguy\u1ec5n V\u0103n \u1ea2"          # Nguyễn Văn Ả, precomposed
NFD_NAME = "Nguye\u0302\u0303n Va\u0306n A\u0309"  # the same letters, decomposed
NFC_CITY = "H\u00e0 N\u1ed9i"                      # Hà Nội, precomposed
NFD_CITY = "Ha\u0300 No\u0323\u0302i"              # decomposed

# Serial dates in the 1900 system: 2024-02-28 = 45350, 2024-02-29 = 45351, 1900-03-01 = 61.
DATES_1900 = [45350, 45351, 61]
# The same dates in the 1904 system (1462 days less).
DATES_1904 = [d - 1462 for d in DATES_1900]


def import_book(date1904):
    dates = DATES_1904 if date1904 else DATES_1900
    b = Book(date1904)
    # A hidden sheet first: the default choice is the first *visible* sheet.
    b.sheet("Secret", [[("s", "hidden")]], state="hidden")
    b.sheet("Data", [
        [("s", "Name"), ("s", "City"), ("s", "Date"), ("s", "Amount"), ("s", "Code"), ("s", "Rate")],
        [("s", NFC_NAME), ("s", NFC_CITY), ("n", dates[0], 1), ("n", "0.1"), ("s", "00123"), ("n", "0.125", 2)],
        [("s", NFD_NAME), ("s", NFD_CITY), ("n", dates[1], 1), ("n", "1234.5678"), ("s", "00456"), ("n", "0.5", 3)],
        [("s", "Tr\u1ea7n"), ("s", "Hu\u1ebf"), ("n", dates[2], 1), ("n", "-0"), ("s", "07890"), ("n", "1", 2)],
    ])
    if not date1904:
        # Serial 60 is the 1900-02-29 that never existed (Excel's 1900 leap-year bug).
        b.sheet("Leap", [[("s", "Day")], [("n", "60", 1)], [("n", "59", 1)]])
    return b


def xlsx_fixtures():
    import_book(False).save("import_vi.xlsx")
    import_book(True).save("import_1904.xlsx")

    b = Book()
    b.sheet("Merged", [
        [("s", "Region"), ("s", "stale B1"), ("s", "Total")],
        [("s", "stale A2"), ("s", "stale B2"), ("n", "10")],
        [("s", "North"), ("s", "East"), ("n", "20")],
    ], merges=["A1:B2"])
    b.save("merged.xlsx")

    b = Book()
    b.sheet("Formulas", [
        [("s", "a"), ("s", "double"), ("s", "label")],
        [("n", "2"), ("n", "4", 0, "A2*2"), ("str", "two", 0, 'IF(A2=2,"two","other")')],
        [("n", "3"), ("n", "6", 0, "A3*2"), ("e", "#DIV/0!", 0, "1/0")],
    ])
    b.save("formulas.xlsx")


def bomb():
    """A valid xlsx whose sheet inflates to ~40 MB from a few dozen KB (deflate ~1000:1)."""
    b = Book()
    b.sheet("Bomb", [[("n", "1")]])
    path = os.path.join(HERE, "bomb.xlsx")
    sheet_head = f'<?xml version="1.0" encoding="UTF-8"?>\n<worksheet {NS}><sheetData><row r="1"><c r="A1"><v>1</v></c></row>'
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for fname, data in [("[Content_Types].xml", CONTENT_TYPES.format(sheets="")),
                            ("_rels/.rels", ROOT_RELS)]:
            info = zipfile.ZipInfo(fname, STAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data.encode())
        wb = (f'<?xml version="1.0" encoding="UTF-8"?>\n<workbook {NS}><sheets>'
              '<sheet name="Bomb" sheetId="1" r:id="rId1"/></sheets></workbook>')
        rels = ('<?xml version="1.0" encoding="UTF-8"?>\n<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
                '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>'
                '</Relationships>')
        for fname, data in [("xl/workbook.xml", wb), ("xl/_rels/workbook.xml.rels", rels)]:
            info = zipfile.ZipInfo(fname, STAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data.encode())
        info = zipfile.ZipInfo("xl/worksheets/sheet1.xml", STAMP)
        info.compress_type = zipfile.ZIP_DEFLATED
        with z.open(info, "w") as f:
            f.write(sheet_head.encode())
            chunk = b" " * (1 << 20)
            for _ in range(40):  # 40 MiB of whitespace inside sheetData
                f.write(chunk)
            f.write(b"</sheetData></worksheet>")
    size = os.path.getsize(path)
    assert size <= 50 * 1024, f"bomb.xlsx is {size} bytes; keep it at most 50 KB"


def write(name, data):
    with open(os.path.join(HERE, name), "wb") as f:
        f.write(data)


def csv_fixtures():
    text = f"Name,City,Amount\r\n{NFC_NAME},{NFC_CITY},1.5\r\n{NFD_NAME},{NFD_CITY},2\r\n"
    write("utf16.csv", b"\xff\xfe" + text.encode("utf-16-le"))
    # Windows-1258 stores Vietnamese with base letters plus combining tone marks.
    cp_text = "T\u00ean,Th\u00e0nh ph\u00f4\u0301\r\nNguy\u00ea\u0303n,Ha\u0300 N\u00f4\u0323i\r\n"
    write("cp1258.csv", cp_text.encode("cp1258"))
    vn = ("T\u00ean;S\u1ed1 ti\u1ec1n;Ng\u00e0y;T\u1ef7 l\u1ec7\r\n"
          "An;1.234,5;03/04/2026;12,5%\r\n"
          "B\u00ecnh;12,25;05/06/2026;7%\r\n"
          "Chi;-3;01/12/2026;100%\r\n")
    write("semicolon_vn.csv", vn.encode("utf-8"))
    quoted = ('id,note,amount\r\n'
              '1,"line one\nline two",10\r\n'
              '2,"say ""hi""",20\r\n'
              '3,"a,b",30\r\n')
    write("quoted_newlines.csv", quoted.encode("utf-8"))


if __name__ == "__main__":
    xlsx_fixtures()
    bomb()
    csv_fixtures()
    print("fixtures written to", HERE)
