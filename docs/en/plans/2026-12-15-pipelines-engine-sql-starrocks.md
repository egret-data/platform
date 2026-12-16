# `EngineSql` StarRocks, what is left (R1.5 G7b, PR 13) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the shipped StarRocks `EngineSql` reachable and safe: lift the project-binding gate for CI, preview and data diff, add a read guard, fix the Trino-only error wording in data diff, use one login per drop, handle column types, and put the live tests into a nightly job.

**Architecture:** Nothing is rewritten. `StarRocksEngineSql` and `AdaptiveEngineSql` (`engine_sql_starrocks.rs`) stay; each task changes one seam of them or of their callers (`projects.rs`, `data_diff.rs`, CI workflow).

**Tech Stack:** Rust (`egret-dbt`, `egret-dbt-api`, `mysql_async`), StarRocks 4.1.x for live tests, React/TypeScript (one small task), GitHub Actions.

**Spec:** `docs/en/specs/2026-12-15-pipelines-engine-sql-starrocks-design.md`. Where this plan and the spec differ, the spec wins; say so in the PR.

Base: `feat/pipelines-engine-sql-starrocks` from `origin/main` `f9267aab`. Roadmap row: PR 13, BE 4 d, QA 1 d, lane B.

## Global Constraints

- Build and test wrapper: `systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- rtk cargo …`, always with a `timeout`. `CARGO_BUILD_JOBS=8`, `CARGO_TARGET_DIR=/home/viethq/.cache/egret-target`. **One Rust build at a time** across all bots.
- Own Postgres container for DB tests (never the shared one) and, for live tests, own StarRocks container `starrocks/allin1-ubuntu:4.1.6` on `127.0.0.1:19030`; remove both at the end of the task.
- TDD: a failing test first, seen failing, then the code. Tests at the **call site** too (preview route, data diff run, CI cleanup), not only the helper (`bot-task-routing.md` section 3a).
- **At least 5 mutations listed per task, plus at least 2 of your own**: change the code, show a test dies, restore. List them in the PR body.
- QA reviews every task. For a parser, SQL guard or authorization change, QA compares with the engine's real lexer (section 3b); Task 3 is written so the evidence is in the PR.
- **Stop after each commit**, report SHA, wait for Lead.
- No generated file by hand (`openapi.json`, `frontend/src/api/generated/**`): regenerate.
- Never push. Conventional Commits, trailer `Co-Authored-By: <your model> <noreply@anthropic.com>`.
- Do not touch the Trino path: its tests stay green and unedited.

## Who does what (`docs/en/guides/bot-task-routing.md`)

DeepSeek bots are Egret Backend DS, Egret Backend DS 2 and Egret Frontend DS; Sonnet bots are Egret Backend and Egret QA. Section 2 keeps on Sonnet from the start: security (parsers, SQL guards, authorization), migrations, multi-module designs, hard-to-reproduce bugs. Section 5: a DS bot gets two rework rounds, then the task moves to Sonnet.

| Task | Content | Owner | Why |
|---|---|---|---|
| 1 | Lift the binding gate for CI, preview, data diff (needs Q1) | **Egret Backend (Sonnet)** | multi-module design and authorization |
| 2 | Capture StarRocks's wording of "missing"; `engine_says_missing` | Backend DS | follows a pattern; brief fixes the approach |
| 3 | Read-only guard and filter check against the real lexer | **Egret Backend (Sonnet)** | SQL guard, security |
| 4 | One login per drop, real limit for data diff | Backend DS | brief fixes the approach |
| 5 | Column types: `cell()` table and skipped complex columns | Backend DS | pattern + live check |
| 6 | Live tests in a nightly job, JWT login test | Backend DS 2 | CI plumbing; brief fixes it. Escalate to Sonnet if the IdP fake needs design |
| 7 | Frontend: project form and capability use (needs Q1) | Frontend DS | |
| 8 | Docs and screenshots | Frontend DS | |
| 9 | Whole-branch checks and roadmap wording | Backend DS | |

## Security flags and Review Focus (for QA)

