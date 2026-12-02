# Workflow plugin-host — more JDBC dialects — package #18e Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Admit the driver-bundled Kestra `2.0.0` `plugin-jdbc-*` dialects (all sharing the proven `AbstractJdbcQuery` RunContext surface) into the plugin host, by extending `plugin-host/plugins.lock` and regenerating the embedded `catalog.json` — so flows can use them, and so #18b's host renderer and #18c's exclusion pipeline are exercised by more real tasks.

**Architecture:** The host admits a fixed jar set named in `plugins.lock` (coord + sha256), fetched/verified by `fetch-plugins.sh`, from which `EgretPluginHost describe` builds `catalog.json`. #18e adds the vetted dialects to the lock and regenerates the catalog. No new host capability and no Rust logic change — `plugins::lookup`/`type_refusal_in`/handler registration already serve any catalog entry; only the catalog grows and the hardcoded class-count assertion moves. Each dialect contributes admitted `Query`/`Queries`/`Batch` classes and a `*.Trigger` that auto-excludes (→ `"trigger"`, refused by name via #18c). Admission is **capability-ahead**: proven by parse/validate/dispatch/load, not a live query (no live databases in CI).

**Tech Stack:** Rust (`crates/egret-workflow`) + Java 25 plugin host (Maven: `mvn -f plugin-host/pom.xml verify`). Kestra `2.0.0` `io.kestra.plugin:plugin-jdbc-*`. Jars from Maven Central (`https://repo1.maven.org/maven2`).

## Global Constraints

