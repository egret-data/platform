# Workflow plugin-host — more JDBC dialects — package #18e Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Admit four lean, open-source, network-only Kestra `2.0.0` JDBC dialects — **mariadb, redshift, vertica, druid** — into the plugin host, by extending `plugin-host/plugins.lock`, regenerating the embedded `catalog.json`, and updating every artifact that enumerates the catalog's classes (count assertions, the Java describe test, the flow-schema export, and the property-treatment census).

**Architecture:** The host admits a fixed jar set named in `plugins.lock` (coord + sha256), fetched/verified by `fetch-plugins.sh`, from which `EgretPluginHost describe` builds `catalog.json`. #18e adds the four dialect jars (each a self-contained fat jar, one lock line) and regenerates the catalog — which grows from 9 to **18** admitted classes and from 3 to **7** excluded `*.Trigger` entries. No new host capability and no Rust logic change (`plugins::lookup`/`type_refusal_in`/handler registration already serve any entry); the work is the lock, the regenerated catalog, and the four places that **enumerate** the catalog's classes: the Rust count assertions, the Java describe test, `kestra-flow-schema.json` (via `trim.py`), and `property-treatment.json`. Admission is **capability-ahead** (proven by parse/validate/dispatch/load, not a live query — no live databases in CI). The four dialects' `*.Trigger` classes auto-exclude (→ `"trigger"`, refused by name via #18c).

**Tech Stack:** Rust (`crates/egret-workflow`) + Java 25 plugin host (Maven). Kestra `2.0.0` `io.kestra.plugin:plugin-jdbc-{mariadb,redshift,vertica,druid}`. Jars from Maven Central. Schema re-export uses the local Kestra `rc13` docker image (README §1) + `trim.py`.

## Global Constraints

- Branch `feat-workflow-18e-more-jdbc-dialects`, **stacked on #18c** (`e16d90ae4`): #18c's `excluded` catalog pipeline is load-bearing. When #18c (PR #939) merges, **rebase onto fresh `main`** before opening the PR. Task 0 recorded BASE `f2fd1cf89`.
- **The admitted set is exactly four dialects — mariadb, redshift, vertica, druid** (user decision: lean OSS network-only). Deferred (do NOT admit): the proprietary-driver dialects (oracle, db2, hana, sybase, actianvector, as400 — licence not reviewed), the embedded-engine dialects (duckdb, sqlite, access — in-process filesystem access + size), the heavy exotic (pinot, arrow-flight, dremio — size), and the mechanically-deferred (clickhouse `describe` NPE, snowflake missing `scripts-exec` dep, rockset/vectorwise no `2.0.0` on Central).
- **Exact lock lines to add** (Task 0 sha256, verified from Maven Central):
  - `io.kestra.plugin:plugin-jdbc-mariadb:2.0.0 3fc347e57f3722b1b91b8398ec36728c06b2b7e64ff68ee74e7f3a12ec10b673`
  - `io.kestra.plugin:plugin-jdbc-redshift:2.0.0 74ef9f7ee26836dd8c78eed9606d59faed68e2846503dc9a46ae538ab6c8a421`
  - `io.kestra.plugin:plugin-jdbc-vertica:2.0.0 958fed4fb15cdfcb4a1aadaedc795183493ceb0493ae05ce8199ef915f207d03`
  - `io.kestra.plugin:plugin-jdbc-druid:2.0.0 c9d8def75c655886d2a5762c4c384e027e2944f811503ba20cb40bffe8f9f5c6`
