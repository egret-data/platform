# R5 Sheets S3: 10M-row performance run (L1)

Date: 2026-12-23. Measured by Egret Backend DS 2 on the demo stack. The demo image was not rebuilt
or restarted.

## Verdict against spec §11

| §11 target | Measured (run 1, 20 samples each) | Pass |
|---|---|---|
| Pivot field change on 10M (2 rows × 1 col dims, 2 values) < 5 s warm p95 | warm p50 1.38 s, **p95 1.55 s**, max 1.63 s (run 2 under load 27: p95 2.63 s); cold p50 2.04 s, p95 2.90 s | **yes** |
| Pivot re-run of an unchanged spec < 100 ms (cache) | warm p50 190 ms, p95 674 ms (run 2: 43 / 514 ms); cold p50 58 ms, p95 590 ms. Quiet host bench: p50 40 ms, **p95 50 ms** | **no under host load, yes on a quiet host** (see below) |
| Chart redraw after source Refresh < 5 s on 10M | refresh + chart warm p50 251 ms, **p95 827 ms**; cold p50 253 ms, p95 639 ms | **yes** (chart on the data tab, bug A) |
| Drill-through: new tab count = pivot cell's `count:*` | not re-proved here; the drilled tab (`drill_open`) opens in p50 52 ms, p95 367 ms | n/a (exit matrix) |

B3's extrapolation (~9 s warm at 10M) was far too pessimistic: the §11 case takes ~1.3 s of engine time warm.

Two findings:

1. **Count distinct on 10M fails with a 500.** A pivot with `count_distinct:customer` (100,000
   distinct values) next to sum and count, rows region × column month, fails every time, warm and
   cold: Trino answers `Query exceeded per-node memory limit of 307.20MB` (MarkDistinctOperator
   ~229 MB) on the 2 GiB demo node, and egret turns it into `500 internal error`. It should be a
   clear 4xx the pane can show ("too heavy, add a filter"), not a 500; and the demo node is too
   small for count distinct at 10M. The same pivot with `avg:qty` instead runs (warm p50 0.80 s).
2. **A cache hit still costs two engine round trips.** Every `viz/run`, cache hit included, sends
   two `SELECT * FROM (… FOR VERSION AS OF …) AS _egret_ds LIMIT 0` column probes before the cache
   lookup (~20–25 ms of engine time). On a quiet host a hit is 40 ms p50 / 50 ms p95 (a plain
   `GET workbook` is 16 / 25 ms), so it passes; with the host at load 10–27 (other bots' builds and
   Playwright runs on the same machine) the tail goes to 0.5–1.7 s while the engine part stays
   ~25 ms. Serving the hit before the probes (the key already holds the session pins) would make
   a hit independent of the engine and shorten the tail.

## Method

- **Fixture** (`deploy/demo/sheets-e2e/seed-10m-s3.sh`): its own engine `sheets-perf-s3`
  (Trino 483, one coordinator, 2 GiB, 2 CPU, the same image and size as the e2e engines), table
  `demo_warehouse.sheets_perf_s3.s3_perf_10m` with 10,000,000 rows generated inside the engine by
  one `INSERT … SELECT` over two cross-joined `sequence()`s (46 s), and a workbook with data tab t1,
  pivot t2 (rows region + category, column order_date by month, sum(amount) + count), chart t3 on
  the pivot and the same bar chart on the data tab as t4. Columns: id, region (4 + NULL), category
  (12), order_date (365 days of 2026), status, amount DECIMAL(12,2), qty, customer (100,000).
- **Driver** (`deploy/demo/sheets-e2e/perf-s3.sh`): as the demo admin (data owner, no row rules),
  one keep-alive HTTP connection like a browser tab; each step timed from request to the full JSON
  answer (202 answers polled and counted). One round: open t1 → pivot §11 case (draft) → same draft
  again (cache) → pivot 1 dim → pivot 3 metrics (sum, count, avg) → pivot 3 metrics with count
  distinct → chart → drill (east, cat01, Mar 2026) → open of the drilled tab → (append 1 row, not
  timed) → Refresh t1 → chart under the new session → saved pivot under the new session.