- Branch `feat-workflow-18e-more-jdbc-dialects`, **stacked on #18c** (`e16d90ae4`): #18c's `excluded` catalog pipeline is load-bearing (the regenerated catalog uses it). When #18c (PR #939) merges, **rebase this branch onto fresh `main`** before opening the PR — the stacked commits are #18c's code (which becomes main) plus this package's; the rebase is clean. Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (lock + catalog only). Task 0 confirms.
- **No new host capability, no Rust logic change.** Only `plugins.lock`, `catalog.json`, the hardcoded count assertion, new tests, and docs. Do NOT touch `type_refusal`/`type_refusal_in`, the host dispatch gates, or the render/RunContext surface.
- **Admission criterion (every admitted dialect must pass all three, Task 0 verifies):** (a) its full jar set — the `plugin-jdbc-<dialect>:2.0.0` jar **plus any separate JDBC driver jar** — is fetchable from Maven Central with a pinned sha256; (b) its task classes use only the proven `AbstractJdbcQuery`/`AbstractJdbcBaseQuery` RunContext surface (none of the nine kept-refused methods; nothing beyond the `storage`/`workingDir` the host already provides for `fetchType: STORE`); (c) its `*.Trigger` auto-excludes and no admitted class collides with `NATIVE_TYPES` / `spec::registry::TASK_TYPES`. A dialect failing any → **deferred list**, never half-admitted.
- **Driver must ship, or defer.** A dialect whose driver is not bundled in the plugin jar and not added to the lock would fail at run time with `ClassNotFoundException` against a real database. Task 0 puts the driver jar in the lock or defers the dialect. Licensed / non-Central drivers (historically Oracle `ojdbc`, IBM DB2, MS SQL Server) → deferred list.
- **`lockSha256` DOES change** this package (unlike #18a–#18c): the lock grows. The `the_committed_catalog_was_generated_from_the_committed_lockfile` test (`plugins/mod.rs:~509-519`) recomputes the hash from the committed lock, so it auto-follows; the **hardcoded** class-count assertion (`worker/handlers/kestra.rs:1749`, currently `9`) must be moved by hand to the new count.
- **Capability-ahead, no live DB.** Admission is proven by: the catalog holds the type, a flow using it parses/validates/dispatches, the host loads the class, and the dialect's `*.Trigger` is refused by name. No live-database query is in scope.
- Exit protocol, refusal codes, and the `excluded`/`type_refusal_in` logic from #18c are untouched — #18e only enlarges the catalog.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo test -p egret-workflow --lib plugins::`; `cargo test -p egret-workflow --test plugins_gate` (DB-gated — run against the throwaway Postgres `egret-18c-ci-pg` on `postgres://egret:egret@localhost:55435/egret`, kept from #18c; if gone, spin a `postgres:16-alpine`); `cargo check -p egret-workflow` (no `--tests`). Java gate: `JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home just test-plugin-host`. Read the real `test result:` / `BUILD SUCCESS` line, never a `| tail`'d exit code. No `timeout` (not on macOS).
- Docs: user-visible changes ride the owed combined #18 docs follow-up in `egret-data/docs` (out of scope here; Task 2 updates only the in-repo roadmap + the admitted/deferred dialect list).

---

## File Structure

- `plugin-host/plugins.lock` *(modify, Task 1)* — add one line per admitted jar (`io.kestra.plugin:plugin-jdbc-<dialect>:2.0.0 <sha256>`, plus any separate driver jar `io.kestra.plugin`/third-party `group:artifact:version <sha256>`). The source of truth for the admitted set.
- `crates/egret-workflow/src/plugins/catalog.json` *(regenerate, Task 1)* — produced by `EgretPluginHost describe`; grows by each dialect's admitted `Query`/`Queries`/`Batch` classes in `classes` and each `*.Trigger` in `excluded` (→ `"trigger"`). New `lockSha256`.
- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify, Task 1)* — the hardcoded count assertion at `:1749` (`assert_eq!(want.len(), 9, …)`) moves to the new class count, with its message updated to name the enlarged dialect set. No other change.
- `crates/egret-workflow/tests/plugins_gate.rs` *(modify, Task 1)* — add a case: a flow using one newly-admitted dialect's `Query` type parses and validates (capability); the dialect's `*.Trigger` is refused by name (`unsupported_plugin_trigger`). Follows the existing `errors_of` pattern.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify, Task 2)* — the `describe` test asserts the new admitted classes and the new `excluded` trigger entries; a load-smoke that the host loads one new dialect's `Query` class from the catalog (deserialize a minimal `task.json`, reach dispatch) without a live DB.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 2)* — line 93 (#18): "More plugin jars" done for the driver-bundled JDBC dialects since #18e (deferred licensed ones named); §7 admitted-catalog count updated.
- (reference, no change) `plugin-host/fetch-plugins.sh` loops over `plugins.lock` already; `deploy/docker/plugin-host.Dockerfile` regenerates its own catalog from the lock — Task 0 confirms neither needs editing.

---

## Task 0: Load-bearing measurement — enumerate and vet the dialects

**Files:** none (read-only + network to Maven Central). Record every finding in the task report — later tasks reference it.

