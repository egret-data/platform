# `EngineSql` on StarRocks: what is left after #1185 and #1208 (R1.5 G7b, PR 13): design

Status: draft for Lead, 2026-12-15. Plan: `docs/en/plans/2026-12-15-pipelines-engine-sql-starrocks.md`.
Base: branch `feat/pipelines-engine-sql-starrocks`, cut from `origin/main` `f9267aab`.
Roadmap: `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md`, G7b (section 5: "`EngineSql` StarRocks dialect for preview, data diff, CI schema drop, WAP. BE 4") and PR 13 (section 8: BE 4 d, QA 1 d, lane B).

## What exists, what is missing

The roadmap wrote G7b as a task to start. The code on `main` already holds most of it: #1185 (`83cf2680`, "StarRocks adapter and SQL executor for CI, preview and WAP housekeeping") and #1208 (`600857e7`, capabilities and the statement-separator scanner). Plan only what is missing.

| G7b item | State on `f9267aab` | Where |
|---|---|---|
| `EngineSql` for StarRocks over the MySQL port, run-as JWT, TLS always on | **done** (`StarRocksEngineSql`, `opts_from_profile_with`, `verify: false` refused unless `EGRET_DBT_STARROCKS_ALLOW_INSECURE_TLS=1`) | `engine_sql_starrocks.rs` |
| Picks Trino or StarRocks per call | **done** (`AdaptiveEngineSql`, from `query.databases.engine`) | `engine_sql_starrocks.rs` ~:497 |
| CI schema drop | **done**: tables, views and materialized views dropped by kind, then `DROP DATABASE`; `FORCE` only in `default_catalog`; only `ci_<p8>_<n>` and `<schema>__r<n>` | `drop_schema_statements` ~:58, `drop_database` ~:304 |
| Data diff dialect | **done**: backtick quoting, `NOT (a <=> b)`, `information_schema.columns` | `data_diff.rs` `Dialect` ~:226 |
| Preview dialect | **done**: `SELECT * FROM … LIMIT n+1` through `select_within`, server-side `query_timeout` | `preview.rs` ~:436 |
| Server ends a slow statement; capped read does not hang | **done**, live test | `in_session` ~:252 |
| `;` inside a literal or comment, `--`, `#`, `/*! */` | **done** (#1208 scanner, fail closed) | `engine_sql.rs` `has_statement_separator` |
| WAP | **refused by design**: `422 wap_unsupported_engine` (StarRocks has no cross-database rename); `WapSql` on StarRocks only does housekeeping (`execute`, `tables_in`, `drop_wap_schema`) | `wap_deploy.rs` ~:307, `wap_adopt.rs` ~:109 |
| Capability flags in the API (`engine_kind`, `adapter_ready`, `capabilities`) | **done**, StarRocks `adapter_ready = false` | `projects.rs` ~:160 |
| **A StarRocks project can be created** | **no**: `check_engine` refuses anything but Trino with a Ranger profile | `projects.rs` ~:195, `store.rs` ~:107 |
| Live tests run in CI | **no**: three `#[ignore]` tests, run by hand with `EGRET_TEST_STARROCKS`, root user over plain MySQL; the JWT login is not covered | `engine_sql_starrocks.rs` ~:964 |

So the real findings:

1. **Nothing of G7b is reachable.** `check_engine` (`projects.rs:195`) returns "dbt Studio supports Trino, not starrocks", and `personal_schema_supported()` is `kind == "trino" && ranger_profile`. No project can be bound to a StarRocks connection, so CI cleanup, preview and data diff on StarRocks are dead code in production, and milestone M1 ("a StarRocks project builds and previews", roadmap section 9) cannot be met. The comment on `check_engine` says it is on until "the Studio session path and the project form support it". Who flips it, and for what scope, is Open question 1.
2. **Data diff reads Trino error text.** `Eng::select` (`data_diff.rs` ~:445) classifies a failure as `Missing` by `does not exist`, `not found`, `cannot be resolved`. StarRocks words a missing table or database differently (to be captured live, see Task 2), so an added or dropped model may be reported as a plain failure.
3. **No read-only guard on StarRocks `select`.** `select_within` checks only the schema name, the catalog name and the separator. The SQL is built by egret, but `meta.egret.diff.filter` (user text, allowlisted by `filter_columns`) goes into it, and StarRocks has statements and table functions Trino does not (`INTO OUTFILE`, `FILES(`). The allowlist was written against Trino's lexer; StarRocks reads `"x"` as a string, `||` as OR, and `\` as an escape. Task 3 checks this against the real lexer and adds a guard; this is a security task.
4. **One logical operation is three logins.** `drop_database` calls `run` three times (list tables, list materialized views, drop), each one mints a JWT and opens a TLS connection, and the drop list is executed under one 120 s limit regardless of how many tables the schema holds.
5. **Data diff on StarRocks is capped at 120 s per statement** (`select` uses `self.limit`) while the diff allows up to 3600 s (`Eng::select`). Unverified how Trino behaves here; Task 4 measures.
6. **Types.** `cell()` is table-less: `DECIMAL`, `LARGEINT`, `DATE`, `JSON`, `ARRAY`, `BOOLEAN` (reported as `TINY`) have no test. Data diff compares columns with `<=>`, which StarRocks 4.1.6 defines for every type except `BITMAP`, `HLL` and `PERCENTILE` (checked live: `ARRAY`, `MAP`, `STRUCT`, `JSON` compare and a differing value is seen). `information_schema` reports `BOOLEAN` as `tinyint` and `LARGEINT` as `bigint unsigned`.
7. **The roadmap lists "WAP" under G7b.** It is the opposite: refused by design. The roadmap line should say "WAP refused".

## Decision

1. Keep the shipped executor and its API. Do **not** rewrite `StarRocksEngineSql`.
2. PR 13 closes findings 1 to 6 as separate tasks (plan) and fixes the roadmap line (finding 7).
3. WAP on StarRocks stays refused (`wap_unsupported_engine`). Open question 3 only asks whether to write an emulation later.
4. The gate (finding 1) is lifted **for CI, preview and data diff only**: a StarRocks project may be created, its `capabilities` say `personal_schema: false`, `write_audit_publish: false`, `data_diff: true`, `preview: true`, and Studio sessions stay refused with the existing `personal_schema_unsupported`. Open question 1.

## Shared format (BE and FE)

No new route and no migration. Changes to the contract, all additive or a relaxation:

1. `POST /api/ws/{workspace}/dbt/projects` and `PATCH …/projects/{id}`: `engine_database_id` may name a StarRocks connection. The error for any other engine (not `trino`, not `starrocks`) is:
   `engine_database_id: dbt supports Trino and StarRocks, not <kind>` (400 `invalid_input`).
2. `DbtTestConnectionResponse` (`egret-dbt-api/src/types.rs` ~:135-168), for a StarRocks connection:

```json
{ "engine_kind": "starrocks", "adapter_ready": true,
  "capabilities": { "personal_schema": false, "write_audit_publish": false,
                    "data_diff": true, "preview": true } }
```

   `adapter_ready` becomes true for `starrocks`; `capabilities` keep their definitions (derived, not hard-coded, as in `adapter_capabilities`).
3. `DbtProjectDto.engine_kind` unchanged.
4. Error codes that already exist and are reused: `wap_unsupported_engine` (422), `personal_schema_unsupported`, `ci_not_ready`, `preview_failed`, `preview_forbidden`. **No new HTTP code.** Internal engine errors are one-line strings that never leave the server except as the existing generic ones; the exact strings are in the next table because tests assert them.

Engine error strings (`Result<_, String>` of `EngineSql`; these are logged, not returned to the browser):

| Case | Message |
|---|---|
| schema is not an egret name | `refusing to read a schema egret did not name` / `refusing to drop a schema egret did not name` (existing) |
| more than one statement | `refusing a statement with a separator` (existing) |
| **new**: not a read | `refusing a statement that is not a read` |
| **new**: a feature that reads or writes outside the engine | `refusing a statement that reaches outside the engine` |
| **new**: a column type the diff cannot compare | not an error: the column is skipped and listed in `skipped_columns` of the diff note (Task 5) |
| engine unreachable | `engine unreachable: <first line, token removed, 300 chars>` (existing) |
| timeout | `the engine did not finish the statement in time` (existing) |

## Run-time behaviour

- **Identity.** Unchanged (G7a): `mint_service(run_as, ttl = this call's limit)`; the token is the MySQL password over TLS; never in a log, an error, an audit row, or `Debug`. `short()` removes the token from the first line of an engine message.
- **Session reuse (Task 4).** One `drop_schema` is **one** login: list tables, list materialized views, drop, all on one connection, one token, one overall limit (`self.limit` plus 1 s per 20 statements, at most 600 s). A statement that fails stops the rest and reports the first line; because every statement is `IF EXISTS`, a retry after a partial drop is safe, and the test proves it.
- **Limit.** `select` for data diff takes the diff's remaining time (up to the 3600 s the diff already allows); `query_timeout` follows it; a call that has less than 1 s left returns the timeout error without connecting.
- **Missing table or schema.** The data diff treats StarRocks's own wording of "unknown table", "unknown database" and "table does not exist" as `Missing`, through one function `engine_says_missing(adapter, message)` with the Trino strings unchanged. The strings are captured from a real StarRocks (Task 2), not guessed.
- **Read-only guard (Task 3).** `StarRocksEngineSql::select_within` accepts one statement whose first token (after whitespace and comments) is `SELECT` or `WITH`, and refuses `INTO` (outfile or dumpfile), `FILES(`, `OUTFILE`, `LOAD`, `EXPORT`, `INSERT`, `UPDATE`, `DELETE`, `DROP`, `ALTER`, `CREATE`, `SET`, `KILL`, `ADMIN`, `GRANT`, `REVOKE`, `SUBMIT` as a word outside literals and comments (the word list is the scanner's, not a regex on the text). Fail closed on text the scanner cannot close.
- **Complex columns.** On StarRocks the diff skips only columns whose `information_schema.columns.data_type` is `bitmap`, `hll` or `percentile` (the exact list from the live check on 4.1.6; `array`, `map`, `struct` and `json` are compared). A skipped column stays in the model's column list with no changed-row count, so it is never shown as unchanged. A table whose key column is one of them is skipped with reason `error` and the log line `the key column has a type the diff cannot compare`. Trino keeps its own list unchanged.
- **Cancel.** Dropping the future closes the connection; the server ends the statement at `query_timeout` at the latest. No `KILL`.

## Never leaves the process

The JWT, the host, the port, the `tls_cert`, row values of a preview, and the text of a StarRocks error beyond its first 300 characters appear in no audit row, no HTTP error body, no `Debug` print. Preview rows go to the caller only after the existing policy view (`CallerView`) clears them; this PR does not change that. `engine unreachable: …` is logged server side; the browser gets `preview_failed` or `ci_not_ready` as today. A test greps the captured log and the HTTP body of a failing preview for the token, the host and the port.

## Edge cases and error-prone places

These bind the tests (the plan repeats them per task).

- **Catalogs and schemas.** `default_catalog` is internal (`FORCE` spelling); external catalogs (Iceberg, Hive) are not, and `information_schema.materialized_views` may be missing there. A CI schema in an external catalog is dropped table by table without `FORCE`. A catalog or schema whose name has a backtick, a quote, a dash or 64 characters is refused before any connection.
- **Names from the engine.** Table names come from `information_schema`, so every one is quoted with backtick doubling (`bt`); a table named `` a`b `` and one named `x; drop` must produce one statement each.
- **Time zone and DST.** `SET query_timeout` and all limits are seconds of a monotonic clock (`tokio::time`), never a wall-clock difference. Row values that are `DATETIME` or `DATE` are returned as the server's text, unchanged, in the session time zone of the **run-as account**; the diff compares text of two reads in the same session zone, so a DST night changes nothing. Do not add `SET time_zone` or convert. The test pins two `DATETIME` values around a DST gap and shows they round trip as text.
- **Timeout.** Three numbers, the smallest wins: the caller's limit, what is left of the diff's or the CI run's budget, `self.limit` (120 s) for housekeeping. `query_timeout` is always at least 1 s (`.max(1)`), and a call that has no time left does not connect.
- **Cancel.** The connection is disconnected on every path (`let _ = conn.disconnect()`), including the error path; a test counts open connections on the fake server.
- **Retry.** The drop is idempotent (`IF EXISTS`); the engine's own error for a half-dropped schema is not treated as success unless the schema is then absent.
- **Limits.** `max_rows` bounds what is kept (the rest of the result is not read; the connection is closed); a schema with more than 100 000 tables is cut at that and reported as an error, not dropped half.
- **Token expiry.** The JWT lives as long as the call's limit; a drop longer than that fails with the engine's login error, which is scrubbed. Do not refresh a token inside a session.
- **Two engines in one workspace.** `AdaptiveEngineSql` reads the engine of the connection **per call**, so a connection edited from Trino to StarRocks between two calls uses the new executor the next time. The test switches the engine under a live fake.

## Decisions (Lead, 2026-12-15)

Answers to the open questions below; the questions stay for the record.

1. Open the StarRocks binding for CI, preview and data diff. Studio sessions (`personal_schema`) and WAP stay off.
2. No fake IdP in this PR. The real JWT login is left to the nightly conformance suite; Task 6 only adds the nightly live tests, and the JWT live test is a follow-up.
3. WAP on StarRocks stays refused (`422 wap_unsupported_engine`); an emulation is R2.
4. Data diff on StarRocks gets the same 3600 s bound as on Trino.
5. Docs say StarRocks 4.1+.
6. Roadmap: G7b says "WAP refused"; PR 13 FE is 0.5 d.

## Open questions

1. **What does PR 13 unlock?** The gate in `check_engine` is the thing that makes G7b reachable and the roadmap's M1 true. Proposal: allow StarRocks projects for CI, preview and data diff now, keep Studio sessions (`personal_schema`) and WAP off, with the capabilities above. The alternative (leave the gate until Studio sessions work on StarRocks) makes PR 13 mergeable but untestable end to end; the conformance projects `jaffle_shop` and `demo-dwh` need the binding anyway. Needs Lead and PO; Task 1 and Task 7 depend on it.
2. **Who tests the JWT login?** The live tests use `root` over plain MySQL; the real path (`mint_service` JWT, TLS, `authentication_openid_connect_client`) was covered by the G7a spike by hand. Proposal: add a nightly job with a StarRocks 4.1.6 container and a fake IdP for the JWT test (Task 6) and say plainly that it is not a per-PR check. If the fake IdP is too heavy, the fallback is "JWT is covered by the conformance suite nightly".
3. **WAP on StarRocks.** Refused today. Proposal: keep refused and say so in the docs; if wanted later, `ALTER TABLE … SWAP WITH` works only inside one database, so an emulation needs a different publish model: R2.
4. **Data diff cap.** Proposal: the diff's own 3600 s bound applies on StarRocks too (finding 5). If PO wants StarRocks capped lower (it is a shared FE), say what number.
5. **Which StarRocks versions.** Tests and the spike used 4.1.3 to 4.1.6. Proposal: say "4.1+" in the docs; the scanner tests that pin version behaviour (`#`, `/*! */`) carry a comment with the version they were measured on.
6. **Roadmap wording.** Replace "WAP" in G7b with "WAP refused (`wap_unsupported_engine`)" in the roadmap and change PR 13's FE from "–" to 0.5 d if Open question 1 is accepted (project form must offer a StarRocks connection).
