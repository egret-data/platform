"""Build the golden workbook from the readable case sources, and assemble LibreOffice's results into golden TSVs.

Standard library only; run with `python3 -I` (recalc.sh does this). Two steps:

    make_cases.py build    <golden_dir> <work_dir> [batch]  # cases.xlsx + cells.json from *.src.tsv + fixtures.json
    make_cases.py assemble <golden_dir> <work_dir> [batch]  # results.json (from recalc.py) -> cases.tsv, tab_cases.tsv

With `batch` (a per-batch file such as `g6_common`, G6 T3), only `<batch>.src.tsv` is read and the step
writes `<batch>.xlsx` and `<batch>.tsv` instead, so batches worked on in parallel never touch the same
generated file. Batch files hold sheet-path (`S`) row cases only; ids stay unique across every source.

Both steps are deterministic: the same sources and the same LibreOffice give byte-identical files.
The workbook layout (which cell holds what) is part of the golden format; see tests/golden/README.md.
"""

import datetime
import json
import re
import sys
import zipfile
from pathlib import Path
from xml.sax.saxutils import escape

FORMAT_VERSION = 1

# Row-case and tab-case base columns, in sheet order (A..H). Types are the data-tab SQL types.
BASE_COLUMNS = [
    ("Region", "varchar"),
    ("Note", "varchar"),
    ("Qty", "bigint"),
    ("Price", "double"),
    ("Revenue", "double"),
    ("Day", "date"),
    ("Crit", "varchar"),
    ("Flag", "boolean"),
]
BASE_TABLE = "Sales"
ROW_SHEET = "rows"
OUT_COL = len(BASE_COLUMNS)  # I: the formula under test
LOOKUP_FIRST_COL = OUT_COL + 2  # K: first lookup table (one empty column between tables)
PATHS = {"D", "S", "DS"}

# Functions newer than Excel 2007 must carry the _xlfn. prefix inside OOXML (Excel and LibreOffice both expect it).
XLFN = [
    "XLOOKUP", "IFS", "SWITCH", "CONCAT", "TEXTJOIN", "MINIFS", "MAXIFS", "IFNA", "DAYS",
    # Excel 2013 (G6 T1 cells-only functions)
    "XOR", "COMBINA", "COT", "COTH", "CSC", "CSCH", "SEC", "SECH", "ACOT", "ACOTH",
    "UNICHAR", "UNICODE", "BITAND", "BITOR", "BITXOR", "BITLSHIFT", "BITRSHIFT",
    # G6 T3a common functions added after Excel 2007
    "CEILING.MATH", "CEILING.PRECISE", "FLOOR.MATH", "FLOOR.PRECISE",
    "BASE", "DECIMAL", "ARABIC", "XMATCH", "ISFORMULA", "TEXTAFTER", "TEXTBEFORE",
    "NUMBERVALUE", "ENCODEURL", "ISOWEEKNUM",
    # G6 T3d engineering functions added after Excel 2007
    "ERF.PRECISE", "ERFC.PRECISE",
    # G6 T3c finance functions added after Excel 2007
    "PDURATION", "RRI",
    # G6 T3b statistics functions added after Excel 2007
    "SKEW.P", "MODE.SNGL", "STDEV.P", "STDEV.S", "VAR.P", "VAR.S", "PERCENTILE.EXC", "PERCENTILE.INC",
    "PERCENTRANK.EXC", "PERCENTRANK.INC", "QUARTILE.EXC", "QUARTILE.INC", "RANK.AVG", "RANK.EQ",
    "COVARIANCE.P", "COVARIANCE.S", "FORECAST.LINEAR", "PERMUTATIONA", "BETA.DIST", "BETA.INV",
    "BINOM.DIST", "BINOM.DIST.RANGE", "BINOM.INV", "CHISQ.DIST", "CHISQ.DIST.RT", "CHISQ.INV",
    "CHISQ.INV.RT", "CHISQ.TEST", "CONFIDENCE.NORM", "CONFIDENCE.T", "EXPON.DIST", "F.DIST", "F.DIST.RT",
    "F.INV", "F.INV.RT", "F.TEST", "GAMMA", "GAMMA.DIST", "GAMMA.INV", "GAMMALN.PRECISE", "GAUSS",
    "HYPGEOM.DIST", "LOGNORM.DIST", "LOGNORM.INV", "NEGBINOM.DIST", "NORM.DIST", "NORM.INV", "NORM.S.DIST",
    "NORM.S.INV", "PHI", "POISSON.DIST", "T.DIST", "T.DIST.2T", "T.DIST.RT", "T.INV", "T.INV.2T", "T.TEST",
    "WEIBULL.DIST", "Z.TEST",
]
XLFN_RE = re.compile(r"(?<![A-Za-z0-9_.])(" + "|".join(map(re.escape, XLFN)) + r")\(")