- [ ] **BASE + stacking.** `git rev-parse HEAD` on `feat-workflow-18e-more-jdbc-dialects` (stacked on #18c `e16d90ae4`). Confirm the branch contains #18c's commits (`git log --oneline` shows the #18c Task 1–3 commits) so the catalog base has the `excluded` pipeline. Confirm no migration is involved. Note: if #18c has since merged to `main`, record that the controller will rebase before PR.
- [ ] **(§2.1) Enumerate candidates.** List every Kestra `2.0.0` `io.kestra.plugin:plugin-jdbc-*` artifact. Sources: Maven Central (`https://repo1.maven.org/maven2/io/kestra/plugin/` — list the `plugin-jdbc-*` directories that have a `2.0.0/`), cross-checked against Kestra's `plugin-jdbc` monorepo module list at the pinned line. Record each artifact id and whether a `2.0.0` jar exists on Central. Exclude the 3 already in `plugins.lock` (postgres, trino, mysql).
- [ ] **(§2.2) Per-dialect vetting.** For each candidate, download the `plugin-jdbc-<dialect>:2.0.0` jar from Central and record:
  1. **sha256** of the jar (the value for the lock line).
  2. **Driver bundling:** `jar tf` the jar and check whether the JDBC driver classes are inside (e.g. `com/clickhouse/`, `org/sqlite/`, `org/mariadb/`). If the driver is a separate artifact, find it on Central, record its `group:artifact:version` + sha256 (it joins the lock); if the driver is licensed / not on Central → **defer** this dialect (record the reason).
  3. **RunContext surface:** `javap -p` the dialect's `Query`/`Queries`/`Batch` (and confirm they extend `io.kestra.plugin.jdbc.AbstractJdbcQuery`/`AbstractJdbcBaseQuery`). Confirm no call to the nine kept-refused RunContext methods and nothing beyond the `storage`/`workingDir` surface the 3 admitted dialects use. The simplest sufficient check: the dialect's task classes add no override that calls a new RunContext method versus the admitted dialects — compare against `postgres`'s `Query`. Record the verdict.
  4. **`exclusionCategory` behaviour:** confirm `EgretPluginHost.exclusionCategory` admits its `Query`/`Queries`/`Batch` (returns null) and excludes its `*.Trigger` (→ `"trigger"`) — same as the admitted dialects. No admitted class is in `NATIVE_TYPES` or `spec::registry::TASK_TYPES`.
  - Produce the **admitted list** (every jar coord + sha256 to add to the lock, grouped per dialect) and the **deferred list** (dialect → reason). This list IS the scope the plan's Task 1 consumes — record it precisely.
- [ ] **(§2.3) Count-sensitive sites + new counts.** Record the current catalog class count (9) and compute the new count = 9 + (admitted `Query`/`Queries`/`Batch`-style classes across the admitted dialects). Record the exact assertion to change: `worker/handlers/kestra.rs:1749` (`assert_eq!(want.len(), 9, "…")`). Confirm `plugins/mod.rs:~509-519` recomputes `lockSha256` from the committed lock (auto-follows — no hardcoded hash to change) by reading it. Grep for any other hardcoded `9` / catalog-count / class-list assertion in `crates/` and `plugin-host/src/test/` (e.g. `flow_schema.rs`, `spec/schema`), and record each with its new value.
- [ ] **(§2.4) Image/fetch impact.** Sum the added jar count and bytes (each dialect jar + any driver jar). Record the host-image growth and that `fetch-plugins.sh` needs no change (it loops the lock) and `deploy/docker/plugin-host.Dockerfile` regenerates its catalog from the lock. If the total growth looks large (hundreds of MB), flag it so the controller can decide whether to trim the admitted set (a product call) before Task 1.
- [ ] **Catalog regeneration command + build env.** Record the exact regeneration command (from #18c Task 0): from `plugin-host/`, after `JAVA_HOME=…corretto-25 plugin-host/fetch-plugins.sh plugin-host/target/plugins` and `mvn -f plugin-host/pom.xml compile`, run `<corretto-25>/bin/java -cp 'target/classes:target/lib/*:target/plugins/*' io.kestra.core.runners.EgretPluginHost describe target/plugins > ../crates/egret-workflow/src/plugins/catalog.json`. Confirm `JAVA_HOME`=corretto-25 is required and the throwaway PG `egret-18c-ci-pg` (:55435) is up for `plugins_gate` (else spin one).

---

## Task 1: Extend the lock, regenerate the catalog, move the count test, add validation tests

**Files:**
- Modify: `plugin-host/plugins.lock` (add admitted jars)
- Regenerate: `crates/egret-workflow/src/plugins/catalog.json`
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs` (`:1749` count)
- Test: `crates/egret-workflow/tests/plugins_gate.rs`

**Interfaces:**
- Consumes: Task 0's admitted list (jar coords + sha256) and the new class count; the regeneration command; the count-sensitive sites.
- Produces: an enlarged `plugins.lock` + `catalog.json` (new `lockSha256`, N admitted classes, new `*.Trigger` entries in `excluded`); the moved count assertion; tests proving a new dialect parses/validates and its Trigger is refused by name.

- [ ] **Step 1: Add the admitted jars to the lock.** For each line in Task 0's admitted list, append `io.kestra.plugin:plugin-jdbc-<dialect>:2.0.0 <sha256>` (and any driver `group:artifact:version <sha256>`) to `plugin-host/plugins.lock`, one per line, matching the existing format exactly (space-separated coord and hash). Keep the 3 existing lines unchanged.
- [ ] **Step 2: Fetch + verify the jars.** Run `JAVA_HOME=…corretto-25 plugin-host/fetch-plugins.sh plugin-host/target/plugins`. Expected: every jar (old + new) prints `fetch-plugins: ok`; a sha mismatch fails naming the jar (if so, the Task 0 sha was wrong — re-measure that jar, do not weaken the check).
- [ ] **Step 3: Regenerate the catalog.** From `plugin-host/`, `mvn -f plugin-host/pom.xml compile` then the `describe` command (Task 0) → `crates/egret-workflow/src/plugins/catalog.json`. Inspect the diff (via `cat`/`grep`, NOT git): `classes` gained the new dialects' `Query`/`Queries`/`Batch`; `excluded` gained each new `*.Trigger` → `"trigger"`; `lockSha256` changed to the new lock's hash. No unexpected class appears.
- [ ] **Step 4: Move the hardcoded count assertion.** In `crates/egret-workflow/src/worker/handlers/kestra.rs:1749`, change `assert_eq!(want.len(), 9, "…")` to the new count from Task 0 and update the message to name the enlarged set (e.g. "the N runnable classes of the admitted JDBC dialects").

```rust
assert_eq!(
    want.len(),
    <N>, // Task 0's new count
    "the runnable classes of the admitted JDBC dialects (#18e enlarged the set)"
);
```

- [ ] **Step 5: Write the validation tests.** In `crates/egret-workflow/tests/plugins_gate.rs`, add a test (following the existing `errors_of` / parse-then-validate helper) that a flow using one newly-admitted dialect's `Query` type (e.g. `type: kestra.io.kestra.plugin.jdbc.clickhouse.Query` with the feature on and a runner) parses and validates with **no** `unknown_task_type` / catalog-miss error, and a second that the dialect's `*.Trigger` (`kestra.io.kestra.plugin.jdbc.clickhouse.Trigger`) is refused with `unsupported_plugin_trigger` (the #18c path, now a real new entry).

```rust
#[test]
fn a_newly_admitted_jdbc_dialect_query_validates() {
    // <dialect> = one from Task 0's admitted list.
    let errs = errors_of(/* flow using kestra.io.kestra.plugin.jdbc.<dialect>.Query */);
    assert!(!errs.iter().any(|e| e.code == "unknown_task_type" || e.message.contains("not in the plugin catalog")));
}

#[test]
fn a_newly_admitted_jdbc_dialect_trigger_is_refused_naming_18d() {
    let errs = errors_of(/* flow with trigger type kestra.io.kestra.plugin.jdbc.<dialect>.Trigger */);
    assert!(errs.iter().any(|e| e.code == "unsupported_plugin_trigger" && e.message.contains("18d")));
}
```

- [ ] **Step 6: Run the Rust gates.** `cargo test -p egret-workflow --lib plugins::`; `DATABASE_URL=postgres://egret:egret@localhost:55435/egret cargo test -p egret-workflow --test plugins_gate` (expect all pass incl. the new cases and the DB-gated ones); `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`. All clean — read the real `test result:` lines.
- [ ] **Step 7 (controller commits).** Stage `plugins.lock`, `catalog.json`, `handlers/kestra.rs`, `plugins_gate.rs` by explicit path. Commit: `feat(workflow): admit the driver-bundled JDBC dialects in the plugin host (#18e)`.

---

## Task 2: Host load-smoke + roadmap bookkeeping

**Files:**
- Modify: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` (describe assertions + load-smoke)
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (line 93 + §7 count)

**Interfaces:**
- Consumes: Task 1's enlarged catalog + lock; Task 0's admitted/deferred lists and new counts.
- Produces: Java evidence that the host loads a new dialect; the roadmap rows marking #18e done.

- [ ] **Step 1: Write the failing describe/load test.** In `EgretPluginHostTest`, extend the `describe` assertions to include one newly-admitted dialect's `Query` FQCN in `classes` and its `Trigger` FQCN in `excluded` (→ `"trigger"`); and add a load-smoke that constructs a minimal `task.json` for that dialect's `Query` and drives the host to the point where the class is deserialized and recognised as runnable (reusing the existing host-load test harness — Task 0 names it), WITHOUT connecting to a database.

```java
@Test
void the_host_loads_a_newly_admitted_jdbc_dialect() throws Exception {
    // <dialect> from Task 0's admitted list; assert the class loads + is a RunnableTask.
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.<dialect>.Query.class)).isNull();
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.<dialect>.Trigger.class)).isEqualTo("trigger");
}
```

- [ ] **Step 2: Run it to verify it fails, then passes.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest#the_host_loads_a_newly_admitted_jdbc_dialect`. It fails before Task 1's jars are on the classpath / catalog; with Task 1 applied it passes. Then full `JAVA_HOME=…corretto-25 just test-plugin-host` → `BUILD SUCCESS`.
- [ ] **Step 3: Roadmap bookkeeping.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` line 93 (#18 row): note "More plugin jars" is **done for the driver-bundled JDBC dialects since #18e** (name the deferred licensed-driver dialects), and that **18d (triggers) is the last remaining #18 piece**. Update the §7 admitted-catalog count (9 → N). Factual only.
- [ ] **Step 4: Gate re-check.** `cargo check -p egret-workflow` (confirm the branch still builds clean at head). No Rust change in this task.
- [ ] **Step 5 (controller commits).** Stage the two files by explicit path. Commit: `test(workflow): host load-smoke for new JDBC dialects + roadmap (#18e)`.

---

## Whole-branch review + finish

After Task 2, dispatch the whole-branch review (most capable model). On MERGEABLE: controller rebases the branch onto fresh `main` **once #18c (PR #939) has merged** (the stacked #18c commits fold into main; this package's commits replay cleanly), opens the PR (`feat(workflow): admit more JDBC dialects in the plugin host [#18e]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. The owed combined #18 docs follow-up (user-facing `egret-data/docs`) covers the new dialects; next free KI id = **KI-372** only if a user-visible gap remains (none expected). After merge, remove the throwaway PG `egret-18c-ci-pg` (last package that needs it).

---

## Self-review (writing-plans)

- **Spec coverage:** §2.1 (enumerate)→Task 0; §2.2 (vetting→admitted/deferred)→Task 0; §2.3 (count sites)→Task 0 + Task 1 Step 4; §2.4 (image impact)→Task 0; §3.1 (lock+catalog)→Task 1 Steps 1–3; §3.2 (count tests + validation)→Task 1 Steps 4–5; §3.3 (load-smoke)→Task 2 Step 1; §4 (error handling)→Global Constraints (driver-or-defer, sha mismatch) + Task 1 Step 2; §5 (testing)→Tasks 1–2; §6 (risks)→Global Constraints + Task 0 §2.4; §7 (bookkeeping)→Task 2 Step 3. No gap.
- **Type consistency:** the count `N` is defined once (Task 0 §2.3) and referenced in Task 1 Step 4; the refusal code `unsupported_plugin_trigger` (from #18c) is used identically in Task 1 Step 5 and matches the committed catalog's `"trigger"` token; the regeneration command and `JAVA_HOME` path match #18c's verbatim.
- **Placeholder scan:** `<dialect>` / `<N>` / `<sha256>` are deliberate — Task 0 is the measurement that pins the exact dialects, counts, and hashes, exactly as #18b/#18c deferred concrete values to Task 0. The admission criterion and every mechanical step are concrete. No vague "handle errors" steps.
