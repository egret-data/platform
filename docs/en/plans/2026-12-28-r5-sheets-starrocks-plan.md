# R5 Egret Sheets on StarRocks: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> TDD: write the test, run it and **paste the red output**, write the code, run it green, commit. Claim done only with
> the command output in the report.

**Goal:** A table on StarRocks works in a workbook like a table on Trino: sort, filter, jump to any row, count, summary,
export, extract, pivots, charts, calculated columns and cell formulas, under the viewer's own row filters and masks.

**Architecture:** One SQL dialect seam serves both engines. Sheets sends StarRocks text statements only, with every value
written by the one escaper, in a session whose settings Egret pins. Reads use the boundary index and windows Trino uses.
Calculated columns keep one compiler; on StarRocks each layer ends in a one-row `UNNEST`, so the engine does not merge
the layers into one expression.

**Tech Stack:** Rust (axum, sqlx, utoipa, `mysql_async`), StarRocks 4.2.0 (`egret-starrocks-allin1:4.2.0-egret.2`),
Trino 483, Iceberg REST catalog, React 19, TypeScript, vitest, Playwright.

**Spec:** `docs/en/specs/2026-12-26-r5-sheets-starrocks-design.md`, approved 2026-12-27. Section numbers below are its.
Where a measurement changed the spec, "What planning changed" says so, and T0 writes it into the spec.

**Owner decisions:** scheduled workbooks may hold StarRocks tables, marked **Live**; a function that cannot give Trino's
result says it is not supported and never shows another number; each finished part opens to everyone at once.

**Code read:** `origin/main` @ `f3eef6f79`. This plan assumes the fixed row order of `batch/backend-small-3`
(`index::total_order`, an ordered first screen) and the typed query failures of `fix/workflow-token-and-login` are merged.

**Start:** after the other Sheets parts, by the owner's order. Only T0 may run before.

## Global Constraints

- **No bound parameters on StarRocks.** Every value goes through `quote_string`, in one renderer.
- Every statement carries the pinned session. A setting that fails stops the read, except `lower_upper_support_utf8`.
- Generated Trino SQL stays byte-identical in every task except where a step says otherwise. Snapshots prove it.
- Nothing runs as the service login but the snapshot id, the schema id and `KILL QUERY` of an id Egret itself holds.
- A refused reader gets 403 `source_forbidden`. A setup fault is never told as missing access.
- No engine text reaches a user. Audit rows and logs hold no cell values, filter values or column names.
- A function whose golden cases differ is refused on StarRocks with one sentence. Never edit an expected value to match.
- A slice removes no behaviour that works today, and opens to everyone when it merges. No switch, no new config key.
- Frontend: `docs/en/frontend-rules.md`; client only through `npm run gen:api`.
- Docs rule: each slice updates `egret-data/docs`, English and Vietnamese, in the same PR group.

## Review Focus

1. **A filter value is `a\'; DROP TABLE t; --`.** Expect one read-only statement and zero rows → T1
   `every_statement_is_exactly_one_read_only_statement`, T6 live `hostile_values_filter_and_change_nothing`.
2. **Two people open the same table, one with a row filter and one with a masked column.** Expect no hidden row or value
   through any function, live and pinned → T6, T11, T13, T17 `two_viewers_*`, run with Ranger before each merge.
3. **A table changed its columns after a refresh point was taken.** Expect the latest data and a sentence, never the old
   columns under the policies of the new ones → T10 `a_pin_needs_the_schema_of_now`.
4. **Twelve calculated columns, each reading the one before.** Expect values, not "expression too complex" → T16
   `a_chain_of_64_layers_plans`.
5. **`=INT([Big])` where Big is 1e20.** StarRocks' `FLOOR` answers 9223372036854775807 without an error. Expect 1e20 → T15
   `no_function_rounds_through_bigint`.

---

## What planning measured

On Egret's all-in-one image 4.2.0 (one node, 4 CPUs, 10 GB), with an Iceberg REST catalog written by Trino 483, and with
`access_control = ranger` fed by a static policy file. All containers and data are deleted.

| Spike | Result | Consequence |
|---|---|---|
| 2 types | Wire metadata is enough: boolean is TINY with length 1 and tinyint has length 4; decimal gives its scale, and length = precision + 4; `LARGEINT` has length 40; arrays, maps and JSON length 60. `information_schema` shows a boolean as `tinyint(1)` and `LARGEINT` as `bigint(20) unsigned` | Types come from the `LIMIT 0` describe Sheets already runs. `information_schema` is read for the declared key only |
| 3 values | 74 expressions compared. 42 gave Trino's answer, most of the others differ only in how a number is written; the rest is in T15 | The table in T15 is the contract of the dialect |
| 4 zones | A `timestamptz` arrives as `DATETIME` in the session zone, and a filter compares in that zone. The two timestamp types cannot be told apart | `time_zone = UTC` is required, not a preference |
| 5 layers | StarRocks merges nested subqueries and CTEs into one expression and refuses more than 10,000 nodes. Our real compiler output, translated word for word, plans **3 to 6** chained columns | "Calculated layers" below |
| 6 index | 10M rows: 0.5 to 1.8 s. 100M rows: 6 to 14 s. First screen in order: 0.05 to 0.09 s at 10M, 0.3 to 0.9 s warm and up to 4.1 s cold at 100M. Window by bounds: 0.06 s and 0.26 s. `OFFSET 90,000,000`: 23 s | The exit targets are within reach. The first screen is ordered on StarRocks too |
| 7 pins | A filter or mask added after the pin holds at the old snapshot, also in a subquery and a count. Ranger policies name columns, so a pin needs the schema of now | Pins are allowed under the rule in "Pins" |
| 8 change mark | A reader with `SELECT` may read `VISIBLE_VERSION_TIME`; it moves within a second of an insert or a delete. Without a grant the answer is `NULL` | The change mark is used |
| 9 CI memory | Not measured with the golden suite. The container used 1.5 GB idle and 5.5 GB with 100M rows loaded | T20 measures it |

Also seen: StarRocks showed a Trino write 10 to 25 s later. The `$history` table and the data were always behind
together, so a session agrees with itself.

## What planning changed

