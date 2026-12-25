# Egret patches to ironcalc_base 0.9.1

Upstream: crates.io `ironcalc_base` 0.9.1 (git `eb9ca75bd`, path `base/`). The first commit that
added this directory is the registry source unchanged; every later change is listed here and
marked in code with a `EGRET PATCH (<id>)` comment. Wired in by `[patch.crates-io]` in the root
`Cargo.toml`.

`examples/` is kept: `src/lib.rs` includes both files into its crate docs, so the crate does not
compile without them. `src/test` is kept too: it is upstream's own suite (cfg(test) only, nothing in Egret compiles against
it) and is the check that a patch did not move other functions. Run it from a copy outside the
workspace, e.g. `cp -a third_party/ironcalc_base /tmp/ic && cd /tmp/ic && cargo test --lib`.

| Id | File | Change | Why | Pinned by |
| --- | --- | --- | --- | --- |
| build-git | `build.rs` | Emit `GIT_VERSION=unknown`, never run git | Inside Egret's repo `git describe` read Egret's commit, so each commit or dirty tree rebuilt the crate and everything above it. Same value as the registry build | `INFO` is refused in Sheets (`egret-sheets-formula` registry) |
| num-text | `src/number_format.rs` (`to_excel_text`), `src/cast.rs`, `src/functions/text/common.rs` (CONCAT, TEXTJOIN, UNICODE) | A number becomes text with at most 15 significant digits: plain up to exponent 19, below 1 while it fits 20 characters, else `1E+20` / `6.66666666666667E-08` | Was Rust's shortest form (`0.30000000000000004`) for &, CONCAT, LEN, LEFT and every text function; upstream's own FIXME asked for 15 digits | `number_format::tests::excel_text_matches_the_poi_table`; golden batch `g6_text` (`g6_tx_amp_*`, `_concat_*`, `_len_*` ...), `h_g6_tx_amp_02/04`; `crates/egret-sheets/tests/g6_engine_patches.rs` |
| text-round | `src/formatter/format.rs` (`round_half_away`, `is_negative`) | A number format (TEXT and cell display) rounds half away from zero on the 15-digit decimal form; any rounded value below zero gets its minus | Was `to_precision` (Rust `{:.Ne}`, half to even on the binary value): TEXT(2.5,"0") gave 2, TEXT(1.005,"0.00") 1.00; the sign test `value < -10^-p` dropped the minus of -1 at 0 decimals (TEXT(-0.5,"0") gave 1). Scientific formats keep the old path | `number_format::tests::formatted_halves_round_away_from_zero`; upstream `test_maximum_zeros`; golden `text_13`, `g6_tx_text_*`; `g6_engine_patches.rs` (TEXT and a cell's number format) |
| textjoin-empty | `src/functions/text/common.rs` (`fn_textjoin`) | With ignore_empty TRUE, empty text (typed `""` or a cell holding `""`) is skipped like a blank cell | TEXTJOIN("-",TRUE,"","") gave `-`; Excel and LibreOffice give an empty string | golden `textjoin_07`, `g6_tx_textjoin_*`; `g6_engine_patches.rs` |
| factdouble-negative | `src/functions/math_and_trigonometry/mathematical.rs` (`fn_factdouble`) | Any negative number gives #NUM! | FACTDOUBLE(-1) gave 1; Microsoft's FACTDOUBLE page: "If number is negative, FACTDOUBLE returns the #NUM! error value" (replaces T1's choice to keep 1) | hand `h_g6_factdouble_01`, `h_g6_tx_factdouble_01`; `g6_engine_patches.rs` |
| mat-dsm | `src/functions/financial/mod.rs` (`get_mat_factors`) | PRICEMAT and YIELDMAT take DSM as the day count from settlement to maturity in the given basis; basis 1 keeps actual days over the issue-to-settlement year | Was `DIM - A` (ExcelFinancialFunctions): 30/360 counts do not add up, so basis 0 gave DSM 303 for 2019-02-28 to 2019-12-31 where Microsoft's PRICEMAT page ("DSM = number of days from settlement to maturity") and LibreOffice give 301 | golden batch `g6_daycount` (`g6_gd_pricemat_*`, `g6_gd_yieldmat_*`, bases 0 to 4); upstream `fn_pricemat_example`, `fn_yieldmat_example` |
