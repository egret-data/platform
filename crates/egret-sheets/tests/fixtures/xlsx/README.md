# XLSX fixtures (G7b)

| File | Origin |
|---|---|
| `sheet1.xml`, `styles.xml`, `theme1.xml` | Written by hand for `g7b_xlsx_formats.rs` |
| `libreoffice.xlsx` | `plain_report()` of `g7b_round_trip.rs`, exported by Egret, then opened and saved by LibreOffice 26.8.3.1 (the image of `tools/sheets-golden`) |

Make `libreoffice.xlsx` again: `KEEP_IMAGE=1 just sheets-golden`, then
`EGRET_WRITE_FIXTURE=1 cargo test -p egret-sheets --test g7b_round_trip -- --ignored`.

There is no file saved by Excel itself here yet.