| # | Spec | Now | Why |
|---|---|---|---|
| C1 | §5.3: first page unordered, asked again in order when the user scrolls | Always ordered, as on Trino | It is cheap on StarRocks, and rows never move |
| C2 | §5.2: types from `information_schema.columns` for tables | Wire metadata for every source | One way for tables, views and SQL |
| C3 | §4.3: "limits from spike 5" | A barrier between layers, and a node budget | Without it four calculated columns can break a table |
| C4 | §6.1: a pin needs equal column names and types | Also an equal schema id | Names and types do not identify a column |
| C5 | §7.3: `enable_spill` for large indexes | A memory limit per build as well, and "too large" when it is hit | With a 1 GB limit spill did not save a five-column key at 10M rows. At 100M rows one build failed without a limit and passed with 6 GB and spill |

---

## Design

### The dialect seam

```rust
// egret-query-api/src/text.rs — the only place that writes a value into SQL text
pub fn render_text(engine: Engine, sql: &str, params: &[Param]) -> Result<String, RenderError>;
// RenderError: CountMismatch | EndsInsideText | Unsupported(&'static str)

// egret-query-api/src/port.rs
pub enum SessionProfile { Read { timeout: Duration }, IndexBuild { timeout: Duration, mem_limit: u64 } }
async fn execute_text_as(&self, ws: Uuid, database_id: Uuid, principal: UserId, sql: &str,
                         profile: SessionProfile, limits: Limits) -> Result<TextResult, Error>;
// default: refuses. Trino: execute_as. TextResult = TabularResult + settings_ignored: Vec<&'static str>

// egret-sheets/src/dialect.rs — reads; the formula crate has its own trait (T14)
pub trait ReadDialect: Send + Sync {
    fn ident(&self, name: &str) -> String;
    fn literal(&self, v: &Literal) -> Result<String, SeekError>;
    fn page(&self, offset: u64, limit: u32) -> String;
    fn like(&self, column: &str) -> String;            // the pattern's escape is always `\`
    fn orderable(&self, ty: &str) -> bool;
    fn text_of(&self, column: &str) -> String;
}
pub fn dialect(engine: Engine) -> &'static dyn ReadDialect;
```

`Engine::Trino` may appear in `egret-sheets/src` outside tests only in the files of an allow list. A test reads the
sources and fails on a new one. Each task shortens the list; T23 leaves `source.rs` and `dialect.rs`.

### Calculated layers on StarRocks

Measured with the SQL of today's compiler, `=IF([p]>10,[p]-1,[p]+1)` in a chain:

| Form | Deepest chain that plans | 10M rows, 12 layers |
|---|---|---|
| Nested subqueries or CTEs | 3 (6 for `+1`) | — |
| `LIMIT` or `ORDER BY` between layers | no better | — |
| `row_number() OVER ()` between layers | about 39 | not used: runs in one place |
| One lambda over a struct | 64, but any read of a single field expands it again | 80 s for 6 layers once fields were split |
| **`UNNEST` of one-element arrays** | **64, every formula tried** | **5.1 s** |

```sql
SELECT t.id, u.`c0__v`, u.`c0__e`
FROM (SELECT t.*, <value> AS `c0__v`, <error> AS `c0__e` FROM (…) t) t,
     UNNEST([t.`c0__v`], [t.`c0__e`]) AS u(`c0__v`, `c0__e`)
```

- One element in, one row out: 10M rows stayed 10M. Filters on table columns still reach the scan. A 500-row window
  over 12 layers took 0.15 s; the same window **sorted by the last calculated column** took 12 s, so it goes through the
  index and its "building" answer.
- Row filters and masks held through it, checked with Ranger.
- The barrier is written after every layer. Every second layer was not faster.
- One formula alone can pass 10,000 nodes. The compiler counts nodes and refuses above 8,000 with the existing
  `too_large` error of that column; the other columns keep working.
- A list in a filter or a `CASE` holds at most 10,000 entries. The compiler and the filter check stop at 9,000.

### Pins

A StarRocks table is read at a snapshot only when **all** hold. Otherwise the latest data is read, with
`point_schema_changed` when a point asked for the older one.

1. The table is an Iceberg table, and the viewer's own `describe` of the table **as it is now** succeeded.
2. `describe` at the snapshot returns the same names and types in the same order.
3. In `` `t$metadata_log_entries` ``, read by the service login, the pinned snapshot and the newest one have the same
   `latest_schema_id`.
4. For a viewer whose mask answer is not "no column masked" (`mask::flags`), the newest snapshot has exactly one entry
   there: nothing about the table changed after its last write.

Rule 4 also ends pins after table maintenance until the next write. That costs those viewers a **Live** mark, not data.
The id is written as a `BIGINT`; the engine refuses a small literal with other words than for a snapshot that is gone.
The words for "gone" are `Iceberg snapshot ID does not exists` on both engines. StarRocks can keep serving an expired
snapshot from its cache; that is still the data the session names.

### API contract (frozen by T4)

No new route and no new request field.

| Item | Change |
|---|---|
| `TabWarningCode` | + `ascii_case_only`, + `point_schema_changed` |
| `live_source` | Sent for every live table of a workbook that has a refresh policy **or refreshes on open** |
| `ObjectHeader.pinned`, `OpenTabResponse.pinned` | Unchanged. `false` drives the **Live** mark |
| `FunctionInfo` | + `unavailable_on: ["starrocks"]`, skipped when empty |
| `ColumnMeta`, `Cell` | Unchanged. StarRocks booleans become `b`; decimals keep every digit |
| `unsupported_engine` | Stays until T23, then leaves the descriptions of routes that can no longer answer it |

| Code or place | Sentence |
|---|---|
| `ascii_case_only` | This StarRocks server changes the case of A–Z only, so text with accents may not match. |
| `point_schema_changed` | The columns of {object} changed since {time}. Showing the latest data. |
| Live mark, tooltip | Shows the latest data. Rows can change while you scroll. |
| Refresh dialog | These tables always show the latest data: {names}. |
| Function on StarRocks | {FUNCTION} is not available for tables on StarRocks. |
| Source with a hint, 400 `invalid_input` | optimizer hints are not allowed in sheet sources |

---

## Tasks