- **Field change = cache miss:** every draft carries an always-true filter `id < 10^12 + round`,
  so no two rounds share a cache key. The appended row gives every Refresh a new snapshot, so the
  runs after it miss as well; each `pivot_after_refresh` grand count equalled the new row count
  (40/40 in run 1, 20/20 in run 2).
- **Warm:** 3 untimed rounds, then 20. **Cold:** the engine container restarted before each of the
  20 rounds (fresh JVM, empty Iceberg metadata and file caches); the round starts once Ranger
  accepts the admin. The egret server was not restarted (shared demo), so its caches are warm.
  In a cold round only the first engine-touching steps (open, the §11 pivot) are truly cold.
- **Engine time** = summed elapsed time of the admin's Trino queries created and finished inside
  the step (from the engine's `/v1/query`); it includes the two LIMIT 0 probes per run.
- **Host:** 32 cores, 59 GiB, shared with other bots; load average 10–12 during run 1, 6 → 27
  during run 2. Totals above engine time are app + host contention.
- Chart: **t3 (chart on the pivot) answers 400 "This chart cannot be calculated." (bug A)**, so
  `chart`, `chart_after_refresh` and `refresh_then_chart` measure t4, the same chart on the data
  tab. Re-run when A is fixed.

## Run 1 (warm + cold, 20 rounds each, 12:44–12:53)

| Case | Mode | n | p50 ms | p95 ms | max ms | engine p50 ms | engine p95 ms | queries/run | errors | §11 target | Pass |
|---|---|---|---|---|---|---|---|---|---|---|---|
| open | warm | 20 | 52 | 700 | 7259 | 19 | 26 | 2 | 0 | — | — |
| pivot_2r1c_month_2v | warm | 20 | 1379 | 1551 | 1626 | 1311 | 1387 | 3 | 0 | < 5 s warm p95 | yes |
| pivot_rerun_cache | warm | 20 | 190 | 674 | 1660 | 20 | 27 | 2 | 0 | < 100 ms | **no** |
| pivot_1dim | warm | 20 | 349 | 924 | 947 | 336 | 392 | 4 | 0 | — | — |
| pivot_3metrics | warm | 20 | 803 | 1403 | 1954 | 766 | 800 | 3 | 0 | — | — |
| pivot_3metrics_distinct | warm | 20 | — | — | — | — | — | — | 20 (500: internal error) | — | **no** |
| chart | warm | 20 | 207 | 420 | 1811 | 180 | 205 | 3 | 0 | — | — |
| drill | warm | 20 | 40 | 247 | 254 | 12 | 16 | 1 | 0 | — | — |
| drill_open | warm | 20 | 52 | 367 | 535 | 12 | 34 | 1 | 0 | — | — |
| refresh | warm | 20 | 77 | 335 | 656 | 18 | 22 | 2 | 0 | — | — |
| chart_after_refresh | warm | 20 | 141 | 394 | 492 | 133 | 150 | 4 | 0 | — | — |
| pivot_after_refresh | warm | 20 | 1290 | 1563 | 1849 | 1249 | 1323 | 2 | 0 | — | — |
| refresh_then_chart | warm | 20 | 251 | 827 | 1049 | 133 | 150 | 4 | 0 | < 5 s | yes |
| open | cold | 20 | 217 | 659 | 997 | 50 | 83 | 1 | 0 | — | — |
| pivot_2r1c_month_2v | cold | 20 | 2035 | 2895 | 3749 | 2018 | 2509 | 3 | 0 | (target is warm) | — |
| pivot_rerun_cache | cold | 20 | 58 | 590 | 620 | 41 | 50 | 2 | 0 | < 100 ms | **no** |
| pivot_1dim | cold | 20 | 440 | 888 | 1074 | 426 | 490 | 3 | 0 | — | — |
| pivot_3metrics | cold | 20 | 855 | 1636 | 1872 | 826 | 952 | 3 | 0 | — | — |
| pivot_3metrics_distinct | cold | 20 | — | — | — | — | — | — | 20 (500: internal error) | — | **no** |
| chart | cold | 20 | 405 | 430 | 1946 | 234 | 271 | 3 | 0 | — | — |
| drill | cold | 20 | 39 | 135 | 516 | 18 | 21 | 1 | 0 | — | — |
| drill_open | cold | 20 | 77 | 98 | 234 | 17 | 24 | 1 | 0 | — | — |
| refresh | cold | 20 | 75 | 465 | 515 | 32 | 37 | 2 | 0 | — | — |
| chart_after_refresh | cold | 20 | 180 | 467 | 520 | 174 | 216 | 4 | 0 | — | — |
| pivot_after_refresh | cold | 20 | 1281 | 1467 | 1857 | 1247 | 1426 | 2 | 0 | — | — |
| refresh_then_chart | cold | 20 | 253 | 639 | 1035 | 174 | 216 | 4 | 0 | < 5 s | yes |

## Run 2 (warm only, 20 rounds, 12:54–12:57, host load up to 27)

| Case | Mode | n | p50 ms | p95 ms | max ms | engine p50 ms | engine p95 ms | queries/run | errors | §11 target | Pass |
|---|---|---|---|---|---|---|---|---|---|---|---|
| open | warm | 20 | 64 | 478 | 614 | 24 | 49 | 2 | 0 | — | — |
| pivot_2r1c_month_2v | warm | 20 | 1286 | 2627 | 2687 | 1283 | 2474 | 4 | 0 | < 5 s warm p95 | yes |
| pivot_rerun_cache | warm | 20 | 43 | 514 | 614 | 25 | 39 | 2 | 0 | < 100 ms | **no** |
| pivot_1dim | warm | 20 | 330 | 774 | 1159 | 326 | 655 | 4 | 0 | — | — |
| pivot_3metrics | warm | 20 | 752 | 1617 | 1797 | 737 | 1353 | 3 | 0 | — | — |
| pivot_3metrics_distinct | warm | 20 | — | — | — | — | — | — | 20 (500: internal error) | — | **no** |
| chart | warm | 20 | 220 | 596 | 783 | 192 | 494 | 3 | 0 | — | — |
| drill | warm | 20 | 40 | 90 | 714 | 14 | 27 | 1 | 0 | — | — |
| drill_open | warm | 20 | 56 | 147 | 284 | 15 | 26 | 1 | 0 | — | — |
| refresh | warm | 20 | 52 | 207 | 315 | 23 | 36 | 2 | 0 | — | — |
| chart_after_refresh | warm | 20 | 139 | 297 | 368 | 146 | 277 | 4 | 0 | — | — |
| pivot_after_refresh | warm | 20 | 1227 | 2264 | 2401 | 1202 | 2223 | 2 | 0 | — | — |
| refresh_then_chart | warm | 20 | 189 | 478 | 612 | 146 | 277 | 4 | 0 | < 5 s | yes |

## Cache-hit bench on a quieter host (load 5.6)

One open, one run of the §11 draft (1,380 ms), then 40 re-runs of the same draft: p50 40 ms,
p95 50 ms, max 51 ms, min 28 ms. 20 × `GET workbook` (no engine): p50 16 ms, p95 25 ms.

## Re-measure after the L1 fixes (14:22–14:27)

Code: branch `fix/r5-sheets-s3-l1` at `c146eb338` (from `feat/r5-sheets-s3-be` `ce32e5d53`, with
bug A fixed in `34b71d5d3`): a re-run is served before the column probes, and an engine resource
refusal answers `422 viz_too_heavy`. Same scripts, same fixture (engine `sheets-perf-s3`, Trino 483,
2 GiB, 2 CPU, re-seeded at 14:18), warm, 20 rounds, twice.

The shared demo server runs older code and was not restarted (another bot was running E1 on it), so
this branch ran as a second egret server: the release binary of `c146eb338` in a container on the
demo network (port 18089), on a copy of the demo database (`egret_ds2_l1perf`), with engine
provisioning, Ranger, OIDC, the Iceberg catalog, automations and the workflow worker and scheduler
off. It reached the same `sheets-perf-s3` engine; nothing else on the demo stack was touched.

| Case | Pass A (load 16 → 9) p50 / p95 / max ms | Pass B (load 8 → 5) p50 / p95 / max ms | Run 1 warm p50 / p95 ms | §11 |
|---|---|---|---|---|
| pivot_rerun_cache | 23 / 188 / 474, 0 engine queries | 20 / **29** / 68 | 190 / 674 | < 100 ms: **yes** (pass B); tail under load in pass A |
| pivot_3metrics_distinct | 20 × **422 `viz_too_heavy`** in 430–1,065 ms | 20 × 422 | 20 × 500 | 4xx: **yes** |
| chart (t3, on the pivot) | 27 / 55 / 296 | 19 / 464 / 704 | t4 only (t3 was 400, bug A) | — |
| chart_after_refresh (t3) | 149 / 202 / 223 | 134 / 152 / 304 | t4: 139 / 297 (run 2) | — |
| refresh_then_chart (t3) | 198 / 368 / 394 | 181 / 342 / 376 | t4: 251 / 827 | < 5 s: **yes** |
| pivot_2r1c_month_2v | 1,452 / 1,604 / 1,707 | 1,392 / 1,489 / 2,521 | 1,380 / 1,550 | < 5 s: **yes** |

- **Cache re-run.** A hit makes no engine call any more (the column probes are gone from the hit
  path; the engine part was ~20–25 ms in run 1). What is left is the database work that keeps
  permission and masks checked on every hit (workbook read, session, `source::resolve`, the
  viewer's mask flags, `viz_max_rows`). Pass B's one engine query per re-run in the summary is the
  next step's describe: the script attributes queries within ±50 ms of a step, and the re-runs took
  10–13 ms, less than that 11.8 ms query. The tail in pass A (188, 474 ms) came with the host at
  load 9–16 from other work on the same machine.
- **Count distinct.** The same pivot still does not fit the 2 GiB node (Trino
  `EXCEEDED_LOCAL_MEMORY_LIMIT`), but it now answers `422` with code `viz_too_heavy` and the fixed
  sentence "This pivot needs more memory than the engine allows. Remove a count distinct or add a
  filter." No engine text reaches the client.
- **t3.** The chart on the pivot runs: 20/20 in both passes, 1 engine query.

Raw: `/tmp/egret-lead-share/r5-s3/run2/l1-perf-raw-20261223-142216.jsonl` (pass A),
`/tmp/egret-lead-share/r5-s3/run2/l1-perf-raw-20261223-142453.jsonl` (pass B), and their
`l1-perf-summary-*.md`.

## Raw numbers

Per-sample JSONL (status, ms, engine ms, engine SQL heads) and the summaries:
`/tmp/egret-lead-share/r5-s3/l1-perf-raw-20261223-124444.jsonl` (run 1),
`/tmp/egret-lead-share/r5-s3/l1-perf-raw-20261223-125423.jsonl` (run 2),
`/tmp/egret-lead-share/r5-s3/l1-perf-summary-*.md`.

## Re-run

```
deploy/demo/sheets-e2e/seed-10m-s3.sh            # engine + 10M table + workbook (idempotent)
deploy/demo/sheets-e2e/perf-s3.sh both 20        # warm + cold; or warm|cold N
deploy/demo/sheets-e2e/seed-10m-s3.sh --teardown # workbook, table, schema, engine
```