- **New counts:** catalog classes **9 → 18** (mariadb +2, redshift +2, vertica +3, druid +2 = +9); excluded triggers **3 → 7**. Each dialect's `Query`/`Queries`(/`Batch` for vertica) admitted; each `Trigger` excluded (→ `"trigger"`).
- **Migration-free** — no schema change (lock + generated artifacts only).
- **No new host capability, no Rust logic change.** Do NOT touch `type_refusal`/`type_refusal_in`, the host dispatch gates, or the render/RunContext surface. Only the lock, the generated `catalog.json`, the enumerating artifacts, new tests, and docs.
- **`lockSha256` DOES change** (the lock grows). The `the_committed_catalog_was_generated_from_the_committed_lockfile` test (`plugins/mod.rs:596-607`) recomputes the hash from the committed lock via `include_bytes!`, so it **auto-follows** — no hardcoded hash to edit.
- **Every catalog-enumerating artifact must move together** (Task 0 Concern 1), or its test fails: the Rust count assertions, the Java describe test, `kestra-flow-schema.json` + `trim.py` (`flow_schema.rs::every_accepted_kestra_class_is_backed_by_the_export`), and `property-treatment.json` (`measure.rs::the_committed_property_treatment_is_what_egret_does_today`).
- **Capability-ahead, no live DB.** Admission is proven by parse/validate/dispatch/load + the `*.Trigger` refused by name. No live-database query.
- Exit protocol, refusal codes, and #18c's `excluded`/`type_refusal_in` logic untouched.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo test -p egret-workflow --lib plugins::`; `cargo test -p egret-workflow --test plugins_gate --test runtime --test flow_schema`; the property-treatment test (`cargo test -p egret-workflow <measure test>`); `cargo check -p egret-workflow`. `plugins_gate` is DB-gated — run against the throwaway Postgres `egret-18c-ci-pg` on `postgres://egret:egret@localhost:55435/egret` (up; if gone, spin `postgres:16-alpine`). Java gate: `JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home just test-plugin-host`. Read the real `test result:` / `BUILD SUCCESS` line. No `timeout` (macOS).
- Docs: user-visible changes ride the owed combined #18 docs follow-up (out of scope; Task 3 updates only the in-repo roadmap + the README prose counts).

---

## File Structure