| Task | Slice | Bot | Size | Needs |
|---|---|---|---|---|
| T0 Correct the spec (C1 to C5) | — | Egret Backend | S | none; may run now |
| T1 Text renderer, session profile, port verb | R0 | Egret Backend | M | start of the phase |
| T2 Types from the wire, typed engine errors | R0 | Egret Backend DS | M | T1 |
| T3 Hints refused at every read | R0 | Egret Backend DS | S | T1 |
| T4 Contract | R1 | Egret Backend | S | T2 |
| T5 Read dialect, Trino text unchanged | R1 | Egret Backend DS | M | T1 |
| T6 Open the reads | R1 | Egret Backend | L | T2 to T5 |
| T7 Cancel an index build | R1 | Egret Backend DS 2 | S | T6 |
| T8 Live mark and refresh dialog | R1 | Egret Frontend | S | T4 |
| T9 Row stream, export, extract, row comments | R2 | Egret Backend DS 2 | M | T6 |
| T10 Pins | R3 | Egret Backend | M | T6 |
| T11 Refresh points and change mark | R3 | Egret Backend | M | T10 |
| T12 Pivots and charts: engine and blanks | R4 | Egret Backend DS | M | T6 |
| T13 Drill, dashboards, pivots in cells, colour rules | R4 | Egret Backend DS | M | T12; after T11 if possible |
| T14 Formula dialect, Trino text unchanged | R5a | Egret Backend | M | T1 |
| T15 Row functions and the StarRocks goldens | R5b | Egret Backend DS | L | T14 |
| T16 Layers, whole-column, conditional, lookup | R5c | Egret Backend | L | T15 |
| T17 Formulas in cells, formula check, pivots over formulas | R5d, R5e | Egret Backend DS | M | T16, T13 |
| T18 Function list and messages | R5 | Egret Frontend DS | S | T4, T15 |
| T19 End-to-end seed and tests | R6 | Egret Backend DS 2, then Egret Frontend DS | M | T17, T18 |
| T20 CI job | R6 | Egret Backend DS 2 | S | T15 |
| T21 Performance | R6 | Egret Backend DS 2 | S | T17 |
| T22 Docs | each slice | Egret Frontend DS | M | with each slice |
| T23 Exit review | R6 | Egret QA, then Lead | M | all |

**Order of PRs.** R0 (T1, T2, T3) → R1 (T4 → T5 → T6 → T7, T8) → then R2 (T9), R3 (T10, T11) and T14 side by side → R4
(T12, T13) → R5 (T15 → T16 → T17, T18) → R6. T20 follows T15, so the goldens guard R5c. One PR per slice; R5 is three
(T14; T15 with T18; T16 with T17).

**Files that must not overlap.** `dto.rs`, `openapi.json` and the generated client: T4 alone. `seek.rs`, `filters.rs`,
`window.rs`, `deep.rs`: T5, then T6. `source.rs`, `refresh/point.rs`: T3, then T10, T11. `compile_*.rs`, `criteria.rs`,
`lookup.rs`: T14, then T15, T16. `connector/starrocks.rs`: T1, then T2, T7, T9.

**Security review** before merge: T1, T3, T6, T7, T10, T16.

Rules for every task:

- Paste the red output. Run the listed mutations plus **at least two of your own**, each reported as killed or survived.
- Edge cases in a task are tests, not suggestions.
- Live tests use a StarRocks container of the task's own, never `egret-dev-*`, `egret-demo-*` or `mb-starrocks-*`.
- `two_viewers_*` tests need Ranger. Run them before the merge of R1, R3, R4 and R5 with the policy stub of T6, and put
  the log in the PR.
- The report ends with "Đã dọn" and `df -h /`.

**Gates.** Backend: `egret-build rust cargo +1.101.0 clippy --workspace --all-targets --locked -- -D warnings`;
`cargo fmt --all --check`; `cargo nextest run -p egret-sheets -p egret-sheets-formula -p egret-query -p egret-query-api`;
`committed_openapi_json_is_current`. Frontend: `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`. Each Rust
task uses its own `CARGO_TARGET_DIR`.

### T0 — Correct the spec (Egret Backend)

- [ ] Write C1 to C5 and the results of spikes 2 to 8 into the spec; mark spikes 2, 4, 5, 6 and 8 closed, 3 and 7
  measured with the open rest named, 9 open. Docs only, so no test. Commit `docs(sheets): StarRocks spec after planning`.

### T1 — Text renderer, session profile, port verb (Egret Backend)

**Files:** create `crates/egret-query-api/src/text.rs`; modify `egret-query-api/src/{lib,port}.rs`,
`egret-query/src/execution/{port_impl.rs,connector/{mod,starrocks}.rs}`; tests `egret-query-api/tests/text_injection.rs`,
`egret-query/tests/connector_starrocks_session.rs`.

**Consumes:** `quote_string`, `lift_engine::inline` (its rules move here), `EngineError::{Impersonation, AuthFailed}`.
**Produces:** `render_text`, `SessionProfile`, `execute_text_as` as above.

- [ ] **Step 1: failing tests without an engine.**