- Task 1: binding a StarRocks connection must need the same permission as binding a Trino one (`require_bind`), the connection must belong to the workspace, and a connection whose engine is edited later must not slip past `require_supported_engine`.
- Task 3: the guard is checked with the real StarRocks lexer, not by reading the Trino rules; list each rejected word and show the live proof. Bypass attempts: `/*! … */`, `--'`, `#`, backticks, `\'`, `||`, double quoted strings, case, Unicode spaces, `\0`.
- Nothing from the engine (token, host, port, row values, error text past 300 chars) in logs, audit, HTTP bodies, `Debug`.
- Preview still goes through `CallerView`; this PR must not weaken it.

---

## Task 1: Lift the binding gate for CI, preview and data diff

**Owner:** **Egret Backend (Sonnet).** **Blocked by Open question 1.** If Lead says "no", skip Tasks 1, 7, 8's UI part and keep the rest.

**Files:**
- `crates/egret-dbt/src/projects.rs`: `check_engine` ~:195 (allow `starrocks`), `adapter_ready` ~:160, `adapter_capabilities` ~:172; callers in `create` ~:239 and `update` ~:323.
- `crates/egret-dbt/src/store.rs` ~:105: `personal_schema_supported()` stays `trino && ranger_profile`.
- Wherever a Studio session starts (find with `rg "PersonalSchemaUnsupported" crates`): a StarRocks project gets `personal_schema_unsupported` (existing code), never a half-started session.
- `crates/egret-dbt-api/src/types.rs` ~:135-168 (doc text only).
- Tests: `crates/egret-dbt/tests/projects.rs` (~:383, :423, :460 use `adapter_ready`; the StarRocks case there flips to true), the `engine_must_be_a_ranger_trino_connection_of_this_workspace` test named in the comment on `check_engine` (rename to say what it now checks).
- Generated: `openapi.json`, client, only if a doc comment changes.

**Edge cases the tests must cover:**
- Create with a Trino (Ranger) connection: unchanged. Create with a StarRocks connection: ok, `engine_kind: "starrocks"`, `adapter_ready: true`.
- Create with a Postgres, MySQL or unknown engine, a connection of **another workspace**, a missing id: 400 `invalid_input` with the spec message (assert verbatim); the existing "no such connection in this workspace" message stays for the last two.
- Update from Trino to StarRocks and back, on a project that has CI runs, an environment with WAP on (must be refused with `wap_unsupported_engine`, as the deploy path already does) and one without.
- A caller without the bind permission: 403 as today (`require_bind`), for StarRocks too.
- Start a Studio session on a StarRocks project: `personal_schema_unsupported`, no job pod, no schema created.
- Test-connection response for StarRocks and Trino: capabilities exactly as in the spec.
- Engine edited **after** the project exists, from StarRocks to Postgres: preview and CI cleanup answer the existing "SQL is not available for the engine of this project" (`require_supported_engine`), not a panic.
- The audit row of `dbt_project:create` is unchanged in shape.

- [ ] **Step 1:** Read `check_engine`, `require_bind`, the session start path, and the three tests above; write the list of callers in the PR.
- [ ] **Step 2:** Failing tests. **Step 3:** Change the gate. **Step 4:** `fmt`, `clippy -D warnings`, `nextest -p egret-dbt -p egret-dbt-api` (then the full crate once). **Step 5:** Mutations, commit.