EPOCH = datetime.date(1899, 12, 30)
EXCEL_ERRORS = {"#DIV/0!", "#N/A", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#NULL!"}
# LibreOffice-only error codes and the Excel error LibreOffice itself writes for them on XLSX export
# (sc/source/filter/excel: XclTools::GetXclErrorCode). The golden keeps the LibreOffice text in "lo" so a
# reviewer sees which expected errors came through this mapping.
LO_ERRORS = {"Err:502": "#VALUE!", "Err:504": "#VALUE!", "Err:511": "#VALUE!", "Err:523": "#NUM!"}
ZIP_TIME = (1980, 1, 1, 0, 0, 0)


# ---------------------------------------------------------------- sources


def read_tsv(path, ncols):
    rows = []
    for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != ncols:
            raise SystemExit(f"{path.name}:{lineno}: expected {ncols} tab-separated columns, got {len(parts)}")
        rows.append((lineno, parts))
    return rows


BATCH_RE = re.compile(r"g6_[a-z0-9_]+")


def batches(golden):
    """Per-batch row-case files (`g6_*.src.tsv`), by name."""
    return sorted(p.name[: -len(".src.tsv")] for p in golden.glob("g6_*.src.tsv"))


def read_rows(golden, name, seen, batch):
    rows = []
    for lineno, (cid, fn, paths, formula, inputs) in read_tsv(golden / name, 5):
        check_case(cid, paths, formula, seen, f"{name}:{lineno}")
        if batch and paths != "S":
            raise SystemExit(f"{name}:{lineno}: batch files hold sheet-path cases only (paths S)")
        data = json.loads(inputs)
        for k in data:
            if k == CELLS_KEY and batch:
                check_cells(data[k], f"{name}:{lineno}")
            elif k not in dict(BASE_COLUMNS):
                raise SystemExit(f"{name}:{lineno}: unknown input column {k}")
        rows.append({"id": cid, "fn": fn, "paths": paths, "formula": formula, "inputs": data})
    return rows


# Batch cases may also fill cells beside the row (`"cells":{"K1":"Name","K2":5}`), for functions that read a
# block with a header row such as DSUM's database and criteria. Such a case gets its own sheet, named after
# its id, with the inputs in row 2 and the formula in I2, exactly as the IronCalc runner lays it out.
CELLS_KEY = "cells"
CELL_REF = re.compile(r"[K-Z][1-9][0-9]?")


def check_cells(cells, where):
    if not isinstance(cells, dict) or not cells:
        raise SystemExit(f"{where}: cells must be a non-empty object")
    for ref, v in cells.items():
        if not CELL_REF.fullmatch(ref):
            raise SystemExit(f"{where}: cell {ref!r} must be in K1:Z99")
        if v is not None and not isinstance(v, (str, int, float, bool)):
            raise SystemExit(f"{where}: cell {ref} must hold a string, number, boolean or null")


def split_ref(ref):
    return ord(ref[0]) - 65, int(ref[1:])


def load_sources(golden, batch=None):
    """Row and tab cases of the main files, or (with `batch`) the row cases of `<batch>.src.tsv`.
    Every source is read either way, so an id is unique across all of them."""
    fixtures = json.loads((golden / "fixtures.json").read_text(encoding="utf-8"))
    if batch is not None and (not BATCH_RE.fullmatch(batch) or batch not in batches(golden)):
        raise SystemExit(f"unknown batch {batch!r}; batches are {batches(golden)}")
    seen = set()
    rows, tabs = read_rows(golden, "cases.src.tsv", seen, False), []
    for lineno, (cid, fn, paths, fixture, formula) in read_tsv(golden / "tab_cases.src.tsv", 5):
        check_case(cid, paths, formula, seen, f"tab_cases.src.tsv:{lineno}")
        if fixture not in fixtures["bases"]:
            raise SystemExit(f"tab_cases.src.tsv:{lineno}: unknown fixture {fixture}")
        tabs.append({"id": cid, "fn": fn, "paths": paths, "fixture": fixture, "formula": formula})
    for b in batches(golden):
        brows = read_rows(golden, f"{b}.src.tsv", seen, True)
        if b == batch:
            return fixtures, brows, []
    return fixtures, rows, tabs


def check_case(cid, paths, formula, seen, where):
    if not re.fullmatch(r"[a-z0-9_]+", cid):
        raise SystemExit(f"{where}: id {cid!r} must be [a-z0-9_]+")
    if cid in seen:
        raise SystemExit(f"{where}: duplicate id {cid}")
    seen.add(cid)
    if paths not in PATHS:
        raise SystemExit(f"{where}: paths must be one of {sorted(PATHS)}")
    if not formula.startswith("="):
        raise SystemExit(f"{where}: formula must start with =")


def tables_for(fixtures, name):
    base = fixtures["bases"][name]
    return {
        "base": {"name": BASE_TABLE, "cols": [list(c) for c in BASE_COLUMNS], "rows": base},
        "lookups": fixtures["lookups"],
    }


# ---------------------------------------------------------------- formula translation


def col_letter(idx):
    s = ""
    idx += 1
    while idx:
        idx, r = divmod(idx - 1, 26)
        s = chr(65 + r) + s
    return s


def split_strings(formula):
    """Yield (is_string, chunk) so references inside string literals are never rewritten."""
    out, i, n = [], 0, len(formula)
    while i < n:
        if formula[i] == '"':
            j = i + 1
            while j < n:
                if formula[j] == '"':
                    if j + 1 < n and formula[j + 1] == '"':
                        j += 2
                        continue
                    break
                j += 1
            out.append((True, formula[i : j + 1]))
            i = j + 1
        else:
            j = formula.find('"', i)
            j = n if j < 0 else j
            out.append((False, formula[i:j]))
            i = j
    return out


TABLE_REF = re.compile(r"(?<![A-Za-z0-9_\]])([A-Za-z_][A-Za-z0-9_]*)\[([^\[\]@]+)\]")
ROW_REF = re.compile(r"\[@?([^\[\]]+)\]")


def to_a1(formula, row, layout):
    """Rewrite `[@Col]`, `[Col]` and `Table[Col]` into A1 references. `layout` maps table -> (first_col, cols, nrows)."""
    base_first, base_cols, _ = layout[BASE_TABLE]

    def table_ref(m):
        table, col = m.group(1), m.group(2).strip()
        if table not in layout:
            raise SystemExit(f"unknown table {table} in {formula}")
        first, cols, nrows = layout[table]
        names = [c.lower() for c in cols]
        if col.lower() not in names:
            raise SystemExit(f"unknown column {table}[{col}] in {formula}")
        letter = col_letter(first + names.index(col.lower()))
        return f"${letter}$2:${letter}${max(nrows, 1) + 1}"

    def row_ref(m):
        col = m.group(1).strip()
        names = [c.lower() for c in base_cols]
        if col.lower() not in names:
            raise SystemExit(f"unknown column [{col}] in {formula}")
        return f"{col_letter(base_first + names.index(col.lower()))}{row}"

    parts = []
    for is_str, chunk in split_strings(formula[1:]):
        if not is_str:
            chunk = TABLE_REF.sub(table_ref, chunk)
            chunk = ROW_REF.sub(row_ref, chunk)
        parts.append(chunk)
    return "=" + "".join(parts)


def to_ooxml(a1):
    parts = []
    for is_str, chunk in split_strings(a1[1:]):
        parts.append(chunk if is_str else XLFN_RE.sub(lambda m: f"_xlfn.{m.group(1)}(", chunk))
    return "".join(parts)


# ---------------------------------------------------------------- xlsx writer


def date_serial(text):
    d = datetime.date.fromisoformat(text)
    if d < datetime.date(1900, 3, 1):
        # LibreOffice and Excel disagree before 1900-03-01 (Excel's phantom 1900-02-29); keep such cases in hand.tsv.
        raise SystemExit(f"date input {text} is before 1900-03-01; use hand.tsv")
    return (d - EPOCH).days


def cell_xml(ref, value, ctype):
    if value is None:
        return ""
    if ctype == "formula":
        return f'<c r="{ref}"><f>{escape(value)}</f></c>'
    if ctype == "date":
        return f'<c r="{ref}" s="1"><v>{date_serial(value)}</v></c>'
    if isinstance(value, bool):
        return f'<c r="{ref}" t="b"><v>{int(value)}</v></c>'
    if isinstance(value, (int, float)):
        return f'<c r="{ref}"><v>{value!r}</v></c>'
    return f'<c r="{ref}" t="inlineStr"><is><t xml:space="preserve">{escape(value)}</t></is></c>'


def sheet_xml(rows):
    """rows: list of (row_number, [(col_idx, value, ctype)])."""
    body = []
    for rnum, cells in rows:
        xml = "".join(cell_xml(f"{col_letter(c)}{rnum}", v, t) for c, v, t in cells)
        body.append(f'<row r="{rnum}">{xml}</row>')
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        f'<sheetData>{"".join(body)}</sheetData></worksheet>'
    )