```rust
#[test]
fn every_statement_is_exactly_one_read_only_statement() {
    for value in ["a'; DROP TABLE t; --", r"\", r"\'", r"a\'; KILL 1; --", "a;b", "`", "\"", "?", "/*+ x */", "\0"] {
        let sql = render_text(Engine::StarRocks, "SELECT `a` FROM t WHERE `a` = ?", &[Param::Str(value.into())]).unwrap();
        assert_eq!(check_read_only(&sql, EngineDialect::StarRocks), Ok(()), "{value:?} -> {sql}");
        assert_eq!(statement_count(&sql), 1, "{value:?} -> {sql}");
    }
}
```

  Also: `a_question_mark_in_text_or_a_name_is_no_placeholder` (`'?'`, `"?"`, `` `?` ``, `\'?`, comments);
  `too_few_and_too_many_values_are_refused`; `sql_that_ends_inside_text_is_refused`; `trino_text_is_what_inline_wrote`
  (snapshot of today's lift statements); `floats_keep_their_value` (`1e308`, `0.1`, `-0.0`; NaN and infinity refused).
- [ ] **Step 2: failing live tests.** `the_session_is_what_egret_pinned`: with the server set to
  `sql_select_limit = 3`, `sql_dialect = trino`, `sql_mode = ALLOW_THROW_EXCEPTION` and `time_zone = +07:00`, a read
  returns every row, `'a\\b'` has 3 characters, `CAST('x' AS DOUBLE)` is NULL and `UPPER('hà')` is `HÀ`.
  `a_setting_the_server_does_not_know_is_reported`; `a_refused_setting_stops_the_read`;
  `settings_are_made_after_the_switch_to_the_person` (query log order); `the_verb_takes_no_parameters`.
- [ ] **Step 3: run red, then write the code.** Order inside a connection: login, `EXECUTE AS`, one `SET` per setting,
  the statement. Login, switch and `SET` errors keep types of their own.
- [ ] **Step 4:** a wrapper around the port in Sheets' tests fails when a StarRocks connection gets a call with
  parameters (`no_parameters_on_starrocks`). It stays for all later tasks.
- [ ] **Step 5:** security review, gate, commit `feat(query): run one text statement in a pinned StarRocks session`.

**Edge cases:** a value of 1 MB; four-byte characters; a statement over `max_allowed_packet` (32 MB) answers "too large",
not "connection lost". **Mutations:** double only `'`; count a `?` inside backticks; `SET` before `EXECUTE AS`; ignore a
failed `time_zone`.

### T2 — Types from the wire, typed engine errors (Egret Backend DS)

**Files:** `connector/starrocks.rs` (`coltype_name`), `execution/{error,port_impl}.rs`, `window.rs`, `calc.rs`
(`sql_type`), `lift_engine.rs` (type names); tests `connector_starrocks.rs`, `port_viz_error.rs`.

- [ ] **Step 1: failing tests.** `starrocks_types_are_complete`: one row with each type gives `decimal(20,4)`,
  `decimal(60,2)`, `boolean`, `tinyint`, `largeint`, `datetime`, `char`, `varchar`, `varbinary`, `float`, and `string` for
  arrays, maps, structs and JSON; the same through `describe` and `execute`, for an internal table, a view, an Iceberg
  table and a query. `a_boolean_is_true_not_1` (cell `{ "t": "b" }`); `datetime_and_decimal_are_formula_types`;
  `largeint_keeps_every_digit`.
- [ ] **Step 2: failing error tests** by number, never by words: 5502 missing table, 5501 missing database, 5203 and 5204
  refused, timeout, memory limit (`Memory of … exceed limit` is 1064, so match the number **and** the phrase, in one
  place), expression too complex (1064, same rule). Each maps to the kind Trino's twin has.
- [ ] **Step 3:** run red, write, gate, commit `feat(query): complete StarRocks types and error kinds`.

**Edge cases:** a decimal of 76 digits; a column named `Decimal`; an empty result; SQL Lab and Explore now show
`decimal(20,4)` where they showed `decimal`: check their snapshots. **Mutations:** precision = length; boolean without
the length check; a memory error stays `InvalidInput`.

### T3 — Hints refused at every read (Egret Backend DS)

**Files:** `source.rs`, `egret-apps/src/readonly.rs`; test `crates/egret-sheets/tests/sr_sources.rs`.

- [ ] **Step 1: failing tests.** `a_hint_is_refused_on_save_and_on_read` for SQL, a saved query and a virtual dataset that
  gained the hint **after** the workbook was saved; `a_hint_like_text_is_text` (`'/*+ x */'`);
  `trino_sources_are_as_before`.
- [ ] **Step 2:** run red, write, gate, commit `fix(sheets): refuse optimizer hints in StarRocks sources`.

**Mutations:** check on save only; look for `/*+` in the whole text including strings.

### T4 — Contract (Egret Backend)

**Files:** `dto.rs`, route descriptions, `openapi.json`, generated client; test `tests/sr_contract_dto.rs`.

- [ ] Failing round-trip tests of each row in the contract table; `old_responses_are_unchanged` against stored fixtures;
  `unavailable_on_is_skipped_when_empty`. Run red, add the types, `npm run gen:api`, gate with
  `committed_openapi_json_is_current` and `npx tsc -b`. Commit `feat(sheets): contract for StarRocks tables`. **Frozen:** a
  later change needs the Lead.

### T5 — Read dialect, Trino text unchanged (Egret Backend DS)

**Files:** create `crates/egret-sheets/src/dialect.rs`; modify `seek.rs`, `filters.rs`, `window.rs`, `deep.rs`,
`summary.rs`, `edge.rs`, `routes_export.rs`, `extract/plan.rs`, `cond_view.rs`; tests in each file.

- [ ] **Step 1:** snapshot every Trino statement the current tests build (`tests/snapshots/trino/*.sql`). They must not
  change in this task.
- [ ] **Step 2: failing tests for StarRocks text:** names in backticks with `` ` `` doubled; `LIMIT n OFFSET m`;
  `DATETIME '…'` with microseconds; doubles as `CAST('…' AS DOUBLE)`; text through `quote_string`; `NULLS LAST` on every
  key; `LIKE` without `ESCAPE`; binary, `struct`, `variant`, `hll`, `bitmap`, `percentile`, `json`, `map`, `array` not
  orderable; decimals over 38 digits not sortable.
- [ ] **Step 3:** `no_double_quoted_name_reaches_starrocks`: `"name"` is a constant string there, so a filter would
  quietly return all rows or none. Build every read statement with a column named `a"b` and parse it.
- [ ] **Step 4:** run red, write, start the allow-list test for `Engine::Trino`, gate, commit
  `refactor(sheets): one dialect for reads`.

**Mutations:** Trino's page clause on StarRocks; no `NULLS LAST`; a double written bare.

### T6 — Open the reads (Egret Backend)

**Files:** `routes_workbook.rs` (the three engine gates), `deep.rs`, `index.rs`, `count.rs`, `summary.rs`, `edge.rs`,
`calc.rs` (sentence per column); create `tests/sr_reads.rs`, `tests/sr_reads_live.rs`,
`tests/support/{starrocks.rs,ranger_stub.rs}`.

**Interfaces — produces:** `pub async fn declared_key(...) -> Option<Vec<String>>` from
`information_schema.columns` (`COLUMN_KEY = 'PRI'`), read as the viewer; `tie_key` returns it before any probe.
`total_order` accepts a key of several columns.

- [ ] **Step 1: failing tests with a fake engine:** each gate answers rows; `the_first_screen_is_ordered_on_both_engines`;
  `a_declared_key_needs_no_probe`; `a_key_of_two_columns_cuts_the_order_after_the_second`;
  `a_table_with_a_calculated_column_shows_its_rows_and_one_sentence_in_that_column`.
- [ ] **Step 2: failing live tests:** `a_full_scroll_shows_every_row_once` on 200,000 rows in 8 buckets, with a declared
  key, without any key, with ties, blanks and a descending sort, compared with one full `ORDER BY`;
  `count_summary_and_edge_agree_with_the_rows`; `hostile_values_filter_and_change_nothing`; `a_filter_on_a_semicolon_works`;
  `a_refused_reader_is_403_on_every_route`; `a_login_without_impersonate_is_a_setup_fault`.
- [ ] **Step 3: two viewers.** `ranger_stub.rs` serves one policy file in Ranger's download format from the test
  process, with the service definition in `egret-policy/src/service-defs/starrocks.json`; the container starts with
  `access_control = ranger`. `two_viewers_reads`: a row filter and a mask through open, window, count, summary, edge,
  sort by the masked column and filter on it.
- [ ] **Step 4: index build.** Session profile `IndexBuild`: spill on, memory limit a quarter of what the server allows one
  query, at least 1 GB. A memory error answers `window_build_too_large`. The index key gains the engine.
- [ ] **Step 5:** run red, write, security review, gate, commit `feat(sheets): sort, filter and scroll StarRocks tables`.

**Edge cases:** an empty table; 1 row; exactly 500 and 501 rows; a table dropped while scrolling; a column named
`group`; a view over a table the viewer may not read; `window_max_rows` below 500. **Mutations:** keep the first screen
unordered; take the key from another person's cache; quote with `"`; treat `NULL` as first; drop the engine from the key.

### T7 — Cancel an index build (Egret Backend DS 2)

**Files:** `connector/starrocks.rs`, `execution/tracked.rs`, `deep.rs`; test `tests/sr_cancel_live.rs`.

- [ ] **Step 1: failing tests:** `cancel_stops_the_query_on_the_engine` (the process list, read as root, no longer has
  it); `another_person_cannot_cancel_it`; `an_id_in_a_request_is_ignored`; `a_finished_build_is_not_killed_by_reuse`: the
  id is dropped when the statement ends.
- [ ] **Step 2:** keep the connection id beside workspace, user and connection; send `KILL QUERY` from a second connection
  with the same login, through a verb of its own that takes no text. The check that keeps such statements out of people's
  SQL stays as it is.
- [ ] **Step 3:** run red, write, security review, gate, commit `feat(sheets): cancel a StarRocks index build`.

**Mutations:** look the id up without the user; keep the id after the end; let the id come from the body.

### T8 — Live mark and refresh dialog (Egret Frontend)

**Files:** `objects/{TableObject,ObjectLayer}.tsx`, `objects/useTableSource.ts`, `chrome/StatusBar.tsx`, the refresh
settings dialog, `sheetErrors.ts`; tests beside them.

- [ ] **Step 1: failing tests:** a table with `pinned: false` shows **Live** with the tooltip, on both engines; a pinned
  one does not; the mark is text, not colour alone, and is read out; the dialog lists live tables by name and still
  saves; `point_schema_changed` and `ascii_case_only` show their sentences; no sentence names Trino.
- [ ] **Step 2:** run red, write, gate, commit `feat(sheets): mark tables that always show the latest data`.

`objects/liveTables.ts` is something else (what a table on screen has read), so the new mark takes another name.

**Mutations:** invert `pinned`; block saving a schedule with a live table.

### T9 — Row stream, export, extract, row comments (Egret Backend DS 2)

**Files:** `connector/starrocks.rs`, `port_impl.rs` (`execute_stream_as`), `routes_export.rs`, `extract/plan.rs`,
`collab/row_threads.rs`; tests `tests/sr_export_live.rs`, `connector_starrocks_stream.rs`.

- [ ] **Step 1: failing tests:** `an_export_over_100_000_rows_is_complete`; `the_stream_holds_one_page_not_the_result`
  (peak memory with 1M rows under 200 MB); `dropping_the_reader_stops_the_query`; `the_workspace_limit_is_kept`;
  `an_error_in_the_middle_is_an_error_not_a_short_file`.
- [ ] **Step 2: failing tests:** `two_people_extract_their_own_rows` on StarRocks; `rows_come_in_the_order_of_the_screen`;
  `a_comment_finds_its_row_again` with a declared key; decimals and `LARGEINT` keep every digit in CSV and Excel.
- [ ] **Step 3:** run red, write, gate, commit `feat(sheets): export and extract StarRocks tables`.

**Mutations:** the stream ends quietly on an error; export without the order; the row limit off by one.

### T10 — Pins (Egret Backend)

**Files:** `source.rs`, `egret-query-api/src/port.rs`, `port_impl.rs` (`current_snapshot_as_service`), `session.rs`,
`routes_workbook.rs`; tests `tests/sr_pins.rs`, `tests/sr_pins_live.rs`.

**Interfaces — produces:**
```rust
pub struct SnapshotFacts { pub id: i64, pub schema_id: i64, pub newest_schema_id: i64, pub untouched_since: bool }
async fn snapshot_facts_as_service(&self, …) -> Result<Option<SnapshotFacts>, Error>;
fn pin_allowed(now: &[ColumnMeta], then: &[ColumnMeta], f: &SnapshotFacts, masks: &[Option<bool>]) -> bool;
```

- [ ] **Step 1: failing unit tests** of `pin_allowed`: one test per rule in "Pins", each failing alone; unknown mask state
  counts as masked.
- [ ] **Step 2: failing live tests with Ranger:** `a_pin_needs_the_schema_of_now` for a column added, dropped, renamed,
  and two columns that exchanged names, each with and without data written afterwards; `a_policy_added_after_the_pin_holds`
  for a filter and a mask, in window, count, summary and a subquery; `two_viewers_pinned`.
- [ ] **Step 3: failing tests:** `the_reader_is_asked_before_the_service`; `keys_name_the_connection`
  (`starrocks:<database id>:c.s.t`; Trino keys and old sessions unchanged); `an_expired_snapshot_says_so`;
  `an_unknown_engine_error_is_an_error`; `the_id_is_a_bigint`; `a_table_written_by_trino_a_second_ago_opens`.
- [ ] **Step 4:** run red, write, security review, gate, commit `feat(sheets): hold Iceberg tables on StarRocks`.

If any test of step 2 cannot be made green, R3 stops and StarRocks stays live. That is a complete product (§6.2).

**Mutations:** drop each rule of `pin_allowed` in turn; read facts as the viewer; swap `schema_id` and
`newest_schema_id`.

### T11 — Refresh points and change mark (Egret Backend)

**Files:** `refresh/point.rs`, `index.rs`; tests `tests/sr_refresh_live.rs`.

- [ ] **Step 1: failing tests:** `everyone_sees_the_point`; `a_mixed_workbook_freezes_iceberg_and_marks_the_rest_live`;
  `a_schedule_with_live_tables_runs_and_says_which`; `the_run_counts_on_starrocks_too` (the early return at
  `refresh/point.rs:534` goes).
- [ ] **Step 2: failing tests:** `a_load_makes_the_old_index_unusable`: insert, delete and update move the mark;
  `without_the_mark_ten_minutes_stay`; `the_mark_is_never_shown_as_a_pin`.
- [ ] **Step 3:** run red, write, gate, commit `feat(sheets): refresh points for StarRocks`.

**Mutations:** leave the mark out of the index key; report a live table as frozen.

### T12 — Pivots and charts: engine and blanks (Egret Backend DS)

**Files:** `viz/{plan,fields,run,port}.rs`, `egret-bi/src/chartquery.rs` (caller option for blanks); tests
`tests/sr_viz_live.rs`, `s3_viz_plan.rs`.

- [ ] **Step 1: failing tests:** `the_plan_uses_the_engine_of_the_source`; `blanks_come_last_on_both` with a row limit that
  would otherwise change **which** rows appear; `explore_sql_is_unchanged` (snapshots); names quoted by engine; `count_if`.
- [ ] **Step 2: failing live tests:** every aggregate, date unit and pivot total over 100,000 rows gives Trino's answer for
  the same data; `too_heavy_is_too_heavy` for the memory limit and the timeout. Box plot quartiles are compared within
  1 %, because both engines approximate.
- [ ] **Step 3:** run red, write, gate, commit `feat(sheets): pivots and charts on StarRocks`.

**Edge cases:** Monday weeks across a year end; a week that starts in the old year; a decimal sum beyond 38 digits.
**Mutations:** hard-code Trino again; blanks first; sum decimals as doubles.

### T13 — Drill, dashboards, pivots in cells, colour rules (Egret Backend DS)

**Files:** `routes_viz.rs`, `viz/{drill,port}.rs`, `pivot_engine.rs`, `cond_view.rs`; tests `tests/sr_viz_routes_live.rs`.

- [ ] Failing tests: `drill_rows_add_up_to_the_cell` for each date unit, a blank and a total;
  `a_dashboard_tile_of_a_starrocks_table_renders`; `a_pivot_in_cells_fills`; `a_floating_chart_draws`;
  `a_colour_scale_takes_its_ends_from_the_whole_table`, also with NaN, which Trino filters with a function StarRocks does
  not have; `two_viewers_viz`. Run red, write, gate, commit `feat(sheets): drill-through and dashboards on StarRocks`.

**Mutations:** drill without the viewer's filter; colour ends over the visible rows only.

### T14 — Formula dialect, Trino text unchanged (Egret Backend)

**Files:** create `crates/egret-sheets-formula/src/dialect/{mod,trino,starrocks}.rs`; modify `compile_row.rs`,
`compile_fn.rs`, `compile_tab.rs`, `criteria.rs`, `lookup.rs`, `params.rs`, `trino.rs`; test `tests/dialect_seam.rs`.

**Interfaces — produces:** `trait SqlDialect` as in spec §4.2 plus `fn layer(&self, body: Frag, keep: &[String],
new: &[String]) -> Frag` and `fn bool_text(&self, x: &Frag) -> Frag`; `Dialect::StarRocks`.

- [ ] **Step 1:** store the SQL of **every** golden and tab case (`tests/snapshots/trino.sql`, one line per case id with a
  hash). `trino_sql_is_byte_identical` must stay green to the end.
- [ ] **Step 2: failing test** `no_engine_word_outside_the_dialect`: the crate's sources contain no engine function name,
  quote character or `Trino` outside `dialect/`.
- [ ] **Step 3:** move one meaning at a time behind the trait, one commit each. StarRocks methods answer
  `Unsupported` until T15.
- [ ] **Step 4:** gate, commit `refactor(sheets): formulas ask a dialect for each meaning`.

**Mutations:** ignore the dialect argument; let one Trino fragment through a StarRocks compile.

### T15 — Row functions and the StarRocks goldens (Egret Backend DS)

**Files:** `dialect/starrocks.rs`; tests `support/engine.rs`, `golden_starrocks.rs`, `starrocks_edge_values.rs`,
`golden/trino_results.tsv`, `golden/starrocks_known_diffs.tsv`.

What planning measured, and the form each meaning takes:

| Meaning | StarRocks does | Form |
|---|---|---|
| Finite number | Overflow of `POW`, `EXP`, `1e308*10`; `SQRT(-1)`, `LN(0)`, `POW(0,-1)`: NULL or `inf`, where Trino gives infinity or NaN | `COALESCE(ABS(x) <= 1.7976931348623157E308, FALSE)`. The arguments are non-blank first, or a blank would become `#NUM!` |
| Text to number | Same answers as Trino for 13 of 16 spellings tried. `NaN`, `Infinity` and `1e999` are NULL; both ways end in `#VALUE!` | `CAST(… AS DOUBLE)` |
| Round down, up, to a whole number | `FLOOR(1e20)` is 9223372036854775807; `TRUNCATE(1e20, 0)` is right | `TRUNCATE` and a correction of 1, never `FLOOR` or `CEIL` |
| Round | Halves away from zero, negative digits, `1.005` through `DECIMAL(38,12)`: as Trino | Same path |
| Number to text | `100`, `0.1`, `0.0000001`, where Trino writes `1.0E2`, `1.0E-1`, `1.0E-7` | The compiler's own number text, not the engine's. 1e25 and more differ and are listed |
| Boolean to text | `1` | `CASE WHEN x THEN 'TRUE' ELSE 'FALSE' END` |
| Decimal literals | `0.1+0.2` is `0.3`, as decimals | Every number literal is `CAST('…' AS DOUBLE)` |
| Part of a constant text | `SUBSTR('a😀b', 2, 1)` is `?`: the planner computes it and breaks a four-byte character. From a column it is right | The compiler cuts constant text itself; `SUBSTR` only ever reads a column |
| Text length, position, reverse, order, wildcards, patterns | As Trino, with accents, line breaks and `\`, and with four-byte characters read from a column | `CHAR_LENGTH`, `SUBSTR`, `REVERSE`, `LIKE`, `REGEXP` |
| Dates | `DAYS_DIFF`, `SECONDS_DIFF`, `JODATIME_FORMAT` as Trino; the day after 9999-12-31 is NULL, where Trino counts on | A result outside 0001 to 9999 is `#NUM!` on both |
| First of a group, null-safe equal, arrays | `MIN_BY` also as a window, `<=>`, `ARRAY_FILTER`, `ARRAY_MIN`, `ARRAY_AVG` as Trino | As in the spec |

- [ ] **Step 1:** make the runner engine-neutral. The Trino run writes `trino_results.tsv`, each line with the hash of its
  SQL; `golden_starrocks` fails when a hash is stale. Both compare with the golden **and** with each other.
- [ ] **Step 2:** run all row cases red (`Unsupported`), then write the methods, one group at a time: arithmetic,
  rounding, text, logic, dates, `TEXT`.
- [ ] **Step 3: failing tests:** `no_function_rounds_through_bigint` (±1e18, ±1e20, 1e300 through every rounding
  function); `a_blank_is_never_num_error`; `edge_values_agree` for the list in spec §10;
  `a_constant_text_keeps_its_characters` (`=MID("a😀b",2,1)`, `=LEFT`, `=RIGHT`).
- [ ] **Step 4: decide every difference.** A function with one that cannot be fixed goes to `unavailable_on` with the
  failing case, and compiles to "{FUNCTION} is not available for tables on StarRocks." `known_diffs_are_not_stale`: a
  listed case that agrees fails the run.
- [ ] **Step 5:** gate, commit `feat(sheets): row formulas on StarRocks`. The report lists the refused functions.

**Mutations:** use `FLOOR`; write a literal bare; drop `COALESCE` in the finite test; use the engine's boolean text; put a
wrong value in `known_diffs`.

### T16 — Layers, whole-column, conditional, lookup (Egret Backend)

**Files:** `compile_tab.rs`, `criteria.rs`, `lookup.rs`, `dag.rs`, `dialect/starrocks.rs`, `egret-sheets/src/calc.rs`,
`routes_formula.rs`; tests `parity_tab_starrocks.rs`, `tests/sr_calc_live.rs`.

- [ ] **Step 1: failing live tests:** `a_chain_of_64_layers_plans` for `+1`, `/2`, `IF` and `ROUND`;
  `the_barrier_keeps_every_row_once` (1M rows, blanks and errors included); `a_filter_reaches_the_scan` (`EXPLAIN` shows
  the predicate on the table); `a_window_over_12_layers_is_under_a_second` on 10M rows.
- [ ] **Step 2: failing unit tests:** `one_formula_over_8000_nodes_is_too_large_and_the_others_work`;
  `a_criteria_list_over_9000_is_refused`; the node count of the compiler is never below the engine's for 200 generated
  tabs (live, compared with the number in the engine's error).
- [ ] **Step 3:** run the 268 tab cases red, then write layers, totals (`LEFT JOIN … ON TRUE` works: one row, also over an
  empty table), conditional aggregates and lookups. The sort by a calculated column goes through the index.
- [ ] **Step 4: failing tests:** `two_viewers_formulas`: totals, `SUMIF` and lookups see only the viewer's rows, and a
  masked value stays masked through a formula; `a_lookup_answers_the_first_row_on_screen`.
- [ ] **Step 5:** the limits for correlated criteria (`MAX_CORRELATED_*`) were measured on Trino. Measure them on StarRocks
  and set them per engine, with the numbers beside them.
- [ ] **Step 6:** security review, gate, commit `feat(sheets): calculated columns on StarRocks`.

**Edge cases:** a column that reads three earlier ones; two chains that meet; a rename; 100 calculated columns without a
chain; a broken column in the middle. **Mutations:** leave out one barrier; `UNNEST` of an array that can be empty; count
a layer's nodes once; `CROSS JOIN` with a grouped total.

### T17 — Formulas in cells, formula check, pivots over formulas (Egret Backend DS)

**Files:** `lift_engine.rs`, `routes_formula.rs`, `viz/run.rs`; tests `tests/sr_lift_live.rs`.

- [ ] **Step 1:** in **one commit**, remove `engine_refusal` and send every lifted value through `render_text`.
  `the_refusal_and_the_escaper_change_together`: with the old escaping put back, the injection suite fails.
- [ ] **Step 2: failing tests:** `a_cell_formula_reads_a_starrocks_table` for each lifted function; `two_viewers_cells`;
  `the_check_while_typing_gives_the_same_sentence_as_the_save`; `a_pivot_over_a_calculated_column` with errors and blanks;
  a sheet that reads one table on each engine.
- [ ] **Step 3:** run red, write, gate, commit `feat(sheets): cell formulas over StarRocks tables`.

**Mutations:** escape with `''` only; share a lifted value between two people.

### T18 — Function list and messages (Egret Frontend DS)

**Files:** `formula/{Autocomplete.tsx,types.ts}`, function help, `sheetErrors.ts`, `viz/useSheetViz.ts`.

- [ ] Failing tests: in a column of a StarRocks table a function with `unavailable_on` is not suggested and its help says
  so; in a Trino table nothing changes; no sentence says "needs a Trino connection". Run red, write, gate, commit
  `feat(sheets): show which functions a StarRocks table has`.

### T19 — End-to-end seed and tests (Egret Backend DS 2, then Egret Frontend DS)

**Files:** `deploy/demo/sheets-e2e/{seed-sr.sh,teardown-sr.sh,check-no-values-sr.sh}`,
`frontend/tests/e2e/sheets-starrocks-real.spec.ts`.

- [ ] **Step 1:** seed one StarRocks engine of its own, an internal and an Iceberg table with the same 1M rows as the
  Trino one, user A with a row filter and user B with a masked column. Safe to run twice; teardown in a `trap`.
- [ ] **Step 2: scenarios,** each as A and as B: open, sort, filter, jump to the last row, count and summary; the **Live**
  mark on the internal table only; a schedule on a workbook with both; a calculated column, a pivot, a chart, a cell
  formula; export and extract; a refused table says so in one sentence.
- [ ] **Step 3:** `check-no-values-sr.sh` finds no seeded marker in audit rows and logs. Commit
  `test(sheets): StarRocks end to end`.

### T20 — CI job (Egret Backend DS 2)

**Files:** `.github/workflows/sheets-starrocks.yml`, `justfile`.

- [ ] **Step 1:** measure peak memory of the image while the goldens run, with an FE heap of 2 GB and BE limits of 2, 4 and
  6 GB (spike 9). Take the smallest that passes three runs in a row and write the numbers in the workflow.
- [ ] **Step 2:** nightly, on demand and on the label `run-starrocks`; one container by digest; no Trino; the concurrency
  group of `conformance`. `a_missing_engine_fails_the_job`: run it once with a wrong image name and show the red run.
- [ ] **Step 3:** commit `ci(sheets): StarRocks goldens every night`.

### T21 — Performance (Egret Backend DS 2)

- [ ] On 10M rows, 16 columns, one node with 4 CPUs, 20 runs each: first screen, warm jump, cold jump, count, summary, a
  500-row window over 12 calculated columns, a pivot. Targets: p95 under 2 s, a cold jump answers rows or `202` within
  3 s. Repeat at 100M rows as information. Report the table also when a target is missed, and name the cause.

### T22 — Docs (Egret Frontend DS, repo `egret-data/docs`)

| With slice | Pages |
|---|---|
| R1 | Sheets overview and tables: what **Live** means, StarRocks and the first screen; engine versions: 4.1 or newer, Egret's image recommended |
| R2 | Import and export, extract |
| R3 | Refresh: which tables can be held; StarRocks may show a write by another engine some seconds later |
| R4 | Pivots, charts, drill-through |
| R5 | Functions: a StarRocks column, the refused ones with the reason |
| R6 | REST errors, known limitations: remove what now works |

- [ ] English and Vietnamese together; screenshots of the **Live** mark and the refresh dialog; `npm run build` without a
  broken link.

### T23 — Exit review (Egret QA, then Lead)

- [ ] Full gates on the merged result, T19 on the demo stack, `two_viewers_*` with Ranger, all in one report.
- [ ] QA attacks by API: a forged session and a point of another connection; an id to cancel; hostile text in every place a
  value can stand; a hint added to a saved query later.
- [ ] `unsupported_engine` leaves the descriptions it no longer belongs to, and the allow list holds two files.
- [ ] Check each Review Focus item with its named test. Say of anything not run that it was not run.

---

## Not verified in planning

- **Several FEs and several BEs, JWT login, object storage at a distance, a cluster under load.** All measurements come
  from one node on one machine.
- **Real Ranger and Egret's own policy service.** Policies came from a static file with one mask type (null) and simple row
  filters. Hash masks, groups, roles and tags were not tried.
- **The whole golden corpus on StarRocks.** 74 expressions were compared by hand. How many functions will be refused is
  unknown until T15.
- **The generated SQL as a whole.** The layer test used the compiler's real output for chains of one formula, translated
  by a script. Joins, conditional aggregates and lookups between barriers were not run.
- **Memory limits for index builds.** 1 GB failed and 6 GB passed for the cases tried; the values between are open.
- The official StarRocks images and versions 4.1 and 4.3.
- Names of files that other Sheets branches still change. Each task starts by reading its files again.

## Owner questions

None. The three open choices of the spec are decided, and C1 to C5 change how a promise is kept, not the promise.

One effect to know: for a viewer with a masked column, a table is **Live** after its columns or maintenance changed it,
until the next write (rule 4 of "Pins"). Default: accepted, because the other way would need a looser rule.

## Self-review

- **Spec coverage:** §3 row by row → T6 (open, sort, filter, deep rows, count, summary, edge), T9 (export, extract), T11
  (refresh), T16, T17 (formulas), T12, T13 (viz), T7 (cancel). §4 → T14 to T17. §5 → T5, T6. §6 → T8, T10, T11. §7 → T1,
  T3, T7. §8 → T4, T22. §10 → T15, T16, T19, T20. §11 → measured above; the rest in T15, T20.
- **Added since the spec:** row comments (T9) and colour rules (T13) have engine checks on main that the spec did not know.
- **Names** match between the contract, the design and the "produces" blocks. `tie_key` and `total_order` change in T6
  only, and T6 updates every caller, including `extract/plan.rs` and `cond_view.rs`.
- **Order:** no two tasks that run together touch the same file.

## Kế hoạch dọn dẹp

| Việc tạo ra | Ai dọn | Khi nào |
|---|---|---|
| Worktree `wt/sr-<task>`, nhánh `feat/r5-sheets-sr-<task>` | Lead: `git worktree remove`, `git worktree prune`, xoá nhánh | Ngay sau khi PR của task merge |
| Worktree plan `wt/plan-sr`, spec `wt/spec-sheets-starrocks` và hai nhánh | Lead | Khi spec và plan đã vào main |
| `CARGO_TARGET_DIR` riêng của task | Bot chạy task đó | Xong task |
| Container StarRocks, Trino, REST catalog, kho S3, policy stub; network và volume của chúng | Bot chạy task đó, dùng tên `egret-sr-<task>-*` | Xong mỗi lần đo hoặc test |
| Engine, bảng, user, policy của `seed-sr.sh` | `teardown-sr.sh` do bot chạy, QA kiểm lại | Sau mỗi lần chạy |
| Bảng 10M và 100M dòng (T21) | Bot chạy T21 | Ngay sau khi có số đo |

- Trước mỗi task: `df -h /` và `free -g`. Một container StarRocks cần khoảng 6–10 GB RAM; không chạy hai cái cùng lúc.