- `plugin-host/plugins.lock` *(modify, Task 1)* — add the four lock lines above.
- `crates/egret-workflow/src/plugins/catalog.json` *(regenerate, Task 1)* — `EgretPluginHost describe` output; grows to 18 `classes` + 7 `excluded` triggers; new `lockSha256`.
- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify, Task 1)* — the count assertion at `:1749` (`assert_eq!(want.len(), 9, "the three jars' nine runnable classes …")`) → `18`, message updated.
- `crates/egret-workflow/tests/plugins_gate.rs` *(modify, Task 1)* — the count assertion at `:94` (`assert_eq!(plugins::catalog().classes.len(), 9)`) → `18`; add a case: a flow using `kestra.io.kestra.plugin.jdbc.mariadb.Query` validates (no catalog-miss), and `kestra.io.kestra.plugin.jdbc.mariadb.Trigger` → `unsupported_plugin_trigger` (#18c path).
- `crates/egret-workflow/tests/runtime.rs` *(modify, Task 1)* — the count assertion at `:2795` (`assert_eq!(plugins.len(), 9)`) → `18` (Task 0 found this; it was not in the original plan).
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify, Task 1)* — `describe_lists_the_runnable_task_classes_and_nothing_else` (`:487-505`): the exact `List.of(` of 9 FQCNs → 18 (TreeMap-sorted), and the `excluded` `Map.of(` 3 triggers → 7.
- `crates/egret-workflow/src/spec/schema/trim.py` *(modify, Task 2)* — `KESTRA_TYPES` (the `# plugins/catalog.json` block) gains the four dialects' classes.
- `crates/egret-workflow/src/spec/schema/kestra-flow-schema.json` *(regenerate, Task 2)* — re-export from the local Kestra `rc13` image (which ships all dialects at `2.0.0`) through `trim.py`, so the +9 class definitions appear (`flow_schema.rs::every_accepted_kestra_class_is_backed_by_the_export`).
- `crates/egret-workflow/src/spec/schema/property-treatment.json` *(regenerate, Task 2)* — +9 rows, regenerated with `EGRET_WRITE_PROPERTY_TREATMENT=1` (`measure.rs::the_committed_property_treatment_is_what_egret_does_today`).
- `crates/egret-workflow/src/spec/schema/README.md` *(modify, Task 2)* — the prose counts (line ~92: "each Kestra class egret accepts (53)" → 62; and the "nine catalog classes" note → 18).
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — line 93 (#18): "More plugin jars" done for the four lean dialects since #18e; the rest deferred (licence / embedded / size); §7 admitted-catalog count 9 → 18.
- (reference, no change) `fetch-plugins.sh` loops the lock; `deploy/docker/plugin-host.Dockerfile` regenerates its catalog from the lock — Task 0 confirmed neither needs editing.

---

## Task 0: Measurement — DONE

Completed; findings folded into this plan (the lean four-dialect set, the lock lines + sha256, the new counts 9→18 / 3→7, the enumerating-artifact surface, the image impact). Report: `.superpowers/sdd/2026-12-02-workflow-plugin-host-more-jdbc-dialects/task-0-report.md`. BASE `f2fd1cf89`. Key deferrals recorded in Global Constraints. No action for the implementer — start at Task 1.

---

## Task 1: Extend the lock, regenerate the catalog, move the count assertions + Java describe test

**Files:**
- Modify: `plugin-host/plugins.lock`
- Regenerate: `crates/egret-workflow/src/plugins/catalog.json`
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs` (`:1749`), `crates/egret-workflow/tests/plugins_gate.rs` (`:94` + new cases), `crates/egret-workflow/tests/runtime.rs` (`:2795`)
- Modify: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java`

**Interfaces:**
- Consumes: the four lock lines + new counts (Global Constraints); the regeneration command (Task 0 §5).
- Produces: an enlarged `plugins.lock` + `catalog.json` (18 classes, 7 excluded triggers, new `lockSha256`); the three Rust count assertions and the Java describe test at the new values; tests proving a new dialect parses/validates and its Trigger is refused by name.

- [ ] **Step 1: Add the four lock lines.** Append the four `io.kestra.plugin:plugin-jdbc-<dialect>:2.0.0 <sha256>` lines (Global Constraints) to `plugin-host/plugins.lock`, one per line, matching the existing format. Keep the three existing lines unchanged.
- [ ] **Step 2: Fetch + verify.** `JAVA_HOME=…corretto-25 plugin-host/fetch-plugins.sh plugin-host/target/plugins`. Expected: all seven jars print `fetch-plugins: ok`. A sha mismatch fails naming the jar (re-measure from Central; never weaken the check).
- [ ] **Step 3: Regenerate the catalog.** From `plugin-host/`: `mvn -f plugin-host/pom.xml compile`, then `$JAVA_HOME/bin/java -cp 'target/classes:target/lib/*:target/plugins/*' io.kestra.core.runners.EgretPluginHost describe target/plugins > ../crates/egret-workflow/src/plugins/catalog.json`. Inspect (via `cat`/`grep`, NOT git): `classes` has 18 entries (the 9 existing + mariadb/redshift/vertica/druid `Query`/`Queries`(/`Batch`)); `excluded` has 7 triggers; `lockSha256` changed.
- [ ] **Step 4: Move the three Rust count assertions.** `worker/handlers/kestra.rs:1749` `9` → `18` and rewrite its message (drop "three jars"/"nine"); `tests/plugins_gate.rs:94` `9` → `18`; `tests/runtime.rs:2795` `9` → `18`.

```rust
// worker/handlers/kestra.rs — the registered runnable classes
assert_eq!(
    want.len(),
    18,
    "the runnable classes of the admitted JDBC dialects (#18e added mariadb/redshift/vertica/druid)"
);
```

- [ ] **Step 5: Add the validation tests** in `tests/plugins_gate.rs` (follow the existing `errors_of` helper):

```rust
#[test]
fn a_newly_admitted_mariadb_query_validates() {
    let errs = errors_of(/* flow: task type kestra.io.kestra.plugin.jdbc.mariadb.Query, feature on + runner */);
    assert!(!errs.iter().any(|e| e.code == "unknown_task_type"
        || e.message.contains("not in the plugin catalog")));
}
#[test]
fn the_mariadb_trigger_is_refused_naming_18d() {
    let errs = errors_of(/* flow with trigger type kestra.io.kestra.plugin.jdbc.mariadb.Trigger */);
    assert!(errs.iter().any(|e| e.code == "unsupported_plugin_trigger" && e.message.contains("18d")));
}
```

- [ ] **Step 6: Update the Java describe test.** In `EgretPluginHostTest.java:487-505`, change the exact `List.of(` of 9 FQCNs to the 18 (TreeMap-sorted — add the mariadb/redshift/vertica/druid `Query`/`Queries`/`Batch` FQCNs in sorted position), and the `excluded` `Map.of(` of 3 triggers to the 7 (the 3 existing + the four new `*.Trigger` → `"trigger"`). Take the exact FQCNs from the regenerated `catalog.json`.
- [ ] **Step 7: Run the gates.** `cargo test -p egret-workflow --lib plugins::`; `DATABASE_URL=postgres://egret:egret@localhost:55435/egret cargo test -p egret-workflow --test plugins_gate --test runtime`; `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`; `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest`. All green. (`flow_schema` + property-treatment are Task 2 — they will be RED until then; note that, do not fix here.)
- [ ] **Step 8 (controller commits).** Stage `plugins.lock`, `catalog.json`, `handlers/kestra.rs`, `plugins_gate.rs`, `runtime.rs`, `EgretPluginHostTest.java` by explicit path. Commit: `feat(workflow): admit mariadb/redshift/vertica/druid JDBC dialects (#18e)`.

---

## Task 2: Schema census — flow-schema export + property-treatment + trim.py

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/trim.py` (`KESTRA_TYPES`)
- Regenerate: `crates/egret-workflow/src/spec/schema/kestra-flow-schema.json`
- Regenerate: `crates/egret-workflow/src/spec/schema/property-treatment.json`
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (prose counts)

**Interfaces:**
- Consumes: Task 1's regenerated `catalog.json` (the 18 classes); the Kestra `rc13` docker image (local; ships the dialects at `2.0.0`); the schema-export recipe in `spec/schema/README.md` §1.
- Produces: `kestra-flow-schema.json` + `property-treatment.json` holding the +9 dialect classes, so `flow_schema.rs::every_accepted_kestra_class_is_backed_by_the_export` and `measure.rs::the_committed_property_treatment_is_what_egret_does_today` pass.

- [ ] **Step 1: Confirm the tests are RED.** `cargo test -p egret-workflow --test flow_schema` and the property-treatment test — expect FAIL naming the four dialects' missing classes (this is the gap Task 1 left; proving it first anchors the fix).
- [ ] **Step 2: Extend `trim.py` `KESTRA_TYPES`.** In `crates/egret-workflow/src/spec/schema/trim.py`, add the four dialects' admitted FQCNs (the `Query`/`Queries`/`Batch` from the regenerated `catalog.json`, NOT the `Trigger`s) to the `KESTRA_TYPES` list in the `# plugins/catalog.json` block, keeping it sorted/formatted as the existing entries are.
- [ ] **Step 3: Re-export the flow schema.** Per `spec/schema/README.md` §1: run the local Kestra `rc13` image's schema dump (`docker run <rc13 image> server local …` as the README specifies — the image already carries the dialects at `2.0.0`), pipe through `trim.py` to produce `kestra-flow-schema.json`. Confirm (via `grep`) the file now has the four dialects' class definitions. If the README's exact command differs, follow the README verbatim (it is the source of truth for the export).
- [ ] **Step 4: Regenerate `property-treatment.json`.** Run the property-treatment test with `EGRET_WRITE_PROPERTY_TREATMENT=1` (e.g. `EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow <measure test name>`), which rewrites `property-treatment.json` with the +9 rows. Inspect the diff (`grep`) that only the four dialects' rows were added.
- [ ] **Step 5: Update README prose.** In `spec/schema/README.md`, bump the counts the prose states (the "(53)" accepted-Kestra-class count → 62, and the "nine catalog classes" note → 18). Prose only; no logic.
- [ ] **Step 6: Run the gates.** `cargo test -p egret-workflow --test flow_schema` and the property-treatment test → now GREEN; re-run `cargo test -p egret-workflow --lib plugins::` and `cargo check -p egret-workflow` to confirm nothing else drifted; `cargo fmt --all --check`.
- [ ] **Step 7 (controller commits).** Stage `trim.py`, `kestra-flow-schema.json`, `property-treatment.json`, `README.md` by explicit path. Commit: `feat(workflow): schema census for the new JDBC dialects (#18e)`.

---

## Task 3: Host load-smoke + roadmap bookkeeping

**Files:**
- Modify: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` (load-smoke)
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (line 93 + §7 count)

**Interfaces:**
- Consumes: Task 1's enlarged catalog/lock; the admitted set.
- Produces: Java evidence the host loads a new dialect; the roadmap rows marking #18e done.

- [ ] **Step 1: Write the load-smoke.** In `EgretPluginHostTest`, add a test that `exclusionCategory(io.kestra.plugin.jdbc.mariadb.Query.class)` is `null` (admitted) and `exclusionCategory(io.kestra.plugin.jdbc.mariadb.Trigger.class)` is `"trigger"` — proving the dialect's classes are on the classpath and classified correctly (reusing the `exclusionCategory` test pattern from #18c).

```java
@Test
void the_host_loads_the_mariadb_dialect() {
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.mariadb.Query.class)).isNull();
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.mariadb.Trigger.class)).isEqualTo("trigger");
}
```

- [ ] **Step 2: Run it.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest#the_host_loads_the_mariadb_dialect` → PASS; then full `JAVA_HOME=…corretto-25 just test-plugin-host` → `BUILD SUCCESS`.
- [ ] **Step 3: Roadmap bookkeeping.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` line 93 (#18 row): "More plugin jars" **done for the four lean OSS JDBC dialects (mariadb, redshift, vertica, druid) since #18e**; the proprietary/embedded/heavy dialects deferred by decision; **18d (triggers) is the last remaining #18 piece**. Update the §7 admitted-catalog count 9 → 18. Factual only.
- [ ] **Step 4: Gate re-check.** `cargo check -p egret-workflow`. No Rust change in this task.
- [ ] **Step 5 (controller commits).** Stage the two files by explicit path. Commit: `test(workflow): host load-smoke for the new JDBC dialects + roadmap (#18e)`.

---

## Whole-branch review + finish

After Task 3, dispatch the whole-branch review (most capable model). On MERGEABLE: controller rebases onto fresh `main` **once #18c (PR #939) has merged**, opens the PR (`feat(workflow): admit four JDBC dialects in the plugin host [#18e]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval (already given for the #18c→#18e sequence). The owed combined #18 docs follow-up covers the new dialects. After #18e merges, remove the throwaway PG `egret-18c-ci-pg` (last package needing it) unless 18d-1 still wants it.

---

## Self-review (writing-plans)

- **Spec coverage:** §2 (measurement)→Task 0 (done); §3.1 (lock+catalog)→Task 1 Steps 1–3; §3.2 (count tests + validation)→Task 1 Steps 4–6 + **Task 2 (the schema-census artifacts the spec under-specified — now explicit)**; §3.3 (load-smoke)→Task 3 Step 1; §4 (error handling)→Global Constraints (sha mismatch, driver-bundled) + Task 1 Step 2; §5 (testing)→Tasks 1–3; §6 (image risk)→Global Constraints (lean set chosen to bound it); §7 (bookkeeping)→Task 3. The spec's §3.2 "no Rust logic change, only count assertions" was incomplete — Task 0 found the flow-schema + property-treatment + extra count sites; folded into Task 1/2. No remaining gap.
- **Type consistency:** the count `18` and trigger count `7` are used identically across Task 1 (Rust asserts + Java list) and the Global Constraints; the four dialect artifact ids + sha256 appear once (Global Constraints) and are referenced by Task 1 Step 1; `unsupported_plugin_trigger` (from #18c) matches the committed catalog's `"trigger"` token.
- **Placeholder scan:** the `/* flow: … */` markers are test-fixture descriptions (the implementer builds the flow with the exact type string given); every mechanical step carries the concrete value (lock lines, counts, file:line). The flow-schema re-export defers to the README's verbatim recipe (the source of truth) rather than guessing the docker command.