**Mutations:**
1. M1: `check_engine` allows any engine kind.
2. M2: `adapter_ready` stays false for StarRocks.
3. M3: `personal_schema_supported` ignores the kind (a StarRocks session starts).
4. M4: `update` skips `check_engine` (the second caller).
5. M5: the engine lookup ignores `workspace_id` (another workspace's connection binds).
6. M6: `write_audit_publish` capability true for StarRocks.
7. Two of your own.

**Commit:** `feat(dbt): allow StarRocks projects for CI, preview and data diff`

---

## Task 2: StarRocks's wording of "missing"

**Owner:** Backend DS.

**Files:**
- `crates/egret-dbt/src/data_diff.rs`: `Eng::select` ~:445-465 (the `does not exist` / `not found` / `cannot be resolved` test), tests ~:1141-1190.
- New in `crates/egret-dbt/src/engine_sql.rs`: `pub(crate) fn engine_says_missing(adapter: Adapter, message: &str) -> bool`.
- `crates/egret-dbt/src/engine_sql_starrocks.rs`: an `#[ignore]` live test that creates nothing and reads `` `no_such_db`.`t` `` and `` `ci_ab12cd34_7`.`no_such_table` `` and `information_schema` of a missing schema, and prints the three messages.

**Approach (fixed):** run the live test once against a real StarRocks, copy the **exact** messages into a table-driven unit test, then write `engine_says_missing` to satisfy it. Do not guess wording. The Trino strings stay as they are.

**Edge cases the tests must cover:**
- Each captured StarRocks message (unknown database, unknown table, table does not exist, catalog does not exist) → `Missing`; lowercase and mixed case.
- A **permission** error (`Access denied`), a timeout, a syntax error, a connection error → `Other` (a denied table must not be read as "the model was removed").
- A message that mentions the word "exists" in another context (`already exists`) → `Other`.
- Call-site: a data diff run where the baseline table is missing on StarRocks yields the same diff note as on Trino (`Missing` branch), using the `Fake` engine with StarRocks wording; and a run where the table is denied yields `Other`.
- Empty message, a multi-line message (only the first line is looked at, like `short()`), a message containing the token (already scrubbed).

- [ ] **Step 1:** Live capture (own container). **Step 2:** Failing tests with the captured text. **Step 3:** The function and its use in `Eng::select`. **Step 4:** `fmt`, `clippy`, `nextest -p egret-dbt data_diff engine_sql`. **Step 5:** Mutations, commit.

**Mutations:**
1. M1: `engine_says_missing` returns true for everything.
2. M2: drop the StarRocks branch (Trino strings only).
3. M3: match `denied` as missing.
4. M4: case-sensitive compare.
5. M5: `Eng::select` ignores the adapter (always Trino strings).
6. Two of your own.

**Commit:** `fix(dbt): data diff recognises StarRocks missing-table errors`

---

## Task 3: Read-only guard on StarRocks `select` and the diff filter

**Owner:** **Egret Backend (Sonnet).** SQL guard: not for DS.

**Files:**
- `crates/egret-dbt/src/engine_sql.rs`: `has_statement_separator` ~:197 and the scanner `scan_for_separator` ~:203 (reuse its literal and comment handling; do not write a second lexer).
- `crates/egret-dbt/src/engine_sql_starrocks.rs`: `select_within` ~:412 and `WapSql::execute` ~:448 (WAP housekeeping statements are `CREATE`/`DROP`, so `execute` keeps its own allow list: only the statement shapes `wap_adopt.rs` builds; read `wap_adopt.rs` before deciding), new `fn is_read(sql: &str) -> Result<(), &'static str>`.
- `crates/egret-dbt/src/data_diff.rs`: `filter_columns` ~:150-219, `RESERVED`, `WORDS` ~:70-140, `safe_filter` ~:222.
- Docs: a short "Measured on StarRocks 4.1.x" comment block above `is_read` listing what was tried.

**Approach (fixed):**
1. On a real StarRocks run each bypass in the list below and record the result in the PR.
2. `is_read`: strip whitespace and comments with the scanner's rules; first word must be `select` or `with`; then scan outside literals for the words in the spec ("Run-time behaviour", read-only guard); refuse with the two messages of the spec; fail closed on anything unterminated.
3. Check `filter_columns` against StarRocks: a filter the allowlist accepts must be a filter StarRocks reads the same way. Concretely test `"x"` (string in StarRocks, identifier in Trino), `a || b` (logical OR in StarRocks), a backslash in a string, `--` and `#`, `date '2026-01-01'`, `interval '1' day` (Trino) vs `interval 1 day` (StarRocks). Where the lexers disagree, **reject on both engines or branch by dialect**; say which in the PR, with the live output.

**Edge cases the tests must cover (each is a test with the verbatim message):**
- Accepted: `SELECT 1`, `select * from t limit 3`, `WITH a AS (SELECT 1) SELECT * FROM a`, leading comment `/* c */ SELECT 1`, a trailing `;`, a `;` inside a string.
- Refused as not a read: `INSERT …`, `DROP TABLE …`, `SET …`, `KILL …`, `SHOW …`, empty, only a comment, `(SELECT 1)` (decide, and test the decision), `\nDROP` after a comment.
- Refused as reaching outside: `SELECT … INTO OUTFILE 's3://…'`, `FROM FILES(…)`, `INTO DUMPFILE`, in lowercase, mixed case, split by a comment (`INTO/**/OUTFILE`), by a newline, and by a tab.
- Words inside a string, an identifier or a comment are **not** refused (`SELECT 'drop table'`, `` SELECT `into` FROM t ``).
- The two readings of `--` (`--'\n; drop`), `#`, `/*! … */` stay as the scanner tests pin them (they must still pass unedited).
- Call-site: preview with a model named `into` or `files`, the data diff with each hostile filter above (the diff must refuse before any connection: assert zero connects on a fake), CI cleanup (drop) unaffected.
- A filter that is fine on Trino and refused on StarRocks (if any) gives a diff note that says why; the Trino result is byte-identical to before.
- Fuzz: a property test (proptest, 2000 cases) that no accepted string contains a refused word outside a literal under the scanner's own reading.

- [ ] **Step 1:** Live bypass table in the PR (query, result, verdict). **Step 2:** Failing tests. **Step 3:** `is_read` and the filter change. **Step 4:** `fmt`, `clippy -D warnings`, `nextest -p egret-dbt`. **Step 5:** Mutations, commit.

**Mutations:**
1. M1: `is_read` skips the first-word check.
2. M2: `INTO` is matched case-sensitively.
3. M3: the word scan also looks inside string literals (false positives) or only outside backticks (false negatives); do both as M3a, M3b.
4. M4: a comment between `INTO` and `OUTFILE` hides it.
5. M5: `select_within` forgets to call `is_read` (call-site test must die).
6. M6: the `||` or `"x"` check in the filter is dropped.
7. M7: `execute` (WAP) runs without its allow list.
8. Two of your own.

**Commit:** `fix(dbt): refuse non-read SQL and unsafe filters on StarRocks`

---

## Task 4: One login per drop, real limit for the diff

**Owner:** Backend DS.

**Files:**
- `crates/egret-dbt/src/engine_sql_starrocks.rs`: `drop_database` ~:304, `run` ~:228, `in_session` ~:252, `select` ~:396, `StarRocksEngineSql::new` limit ~:200.
- `crates/egret-dbt/src/data_diff.rs` `Eng::select` ~:445 (passes its remaining time to `select_within`).
- Tests: unit with a `Session` seam (small trait over "run these statements in order"), the live test ~:1009.

**Approach (fixed):**
1. Introduce `trait Session { async fn exec(&mut self, sql: &str, max_rows: usize) -> Result<Selected, String>; }`, implemented for `mysql_async::Conn` and for a fake in tests. `drop_database` opens **one** connection, runs list tables, list materialized views, then the drop statements, then disconnects.
2. The overall limit for a drop is `self.limit + 1 s per 20 statements`, capped at 600 s; `query_timeout` is set from what is left before each phase.
3. Data diff calls `select_within(…, remaining)`; `select` keeps its 120 s for the other callers.

**Edge cases the tests must cover:**
- A schema with 0, 1 and 500 tables: the number of connections opened is 1, tokens minted is 1.
- A schema with a backtick-named table, a table named like a reserved word, a view, a materialized view, a table of another kind (`SYSTEM VIEW`): the right statement for each (existing `drop_schema_statements` tests stay).
- Failure in the middle (the 3rd drop fails): the rest are not run, the error is the first line scrubbed, the connection is closed (fake counts `disconnect`), and a second run finishes the drop (idempotent).
- Time runs out during phase 2: the error is the timeout message, the connection is closed, no statement runs after the deadline.
- `limit` below 1 s: no connection.
- More than 100 000 tables: error `refusing to drop a schema with more than 100000 tables`, nothing dropped.
- Cancel (drop the future) mid-statement: connection closed.
- Data diff with 600 s left reaches `query_timeout` of 600, with 0 s left does not connect.
- External catalog: materialized-view lookup error is logged and the drop goes on; `default_catalog`: the error is returned (existing behaviour, keep its tests).

- [ ] **Step 1:** Failing tests with the fake. **Step 2:** The seam and the one-connection drop. **Step 3:** The limit change. **Step 4:** `fmt`, `clippy`, `nextest -p egret-dbt`; live test by hand against the own StarRocks container. **Step 5:** Mutations, commit.

**Mutations:**
1. M1: open a connection per phase again (token count 3).
2. M2: skip the disconnect on the error path.
3. M3: continue after a failed statement.
4. M4: drop the `.max(1)` on `query_timeout`.
5. M5: the 100 000-table check `>` → `>=` (or removed).
6. M6: the data diff passes the old 120 s.
7. Two of your own.

**Commit:** `refactor(dbt): StarRocks schema drop on one connection and a diff-sized limit`

---

## Task 5: Column types

**Owner:** Backend DS.

**Files:**
- `crates/egret-dbt/src/engine_sql_starrocks.rs`: `cell` ~:137, `type_name` ~:172.
- `crates/egret-dbt/src/data_diff.rs`: the place that builds `cols` for `key_diff_sql` (search `columns(` in `run`, ~:500-700) and the diff note/DTO (`egret-dbt-api`, find `DbtDataDiff`; adding a field means openapi and client regeneration).
- Live test: one table with every type below.

**Approach (fixed):** table-driven unit test of `cell` for each `(ColumnType, My value, expected JSON)`; a live test creates the table, selects it, and asserts the same. For the diff: skip columns whose type the live check shows `<=>` cannot compare; list their names in the diff result as `skipped_columns` (additive field, optional).

**Edge cases the tests must cover:** `TINYINT(1)` / `BOOLEAN` (0/1 as numbers, not strings); `BIGINT` at `i64::MAX` and an unsigned value above it; `LARGEINT` 40 digits (string, no precision loss); `DECIMAL(38,10)` (string, trailing zeros kept); `FLOAT` `NaN` and `inf` (`Null`? decide, test, say so); `DATE`, `DATETIME` around a DST gap (text as the server sent it, no zone change); `VARCHAR` with Unicode, a NUL byte and an invalid UTF-8 byte (lossy, no panic); `JSON`, `ARRAY`, `MAP`, `STRUCT`, `BITMAP`, `HLL`; `NULL` in each; an empty string versus `NULL`; a diff of two tables with a skipped column still counts the other columns correctly; a table whose key is a skipped type fails with the spec message; the Trino diff output is byte-identical.

- [ ] **Step 1:** Live type check (own container) → write down which types fail `<=>`. **Step 2:** Failing tests. **Step 3:** Code. **Step 4:** regenerate openapi/client if a field was added; `fmt`, `clippy`, `nextest -p egret-dbt -p egret-dbt-api`. **Step 5:** Mutations, commit.

**Mutations:**
1. M1: `TINY` returns a string.
2. M2: `LARGEINT` parsed as `f64`.
3. M3: DECIMAL goes through `f64`.
4. M4: the skipped-type list loses `json`.
5. M5: a skipped column is dropped silently (not listed).
6. M6: key column of a skipped type is accepted.
7. Two of your own.

**Commit:** `fix(dbt): StarRocks column types and complex columns in data diff`

---

## Task 6: Live tests in a nightly job

**Owner:** Backend DS 2.

**Files:**
- `.github/workflows/` (new `starrocks-live.yml`, or a job in the nightly `conformance.yml` if the roadmap's workflow exists on `main`; check): service container `starrocks/allin1-ubuntu:4.1.6`, wait for `SELECT 1` on 9030, `EGRET_TEST_STARROCKS=127.0.0.1:19030`, `cargo test -p egret-dbt --lib -- --ignored starrocks_live`, `workflow_dispatch` plus nightly, and PR label `run-conformance`; not per PR.
- `crates/egret-dbt/src/engine_sql_starrocks.rs` live tests ~:964-1128: replace "ignored, self-skip" with the repo's convention: **fail without the instrument unless `EGRET_ALLOW_ENGINE_SKIP` is set** (see the comment in `.github/workflows/ci.yml` ~:236-247).
- New live test: login with a JWT (G7a fake IdP or the spike's token script; **if no fake IdP exists in the repo, stop and ask Lead** (Open question 2)).

**Edge cases the tests must cover:** container not ready (the job waits up to 3 minutes, then fails, not skips); expired token refused; token of another user sees only that user's grants; wrong `tls_cert` refused; `verify: false` refused without the env, accepted with it (already unit tested; add the live one); the job logs contain no token (grep step in the workflow).

- [ ] **Step 1:** Read `ci.yml` and any existing conformance workflow. **Step 2:** Make the live tests fail without an instrument. **Step 3:** Workflow. **Step 4:** Dry run with `act` or a `workflow_dispatch` on a branch **only if Lead allows a push**; otherwise state "not run in CI". **Step 5:** Mutations, commit.

**Mutations:** (1) remove the wait step: the job must fail on a cold container; (2) break `EGRET_TEST_STARROCKS`: tests fail, not skip; (3) print the token in a test: the grep step fails; (4)-(5) your own.

**Commit:** `ci(dbt): nightly StarRocks live tests`

---

## Task 7: Frontend (needs Open question 1)

**Owner:** Frontend DS.

**Files:** find with `rg "adapter_ready|engine_kind|supports Trino" frontend/src`: the project create/edit form (engine select), the capability-driven parts (data diff and preview buttons, WAP toggle), `frontend/src/routes/dbt/...` issue texts; tests under `frontend/src/components/dbt/__tests__/`; Playwright for project create. No generated file by hand.

**Edge cases the tests must cover:** the connection list shows Trino and StarRocks connections, other engines absent or disabled with the reason; a StarRocks project hides or disables personal-schema (Studio) with the existing text, keeps CI, preview and data diff enabled; the WAP toggle is disabled with the `wap_unsupported_engine` text (exists); changing the engine of a project with WAP on shows the server error; `capabilities` absent (old server) falls back to today's behaviour; the 400 message `dbt supports Trino and StarRocks, not <kind>` renders verbatim.

- [ ] Steps: read `frontend/AGENTS.md`, `frontend/CLAUDE.md`; failing vitest; code; Playwright; eslint, `tsc`, vitest, Playwright (all through `rtk`); mutations; commit.

**Mutations:** (1) ignore `capabilities.preview`; (2) show Studio enabled for StarRocks; (3) engine select lists a Postgres connection; (4) drop the verbatim server message; (5) one of the capability flags inverted; (6)-(7) your own.

**Commit:** `feat(frontend): StarRocks connections in the dbt project form`

---

## Task 8: Docs and screenshots

**Owner:** Frontend DS.

- `egret-data/docs` repo, Platform section, dbt pages: "Engines" (Trino and StarRocks; what each supports: Studio sessions, CI, preview, data diff, WAP), StarRocks limits (4.1+, `dbt-starrocks==1.12.3`, TLS required, WAP refused with the reason), data diff skipped column types, the nightly live check. Tables copied from the spec, not from memory.
- Screenshots (only if Task 7 happened): the project form with a StarRocks connection, a CI run with a data diff note listing skipped columns. Use fake data with no real host names.
- Project CLAUDE.md docs rule: tick the Docs box in the PR template.

**Checks:** every capability in the docs table matches `adapter_capabilities`; links resolve; no hostname or token in an image. **Mutations (docs):** one wrong default, one broken link, one of your own; or state "no checker" and rely on QA.

**Commit:** `docs(dbt): StarRocks engine support`

---

## Task 9: Whole-branch checks

**Owner:** Backend DS.

- [ ] `rtk cargo fmt --check`; `clippy --workspace --all-targets -- -D warnings`; `nextest` for the workspace once (wrapper, `timeout`, one build at a time). Trino tests unedited.
- [ ] Frontend (if Task 7): eslint, `tsc`, vitest, Playwright for dbt projects.
- [ ] openapi and generated client regenerate to **no diff**.
- [ ] Live tests by hand against the own StarRocks container, output pasted in the PR.
- [ ] Roadmap wording (Open question 6): G7b line and PR 13 FE column, if Lead agrees.
- [ ] `git log --oneline f9267aab..HEAD`: Conventional Commits, trailers, no push. No secret, no hostname, no scratch file in the diff.
- [ ] Report: SHAs, test counts, what was only run by hand, remaining open questions. Remove Postgres and StarRocks containers and temp dirs; run `rtk gain`.

## Estimate (roadmap: BE 4 d, QA 1 d)

Task 1: 0.75 d; Task 2: 0.5 d; Task 3: 1 d; Task 4: 0.75 d; Task 5: 0.75 d; Task 6: 0.5 d; Task 7: 0.5 d; Task 8: 0.25 d; Task 9: 0.25 d. BE ≈ 4.5 d, FE ≈ 0.75 d (the roadmap has FE "–": changes if Q1 is accepted). QA 1 d is tight with a SQL guard in Task 3; ask for 1.5.

## Self-review

- Spec findings 1 to 6 map to Tasks 1, 2, 3, 4, 4, 5; finding 7 to Task 9.
- Time zone and DST: Task 5 (text round trip), Task 4 (monotonic limits). Timeout: Task 4. Cancel: Task 4. Retry: Task 4 (idempotent drop). Limits: Tasks 3, 4.
- Open questions 1 and 2 block Tasks 1/7 and 6; the others do not block.
