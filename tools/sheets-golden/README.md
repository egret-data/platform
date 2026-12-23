# Sheets golden generator

Recalculates the formula goldens in `crates/egret-sheets-formula/tests/golden/` with LibreOffice
26.8.3.1 (Debian `4:26.8.3.1-0+deb13u1`) in a pinned Docker image. Only people changing goldens run it;
CI runs the committed files. The golden format is described in that directory's `README.md`.

```sh
just sheets-golden                 # = tools/sheets-golden/recalc.sh; removes the image afterwards
KEEP_IMAGE=1 just sheets-golden    # keep egret-sheets-golden for another run
```

Needs Docker and `python3` (stdlib only). No LibreOffice on the host, no sudo.

1. `make_cases.py build` (host, `python3 -I`) reads `cases.src.tsv`, `tab_cases.src.tsv` and
   `fixtures.json` and writes `cases.xlsx` byte-reproducibly (fixed zip timestamps and part order, formulas
   with `_xlfn.` prefixes, `fullCalcOnLoad`).
2. `recalc.py` (container, `--network none`, your uid) opens the workbook headless over UNO, recalculates
   and dumps every formula cell's value, type and number format with the engine version.
3. `make_cases.py assemble` writes `cases.tsv` and `tab_cases.tsv`, maps LibreOffice-only errors
   (`Err:502` and friends) to Excel codes, and stops on anything unknown.

Two runs give identical bytes for `cases.xlsx`, `cases.tsv` and `tab_cases.tsv`. Then run
`cargo test -p egret-sheets-formula` (golden runner and coverage).

Changing goldens:

* Add or edit rows in the `*.src.tsv` files; ids are `[a-z0-9_]+` and unique.
* Before trusting a new result, check it against Excel. Where LibreOffice differs from Excel, drop the case
  from the source and add it to `hand.tsv` with the Microsoft function-page URL and the quoted rule.
* Date inputs before 1900-03-01 are refused (Excel's phantom 1900-02-29).
* Bumping LibreOffice: change `ARG LO_VERSION` (and the digest if needed), regenerate, review every diff.
  `golden_runner` fails until the TSV headers match the Dockerfile.