def write_xlsx(path, sheets):
    """sheets: list of (name, xml). Fixed timestamps and order make the zip byte-reproducible."""
    ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
    rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    ctypes = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        '<Override PartName="/xl/workbook.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
        '<Override PartName="/xl/styles.xml" '
        'ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>'
        + "".join(
            f'<Override PartName="/xl/worksheets/sheet{i}.xml" '
            'ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
            for i in range(1, len(sheets) + 1)
        )
        + "</Types>"
    )
    root_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        f'<Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>'
    )
    workbook = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        f'<workbook xmlns="{ns}" xmlns:r="{rel}"><sheets>'
        + "".join(
            f'<sheet name="{escape(name)}" sheetId="{i}" r:id="rId{i}"/>' for i, (name, _) in enumerate(sheets, 1)
        )
        + '</sheets><calcPr fullCalcOnLoad="1"/></workbook>'
    )
    wb_rels = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        + "".join(
            f'<Relationship Id="rId{i}" Type="{rel}/worksheet" Target="worksheets/sheet{i}.xml"/>'
            for i in range(1, len(sheets) + 1)
        )
        + f'<Relationship Id="rId{len(sheets) + 1}" Type="{rel}/styles" Target="styles.xml"/></Relationships>'
    )
    styles = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        f'<styleSheet xmlns="{ns}"><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy\\-mm\\-dd"/></numFmts>'
        '<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>'
        '<fills count="2"><fill><patternFill patternType="none"/></fill>'
        '<fill><patternFill patternType="gray125"/></fill></fills>'
        '<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>'
        '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
        '<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>'
        '<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs>'
        "</styleSheet>"
    )
    parts = [
        ("[Content_Types].xml", ctypes),
        ("_rels/.rels", root_rels),
        ("xl/workbook.xml", workbook),
        ("xl/_rels/workbook.xml.rels", wb_rels),
        ("xl/styles.xml", styles),
    ] + [(f"xl/worksheets/sheet{i}.xml", xml) for i, (_, xml) in enumerate(sheets, 1)]
    with zipfile.ZipFile(path, "w") as zf:
        for name, text in parts:
            info = zipfile.ZipInfo(name, ZIP_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            zf.writestr(info, text.encode("utf-8"))


def base_cells(record):
    cells = []
    for idx, (name, ty) in enumerate(BASE_COLUMNS):
        cells.append((idx, record.get(name), "date" if ty == "date" else "value"))
    return cells


def header_cells(first, names):
    return [(first + i, n, "value") for i, n in enumerate(names)]


def build(golden, work, batch=None):
    fixtures, rows, tabs = load_sources(golden, batch)
    names = [n for n, _ in BASE_COLUMNS]
    cells_out, sheets = [], []

    # Sheet "rows": one row-case per sheet row (from row 2), inputs A..H, formula in I, id and source text after it.
    layout = {BASE_TABLE: (0, names, 1)}
    srows = [(1, header_cells(0, names + ["Out", "id", "formula"]))]
    own = [c for c in rows if CELLS_KEY in c["inputs"]]
    for i, case in enumerate(c for c in rows if CELLS_KEY not in c["inputs"]):
        r = i + 2
        a1 = to_a1(case["formula"], r, layout)
        case["a1"] = to_a1(case["formula"], 2, layout)
        cells = base_cells(case["inputs"]) + [
            (OUT_COL, to_ooxml(a1), "formula"),
            (OUT_COL + 1, case["id"], "value"),
            (OUT_COL + 2, case["formula"], "value"),
        ]
        srows.append((r, cells))
        cells_out.append([case["id"], ROW_SHEET, OUT_COL, r - 1])
    sheets.append((ROW_SHEET, sheet_xml(srows)))

    # Batch cases with `cells`: one sheet each, inputs in row 2, formula in I2, the extra cells where they say.
    for case in own:
        if len(case["id"]) > 31:
            raise SystemExit(f"case id {case['id']} longer than 31 chars (sheet name limit)")
        case["a1"] = to_a1(case["formula"], 2, layout)
        inputs = {k: v for k, v in case["inputs"].items() if k != CELLS_KEY}
        crows = {2: base_cells(inputs) + [(OUT_COL, to_ooxml(case["a1"]), "formula")]}
        for ref, v in case["inputs"][CELLS_KEY].items():
            c, r = split_ref(ref)
            crows.setdefault(r, []).append((c, v, "value"))
        sheets.append((case["id"], sheet_xml([(r, sorted(crows[r], key=lambda t: t[0])) for r in sorted(crows)])))
        cells_out.append([case["id"], case["id"], OUT_COL, 1])

    # One sheet per tab case, named after its id: base table at A1, formula column I, lookup tables from K.
    for case in tabs:
        tables = tables_for(fixtures, case["fixture"])
        base_rows = tables["base"]["rows"]
        layout = {BASE_TABLE: (0, names, len(base_rows))}
        trows = {1: header_cells(0, names + ["Out"])}
        first = LOOKUP_FIRST_COL
        for t in tables["lookups"]:
            tnames = [c[0] for c in t["cols"]]
            layout[t["name"]] = (first, tnames, len(t["rows"]))
            trows[1] += header_cells(first, tnames)
            for ri, rec in enumerate(t["rows"]):
                types = [c[1] for c in t["cols"]]
                trows.setdefault(ri + 2, []).extend(
                    (first + ci, v, "date" if types[ci] == "date" else "value") for ci, v in enumerate(rec)
                )
            first += len(tnames) + 1
        case["a1"] = to_a1(case["formula"], 2, layout)
        for ri, rec in enumerate(base_rows):
            r = ri + 2
            record = dict(zip(names, rec))
            trows.setdefault(r, []).extend(base_cells(record))
            trows[r].append((OUT_COL, to_ooxml(to_a1(case["formula"], r, layout)), "formula"))
            cells_out.append([f"{case['id']}#{ri}", case["id"], OUT_COL, r - 1])
        sheets.append((case["id"], sheet_xml([(r, sorted(trows[r])) for r in sorted(trows)])))
        if len(case["id"]) > 31:
            raise SystemExit(f"tab case id {case['id']} longer than 31 chars (sheet name limit)")

    work.mkdir(parents=True, exist_ok=True)
    write_xlsx(golden / f"{batch or 'cases'}.xlsx", sheets)
    (work / "cells.json").write_text(json.dumps({"cells": cells_out}, indent=0) + "\n", encoding="utf-8")
    return fixtures, rows, tabs


# ---------------------------------------------------------------- assemble


def fmt_number(v):
    """Excel shows 15 significant digits; the golden keeps exactly that text."""
    text = "%.15g" % v
    return "0" if text in ("-0", "0") else text


def iso_from_serial(serial):
    days = int(serial // 1)
    frac = serial - days
    d = EPOCH + datetime.timedelta(days=days)
    if abs(frac) < 1e-9:
        return d.isoformat()
    secs = round(frac * 86400)
    return (datetime.datetime.combine(d, datetime.time()) + datetime.timedelta(seconds=secs)).isoformat()


def to_cell(raw, where):
    kind = raw["kind"]
    if kind == "error":
        if raw["text"] in LO_ERRORS:
            return {"t": "e", "v": LO_ERRORS[raw["text"]], "lo": raw["text"]}
        if raw["text"] not in EXCEL_ERRORS:
            raise SystemExit(f"{where}: LibreOffice-only error {raw['text']}; rewrite the case or move it to hand.tsv")
        return {"t": "e", "v": raw["text"]}
    if kind == "string":
        return {"t": "s", "v": raw["text"]}
    if kind == "empty":
        return {"t": "null"}
    v, fmt = raw["value"], raw["fmt"]
    if fmt == "bool":
        return {"t": "b", "v": v != 0}
    if fmt in ("date", "datetime", "time"):
        return {"t": "d", "v": iso_from_serial(v), "serial": fmt_number(v)}
    return {"t": "n", "v": fmt_number(v)}


def dumps(v):
    return json.dumps(v, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def header(engine, columns):
    return (
        f"# egret-sheets formula goldens, format v{FORMAT_VERSION}; see tests/golden/README.md\n"
        f"# oracle: libreoffice={engine['libreoffice']} package={engine['package']} "
        "image=egret-sheets-golden (tools/sheets-golden/Dockerfile)\n"
        f"# columns: {chr(9).join(columns)}\n"
    )


def assemble(golden, work, batch=None):
    fixtures, rows, tabs = build(golden, work, batch)
    res = json.loads((work / "results.json").read_text(encoding="utf-8"))
    engine, cells = res["engine"], res["cells"]
    lines = [header(engine, ["id", "fn", "paths", "formula", "a1", "inputs", "expected"])]
    for c in rows:
        exp = to_cell(cells[c["id"]], c["id"])
        lines.append("\t".join([c["id"], c["fn"], c["paths"], c["formula"], c["a1"], dumps(c["inputs"]), dumps(exp)]))
        lines.append("\n")
    (golden / f"{batch or 'cases'}.tsv").write_text("".join(lines), encoding="utf-8")
    if batch is not None:
        return

    lines = [header(engine, ["id", "fn", "paths", "formula", "a1", "tables", "expected"])]
    for c in tabs:
        tables = tables_for(fixtures, c["fixture"])
        exp = [to_cell(cells[f"{c['id']}#{i}"], c["id"]) for i in range(len(tables["base"]["rows"]))]
        lines.append("\t".join([c["id"], c["fn"], c["paths"], c["formula"], c["a1"], dumps(tables), dumps(exp)]))
        lines.append("\n")
    (golden / "tab_cases.tsv").write_text("".join(lines), encoding="utf-8")


def main():
    if len(sys.argv) not in (4, 5) or sys.argv[1] not in ("build", "assemble"):
        raise SystemExit(__doc__)
    golden, work = Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve()
    batch = sys.argv[4] if len(sys.argv) == 5 else None
    if sys.argv[1] == "build":
        build(golden, work, batch)
    else:
        assemble(golden, work, batch)


if __name__ == "__main__":
    main()
