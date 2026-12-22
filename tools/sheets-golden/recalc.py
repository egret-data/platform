"""Recalculate a golden workbook in headless LibreOffice and dump the listed cells.

Runs inside the `egret-sheets-golden` image only (see Dockerfile). Usage:

    recalc.py <workbook.xlsx> <cells.json> <out.json>

`cells.json` is written by make_cases.py: {"cells": [[key, sheet, col, row], ...]} with 0-based col/row.
`out.json` gets {"engine": {...}, "cells": {key: raw}} where raw is one of
    {"kind": "error", "text": "#DIV/0!"}
    {"kind": "string", "text": "..."}
    {"kind": "value", "value": 1.5, "fmt": "number" | "bool" | "date" | "datetime" | "time"}
    {"kind": "empty"}
The assembler (make_cases.py assemble) turns raw values into golden cell JSON; this script does no formatting so
the container side stays small.
"""

import json
import os
import subprocess
import sys
import time

import uno  # noqa: E402  (python3-uno, from the pinned LibreOffice package)
from com.sun.star.beans import PropertyValue  # noqa: E402

PIPE = "egret_golden"
# Fresh profile per run: no user settings leak into the results.
PROFILE = "/tmp/egret-golden-profile"

# com.sun.star.util.NumberFormat flags
NF_DATE = 2
NF_TIME = 4
NF_LOGICAL = 1024

# com.sun.star.sheet.FormulaResult
FR_VALUE = 1
FR_STRING = 2
FR_ERROR = 4

# com.sun.star.table.CellContentType
CT_EMPTY = "EMPTY"


def prop(name, value):
    p = PropertyValue()
    p.Name = name
    p.Value = value
    return p


def engine_info():
    out = subprocess.run(["soffice", f"-env:UserInstallation={uno.systemPathToFileUrl(PROFILE)}", "--version"], capture_output=True, text=True, check=True).stdout.strip()
    pkg = subprocess.run(
        ["dpkg-query", "-W", "-f=${Version}", "libreoffice-calc-nogui"], capture_output=True, text=True, check=True
    ).stdout.strip()
    # "LibreOffice 26.8.3.1 680(Build:1)" -> "26.8.3.1"
    parts = out.split()
    version = parts[1] if len(parts) > 1 else out
    return {"libreoffice": version, "package": pkg}


def connect():
    os.makedirs(PROFILE, exist_ok=True)
    proc = subprocess.Popen(
        [
            "soffice",
            "--headless",
            "--invisible",
            "--nologo",
            "--norestore",
            "--nodefault",
            "--nolockcheck",
            f"-env:UserInstallation={uno.systemPathToFileUrl(PROFILE)}",
            f"--accept=pipe,name={PIPE};urp;StarOffice.ComponentContext",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    local = uno.getComponentContext()
    resolver = local.ServiceManager.createInstanceWithContext("com.sun.star.bridge.UnoUrlResolver", local)
    deadline = time.time() + 60
    while True:
        try:
            ctx = resolver.resolve(f"uno:pipe,name={PIPE};urp;StarOffice.ComponentContext")
            break
        except Exception:  # NoConnectException until soffice is up
            if time.time() > deadline:
                proc.kill()
                raise SystemExit("soffice did not start within 60 s")
            time.sleep(0.5)
    desktop = ctx.ServiceManager.createInstanceWithContext("com.sun.star.frame.Desktop", ctx)
    return proc, desktop


def read_cell(doc, cell):
    if cell.getType().value == CT_EMPTY:
        return {"kind": "empty"}
    if cell.getError() != 0:
        return {"kind": "error", "text": cell.getString()}
    rt = cell.FormulaResultType2 if cell.getType().value == "FORMULA" else None
    if rt == FR_ERROR:
        return {"kind": "error", "text": cell.getString()}
    if rt == FR_STRING or cell.getType().value == "TEXT":
        return {"kind": "string", "text": cell.getString()}
    value = cell.getValue()
    ftype = doc.NumberFormats.getByKey(cell.NumberFormat).Type
    if ftype & NF_LOGICAL:
        fmt = "bool"
    elif ftype & NF_DATE and ftype & NF_TIME:
        fmt = "datetime"
    elif ftype & NF_DATE:
        fmt = "date"
    elif ftype & NF_TIME:
        fmt = "time"
    else:
        fmt = "number"
    return {"kind": "value", "value": value, "fmt": fmt}


def main():
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    book, cells_path, out_path = sys.argv[1:]
    with open(cells_path, encoding="utf-8") as fh:
        wanted = json.load(fh)["cells"]
    info = engine_info()
    proc, desktop = connect()
    try:
        url = uno.systemPathToFileUrl(os.path.abspath(book))
        doc = desktop.loadComponentFromURL(url, "_blank", 0, (prop("Hidden", True), prop("ReadOnly", True)))
        doc.calculateAll()
        result = {}
        for key, sheet, col, row in wanted:
            result[key] = read_cell(doc, doc.Sheets.getByName(sheet).getCellByPosition(col, row))
        doc.close(True)
    finally:
        try:
            desktop.terminate()
        except Exception:  # the bridge drops when soffice exits
            pass
        proc.wait(timeout=60)
    with open(out_path, "w", encoding="utf-8") as fh:
        json.dump({"engine": info, "cells": result}, fh, ensure_ascii=False, sort_keys=True, indent=0)
        fh.write("\n")


if __name__ == "__main__":
    main()
