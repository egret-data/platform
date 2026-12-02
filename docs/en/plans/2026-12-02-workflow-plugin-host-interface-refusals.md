# Workflow plugin-host interface refusals (flowable & dynamic-result) — package #18c Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refuse flowable and dynamic-result (`dynamicWorkerResult`, e.g. `ForEachItem`) plugin task types **by name at save**, pointing to egret's native flowables, instead of today's generic "not in the plugin catalog" refusal — by threading the host's already-computed exclusion reasons into the embedded catalog and consulting them in egret's validator.

**Architecture:** The plugin host is a one-shot JVM subprocess that runs `RunnableTask` only; flowable / dynamic-result tasks cannot be driven in one shot and egret ports them natively, so the correct behaviour is a clean named refusal, not a new runtime capability. The host's `describe` mode already computes a per-class exclusion reason (`exclusion(cls)`, `EgretPluginHost.java:612`) but prints it to stderr and drops it. #18c (1) adds an `excluded` map (FQCN → category) to `catalog.json`; (2) parses it into the Rust `Catalog` and makes `type_refusal` (`plugins/mod.rs:425`) emit a category-specific error — flowable/dynamic → "egret runs these natively", trigger → names #18d; (3) names the category in the host dispatch backstop (`:371`/`:617`). This is **capability-ahead** (the admitted JDBC jars contain no flowable/dynamic task type, so it is exercised by fixtures until 18e admits a jar that contains one), like #18a (KV) and #18b (rendering).

**Tech Stack:** Java 25 (plugin host, Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Kestra `96893b589` (`io.kestra.core.models.tasks.FlowableTask`, `io.kestra.core.models.triggers.AbstractTrigger`).

## Global Constraints

- Base branch `feat-workflow-18c-plugin-host-interfaces`, off fresh `main` (`776f910b8`, the #18b merge). Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (a new `catalog.json` key only). Task 0 confirms.
- **No new runtime capability.** #18c does not run, poll, or admit any flowable / dynamic-result / trigger task. No multi-round host, no `resolveNexts`, no sub-plan return. Running a plugin flowable is a possible future **18f**, out of scope.
- **Capability-ahead, no live trigger today.** The admitted jars contribute no flowable/dynamic *task* type to `excluded` (Task 0 §2.1 confirms). The named refusal is exercised by fixtures (a synthetic `excluded` catalog entry) and goes live when 18e admits a jar that contains one. Do not invent a jar to make it live.
- **Forward/backward compatible catalog.** The new `excluded` key is `#[serde(default)]` — a catalog built before 18c (no `excluded`) parses to an empty map and egret falls back to today's generic refusal. No crash, no behaviour change.
- **No regression on the generic path.** A `kestra.<FQCN>` type that is **not** in `classes` **and not** in `excluded` still yields today's `type_refusal` (native-ported hint or "not in the plugin catalog"). An admitted JDBC type still parses and runs. Tests prove both.
- **Exit protocol unchanged:** `0` ok, `2` refused/invalid, `3` plugin threw, `4` needs-what-egret-does-not-provide. The host dispatch backstop keeps today's code (`Refused` → `EXIT_REFUSED` = 2; Task 0 §2.3 confirms). Do not touch `exitCodeFor`/`EXIT_NEEDS_W9`.
- **`lockSha256` gate untouched.** The catalog-freshness hash (`plugins/mod.rs:514`, `worker/handlers/kestra.rs:1743`) hashes `plugins.lock`, not the catalog body; adding `excluded` does not move it. Task 1's regenerated `catalog.json` keeps the same `lockSha256`.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; scoped tests include the binary Task 0 finds the plugin validation tests in (`spec::validate`, `plugins`), plus any suite Task 0's grep sweep flags; `cargo check -p egret-workflow` (no `--tests`). Java gate: `just test-plugin-host` = `plugin-host/fetch-plugins.sh plugin-host/target/plugins` then `mvn -f plugin-host/pom.xml verify`, with **`JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home`** (the PATH `java` is Temurin 21; Kestra 2.x needs JDK 25). Read the real `test result:` / Maven `BUILD SUCCESS` line, never a `| tail`'d exit code. No `timeout` (not on macOS).
- Docs: user-visible changes ride the owed combined #18 docs follow-up in `egret-data/docs` (out of scope here; Task 3 updates only the in-repo roadmap + schema README census note).

---

## File Structure

- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify)* — (a) `exclusion(cls)` returns a `(category, humanReason)` pair instead of one string; (b) `describe`/`buildCatalog` puts an `excluded` map (FQCN → category token) into the returned catalog beside `classes`; (c) the dispatch backstop (`:371`) and `exclusion`'s "not a runnable task" (`:617`) name the category (flowable / trigger). One responsibility change: carry *why* a class was excluded out of `describe` and into both the catalog and the dispatch message.
- `crates/egret-workflow/src/plugins/catalog.json` *(regenerate, Task 1)* — gains the `excluded` object (produced by `EgretPluginHost describe` against the current `plugins.lock`). `lockSha256` unchanged.
- `crates/egret-workflow/src/plugins/mod.rs` *(modify)* — `Catalog` gains `excluded: BTreeMap<String, ExcludedCategory>` (`#[serde(default)]`); an `ExcludedCategory` enum; a `lookup_excluded(type_id) -> Option<ExcludedCategory>` helper; `type_refusal` (`:425`) consults it and returns a category-specific `PluginRefusal` before the generic branch. One responsibility: the catalog knows excluded types and their category, and the refusal names them.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify)* — `describe` against a lock whose jar carries a flowable class lists it in `catalog.excluded` with category `flowable-or-dynamic`; a trigger → `trigger`; the dispatch backstop for a non-runnable task names the category.
- `crates/egret-workflow/src/plugins/mod.rs` tests (in-crate `#[cfg(test)]`) *(modify)* — `catalog()` parses a catalog with and without `excluded`; `lookup_excluded` maps a prefixed type to its category.
- `crates/egret-workflow/src/spec/validate.rs` tests (in-crate `#[cfg(test)]`) *(modify)* — a flow using a prefixed excluded flowable/trigger type → the named refusal; an unknown type → the generic refusal (no regression); an admitted type → accepted.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — §7 line 621 (`Interfaces run`) + line 93 (#18): "Flowable and dynamic-result plugin tasks" refused **by name** since #18c; cross-reference native flowables and a possible 18f.
- `crates/egret-workflow/src/spec/schema/README.md` *(modify, Task 3)* — census note: the `excluded` map is not a tracked property-treatment cell; no cell moves.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record every finding, with exact file:line, in the task report — later tasks reference it.

- [ ] **BASE + migration.** `git rev-parse HEAD` on `feat-workflow-18c-plugin-host-interfaces` (off `main` `776f910b8`). Confirm no migration is involved (the change is a `catalog.json` key + Rust parse + a Java describe field). Record the newest `migrations/` number only to note it is untouched.
- [ ] **(§2.1) Current `excluded` contents.** Run `JAVA_HOME=…corretto-25 plugin-host/fetch-plugins.sh plugin-host/target/plugins` then the host `describe` mode (`java -cp … io.kestra.core.runners.EgretPluginHost describe plugin-host/target/plugins`, or the Maven exec the repo uses — find it). Capture the stderr `describe: excluded <fqcn>: <why>` lines for the current `plugins.lock`. Record every excluded FQCN and its reason. **Confirm the premise:** the admitted JDBC/`egret.sql` jars contribute **no** flowable or dynamic-result *task* type (only `"not a runnable task"` / `"abstract"` helper classes, if any). If any flowable type IS present, record it — it becomes a live test case.
- [ ] **(§2.2) How a flowable type is refused today.** For `io.kestra.plugin.core.flow.ForEachItem` (and one more flowable if the jars carry one): determine whether egret **ports it natively** under that exact FQCN — `crate::spec::registry::known_type("io.kestra.plugin.core.flow.ForEachItem")` and the `is_native_flow`/`known_type` tables near `validate.rs:193-294`. If native-ported, a user writing it unprefixed is handled natively and is **not** a plugin refusal (record this — Task 2 must not shadow it). If not native, trace the exact refusal for the prefixed `kestra.io.kestra.plugin.core.flow.ForEachItem`: it reaches `plugins::parse` → `type_refusal` (`plugins/mod.rs:425`), the `CODE_TYPE_UNKNOWN` "not in the plugin catalog" branch. Record the message text verbatim so Task 2's test asserts the *change* from it.
- [ ] **(§2.3) Exclusion categories + backstop exit code.** Read `exclusion(cls)` (`EgretPluginHost.java:612-626`) and enumerate its return strings: `"a trigger (plugin triggers are out of scope, spec §11)"`, `"not a runnable task"`, `"abstract"`, `"egret ports it natively (spec::registry::TASK_TYPES)"`, `NEEDS_STORAGE.get(name)`. Decide a stable **category token** per reason: trigger→`trigger`; not-runnable (a `FlowableTask` is also not a `RunnableTask`, so split: `FlowableTask.isAssignableFrom` → `flowable-or-dynamic`, else `not-runnable`); abstract→`abstract`; native→`native`; needs-storage→`needs-storage`. Record the exact `isAssignableFrom` checks to add (`FlowableTask`, `AbstractTrigger` are already imported — `:35`,`:37`). Confirm the dispatch backstop (`:370-371`, `throw new Refused(...)`) maps to `EXIT_REFUSED` (2) and that 2 is correct here (a refusal, not `EgretUnsupported`/4, not a plugin throw/3). Record `EXIT_REFUSED`'s value and where `Refused` is caught and turned into the exit code.
- [ ] **Catalog build + regeneration.** Record the exact command that regenerates `crates/egret-workflow/src/plugins/catalog.json` from `describe` (the `describe <plugins-dir> -> catalog.json on stdout` path, `EgretPluginHost.java:63`; find any `just`/script wrapper, else the raw `java -cp` invocation). Record `buildCatalog`'s return-map construction (`:603-609`: `lockSha256`, `kestra`, `classes`) — the exact line to add `catalog.put("excluded", …)`. Confirm regenerating with the current lock yields the **same `lockSha256`** (`plugins/mod.rs:514` asserts it).
- [ ] **Rust catalog struct + refusal seam.** In `plugins/mod.rs`: the `Catalog` struct (`:79-83`, `lock_sha256` + `classes`), the `#[derive(Deserialize)]`, and `CATALOG_JSON`/`catalog()` loader (`:97-111`). Record `lookup(type_id)` (`:331`, strips `PREFIX`, looks up `classes`), `PREFIX`'s value, `type_refusal` (`:425-460`) in full with its `CODE_TYPE_UNKNOWN`/`CODE_TYPE_UNPREFIXED` branches, and the `PluginRefusal`/`refusal(code, path, message)` constructor (`:159-165`, `:240-245`). Record the `CODE_*` constant style (`:34` doc + the const definitions) so Task 2's new codes match it. Confirm `validate_plugin_tasks` (`validate.rs:1064`) routes `plugins::parse` errors and `bare_plugin_types` through `type_refusal`.
- [ ] **Grep-all-tests sweep.** `grep -rn` across `plugin-host/src/test/` and `crates/egret-workflow/src/` + `tests/` for tests that assert the current generic refusal of a `kestra.` flowable type, or that parse `catalog.json`'s exact top-level key set (so the new `excluded` key does not break a strict-shape assertion). Record each so Tasks 1–2 update it (the diff-based review cannot see a pre-existing test the change invalidates). In particular check the `plugins/mod.rs` catalog tests near `:514` and any `flow_schema.rs` / `trim.py` that enumerate catalog keys (`spec/schema/trim.py:111` mentions `plugins/catalog.json`).
- [ ] **Build commands.** Confirm `just test-plugin-host` works with `JAVA_HOME`=corretto-25, `java -version` on PATH (expected Temurin 21), and the Rust test binary that holds `spec::validate` and `plugins` tests (expected the in-crate unit tests: `cargo test -p egret-workflow --lib`). Note none of 18c's tests need a DB (validation + catalog parse are pure).

---

## Task 1: Host `describe` carries `excluded`; regenerate the catalog

**Files:**
- Modify: `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` (`exclusion` returns category + reason; `buildCatalog` emits `excluded`)
- Regenerate: `crates/egret-workflow/src/plugins/catalog.json` (gains `excluded`, same `lockSha256`)
- Test: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java`

**Interfaces:**
- Consumes: Task 0's `exclusion(cls)` return set + category tokens (§2.3); `buildCatalog`'s return-map site; the catalog regeneration command.
- Produces: `catalog.json` shape `{ classes, excluded, kestra, lockSha256 }` where `excluded` is `{ FQCN: "<category>" }` with category ∈ {`trigger`, `flowable-or-dynamic`, `abstract`, `native`, `needs-storage`, `not-runnable`}. Task 2's Rust parser reads `excluded`.

- [ ] **Step 1: Write the failing Java test.** In `EgretPluginHostTest`, add a test that builds a catalog via `describe` over a plugins dir containing a jar with (i) a `FlowableTask` implementation and (ii) an `AbstractTrigger` implementation (use the smallest real such classes available on the classpath — Task 0 records which; if the admitted jars have none, construct the test input from Kestra core classes the host already loads, e.g. a known `io.kestra.plugin.core.flow.*` flowable, driving `describeClass`/`exclusion` directly rather than a full jar scan). Assert the returned catalog's `excluded` map contains the flowable FQCN → `"flowable-or-dynamic"` and the trigger FQCN → `"trigger"`.

```java
@Test
void describe_records_excluded_classes_with_their_category() throws Exception {
    // Drive exclusion() over known classes (Task 0 names concrete ones on the classpath).
    assertThat(EgretPluginHost.exclusionCategory(ForEachItem.class)).isEqualTo("flowable-or-dynamic");
    assertThat(EgretPluginHost.exclusionCategory(SomeAbstractTrigger.class)).isEqualTo("trigger");
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.mysql.Query.class)).isNull(); // admitted
}
```

- [ ] **Step 2: Run it to verify it fails.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest#describe_records_excluded_classes_with_their_category`. Expected: FAIL (`exclusionCategory` undefined).
- [ ] **Step 3: Refactor `exclusion` into category + reason.** Add a package-visible `static String exclusionCategory(Class<?> cls)` returning the stable token (null for an admitted runnable), and keep `exclusion(cls)` returning the human reason for the stderr log. Order matters: test `AbstractTrigger.isAssignableFrom(cls)` → `trigger`; then `FlowableTask.isAssignableFrom(cls)` → `flowable-or-dynamic`; then `!RunnableTask` → `not-runnable`; then `Modifier.isAbstract` → `abstract`; then `NATIVE_TYPES.contains` → `native`; then `NEEDS_STORAGE.containsKey` → `needs-storage`; else null.

```java
static String exclusionCategory(Class<?> cls) {
    if (AbstractTrigger.class.isAssignableFrom(cls)) return "trigger";
    if (FlowableTask.class.isAssignableFrom(cls)) return "flowable-or-dynamic";
    if (!Task.class.isAssignableFrom(cls) || !RunnableTask.class.isAssignableFrom(cls)) return "not-runnable";
    if (java.lang.reflect.Modifier.isAbstract(cls.getModifiers())) return "abstract";
    if (NATIVE_TYPES.contains(cls.getName())) return "native";
    return NEEDS_STORAGE.containsKey(cls.getName()) ? "needs-storage" : null;
}
```

Add the `FlowableTask` import (`io.kestra.core.models.tasks.FlowableTask`) if not present. Keep `exclusion(cls)` returning the existing human strings (its callers and the stderr log are unchanged).

- [ ] **Step 4: Emit `excluded` into the catalog.** In the `describe` loop (`:591-602`), when `exclusion(cls) != null`, also record `excludedCategories.put(fqcn, exclusionCategory(cls))`. In `buildCatalog`'s return map (`:603-609`), add `catalog.put("excluded", excludedCategories)` (a `TreeMap` for stable order), beside `classes`. Keep the stderr `describe: excluded …` line.
- [ ] **Step 5: Run the Java test to verify it passes.** Same command as Step 2. Expected: PASS. Then full `just test-plugin-host` (with `JAVA_HOME`): expected `BUILD SUCCESS`, all plugin-host tests green.
- [ ] **Step 6: Regenerate `catalog.json`.** Run the catalog regeneration command Task 0 recorded. Confirm with `git diff crates/egret-workflow/src/plugins/catalog.json` that the **only** change is a new `"excluded": { … }` object and that `"lockSha256"` is byte-identical. Record the `excluded` contents (expected: the helper/abstract classes Task 0 §2.1 found, no flowable/dynamic from the current lock).
- [ ] **Step 7 (controller commits).** Stage `EgretPluginHost.java`, `EgretPluginHostTest.java`, `catalog.json` by explicit path. Commit: `feat(workflow): plugin host describe records excluded-class categories (#18c)`.

---

## Task 2: Rust — parse `excluded` and refuse excluded plugin types by name

**Files:**
- Modify: `crates/egret-workflow/src/plugins/mod.rs` (`Catalog.excluded`, `ExcludedCategory`, `lookup_excluded`, `type_refusal`)
- Test: in-crate `#[cfg(test)]` in `plugins/mod.rs` (parse + `lookup_excluded`) and `spec/validate.rs` (the named refusals + no-regression)

**Interfaces:**
- Consumes: Task 1's `catalog.json` `excluded` map; `type_refusal` (`plugins/mod.rs:425`); the `refusal(code, path, message)` constructor; `PREFIX`; `crate::spec::registry::known_type`.
- Produces: `Catalog.excluded: BTreeMap<String, ExcludedCategory>`; `pub enum ExcludedCategory { Trigger, FlowableOrDynamic, Abstract, Native, NeedsStorage, NotRunnable }`; `pub(crate) fn lookup_excluded(type_id: &str) -> Option<ExcludedCategory>`; two new refusal codes `CODE_TYPE_PLUGIN_FLOWABLE = "unsupported_plugin_flowable"` and `CODE_TYPE_PLUGIN_TRIGGER = "unsupported_plugin_trigger"`; `type_refusal` returns them for an excluded type.

- [ ] **Step 1: Write the failing Rust tests.** In `spec/validate.rs` `#[cfg(test)]`, add tests that build a flow whose task type is a prefixed excluded type and assert the named refusal. Use the real `excluded` entry Task 1 added if one is a flowable; otherwise the test constructs validation over a flow and asserts the code. Prefer driving `plugins::type_refusal` / `plugins::parse` directly for the category mapping, and one end-to-end `validate` test for the wiring.

```rust
#[test]
fn an_excluded_flowable_plugin_type_is_refused_naming_native_flowables() {
    // `kestra.<FQCN>` of a catalog-excluded flowable → unsupported_plugin_flowable.
    let r = crate::plugins::type_refusal("kestra.io.kestra.plugin.core.flow.ForEachItem");
    // (Task 0 confirms this FQCN's excluded category is flowable-or-dynamic in catalog.json;
    //  if it is native-ported instead, Task 0 names a genuinely-excluded flowable to use here.)
    assert_eq!(r.code, "unsupported_plugin_flowable");
    assert!(r.message.contains("egret runs"));
    assert!(r.message.contains("ForEach") || r.message.contains("Loop"));
}

#[test]
fn an_excluded_trigger_plugin_type_is_refused_naming_18d() {
    let r = crate::plugins::type_refusal("kestra.<an excluded trigger FQCN from Task 0>");
    assert_eq!(r.code, "unsupported_plugin_trigger");
    assert!(r.message.contains("#18d") || r.message.contains("18d"));
}

#[test]
fn an_unknown_plugin_type_still_gets_the_generic_refusal() {
    let r = crate::plugins::type_refusal("kestra.io.kestra.plugin.made.Up");
    assert_eq!(r.code, "unknown_task_type"); // CODE_TYPE_UNKNOWN unchanged
}
```

- [ ] **Step 2: Run them to verify they fail.** `cargo test -p egret-workflow --lib type_refusal` (or the test names). Expected: FAIL — `type_refusal` is private and/or the excluded codes do not exist. (If `type_refusal` is private, make it `pub(crate)` as part of Step 3; the test is `crate::plugins::type_refusal`.)
- [ ] **Step 3: Add the `excluded` field + category enum + lookup.** In `plugins/mod.rs`, extend `Catalog`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExcludedCategory {
    Trigger,
    FlowableOrDynamic,
    Abstract,
    Native,
    NeedsStorage,
    NotRunnable,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    #[serde(rename = "lockSha256")]
    pub lock_sha256: String,
    pub classes: BTreeMap<String, PluginClass>,
    #[serde(default)]
    pub excluded: BTreeMap<String, ExcludedCategory>,
}

/// The excluded category a `kestra.<FQCN>` type names, if the catalog marks it excluded.
pub(crate) fn lookup_excluded(type_id: &str) -> Option<ExcludedCategory> {
    let fqcn = type_id.strip_prefix(PREFIX)?;
    catalog().excluded.get(fqcn).copied()
}
```

`#[serde(default)]` is load-bearing (Global Constraints: a pre-18c catalog has no `excluded`). The `kebab-case` rename matches Task 1's tokens (`flowable-or-dynamic`, `needs-storage`, `not-runnable`).

- [ ] **Step 4: Add the two codes and branch `type_refusal`.** Define `pub(crate) const CODE_TYPE_PLUGIN_FLOWABLE: &str = "unsupported_plugin_flowable";` and `pub(crate) const CODE_TYPE_PLUGIN_TRIGGER: &str = "unsupported_plugin_trigger";` beside the other `CODE_*` consts. At the top of `type_refusal` (before the `bare_hint`/`strip_prefix` branches, so an excluded *prefixed* type is named first), consult `lookup_excluded`:

```rust
fn type_refusal(type_id: &str) -> PluginRefusal {
    if let Some(cat) = lookup_excluded(type_id) {
        return match cat {
            ExcludedCategory::FlowableOrDynamic => refusal(
                CODE_TYPE_PLUGIN_FLOWABLE,
                "type",
                format!(
                    "'{type_id}' is a Kestra flowable / dynamic task; egret runs these natively — \
                     use Sequential, Parallel, Dag, Loop or ForEach"
                ),
            ),
            ExcludedCategory::Trigger => refusal(
                CODE_TYPE_PLUGIN_TRIGGER,
                "type",
                format!(
                    "'{type_id}' is a plugin trigger; plugin triggers are not yet supported \
                     (roadmap #18d)"
                ),
            ),
            // abstract / not-runnable: a precise "not a runnable plugin task".
            ExcludedCategory::Abstract | ExcludedCategory::NotRunnable => refusal(
                CODE_TYPE_UNKNOWN,
                "type",
                format!("'{type_id}' is not a runnable plugin task"),
            ),
            // native / needs-storage: fall through to the existing message (native-port hint, etc.).
            ExcludedCategory::Native | ExcludedCategory::NeedsStorage => existing_type_refusal(type_id),
        };
    }
    existing_type_refusal(type_id)
}
```

Rename the current body of `type_refusal` to `existing_type_refusal` (its logic is unchanged) so both the `native`/`needs-storage` arms and the no-excluded path reuse it. Make `type_refusal` `pub(crate)` for the tests.

- [ ] **Step 5: Run the Rust tests to verify they pass.** `cargo test -p egret-workflow --lib` (the `type_refusal` tests + the existing `plugins`/`validate` suites). Expected: PASS, no existing test broken. Add a `plugins` unit test that `catalog()` parses the embedded `catalog.json` **with** `excluded` and one that a hand-written catalog **without** `excluded` parses to an empty map.
- [ ] **Step 6: Update any test Task 0's sweep flagged** (a strict catalog-key-set assertion, or a test asserting the old generic refusal for a type now in `excluded`). Re-run `cargo test -p egret-workflow --lib`.
- [ ] **Step 7: Rust gates.** `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`. All clean.
- [ ] **Step 8 (controller commits).** Stage `plugins/mod.rs` and any flagged test file by explicit path. Commit: `feat(workflow): refuse excluded (flowable/dynamic/trigger) plugin types by name (#18c)`.

---

## Task 3: Host backstop message, roadmap bookkeeping, census note

**Files:**
- Modify: `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` (dispatch backstop names the category)
- Modify: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` (backstop message test)
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (§7 line 621 + line 93)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (census note)

**Interfaces:**
- Consumes: Task 0 §2.3 (the `Refused` backstop at `:370-371`, `EXIT_REFUSED`); `exclusionCategory` from Task 1.
- Produces: a dispatch-time refusal whose message names the category; the roadmap rows marking #18c done; a census note.

- [ ] **Step 1: Write the failing Java backstop test.** In `EgretPluginHostTest`, assert that loading/dispatching a non-runnable (flowable) task fails with a message naming the category and keeps `EXIT_REFUSED` (2).

```java
@Test
void dispatching_a_flowable_task_is_refused_naming_the_category() {
    // Drive the load/dispatch path for a flowable type; assert the Refused message.
    Refused ex = assertThrows(Refused.class, () -> EgretPluginHost.loadTask(flowableTaskJson));
    assertThat(ex.getMessage()).contains("flowable");
    assertThat(ex.getMessage()).contains("natively");
}
```

(Task 0 names the exact load entry point — `load(doc)` at `:365-372` — and whether the test drives `load` or `run`.)

- [ ] **Step 2: Run it to verify it fails.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest#dispatching_a_flowable_task_is_refused_naming_the_category`. Expected: FAIL (message is the generic "is not a runnable task").
- [ ] **Step 3: Name the category in the backstop.** At `:370-371`, before throwing, compute the category and tailor the message:

```java
if (!(task instanceof RunnableTask<?>)) {
    String cat = exclusionCategory(task.getClass());
    String why = switch (cat == null ? "not-runnable" : cat) {
        case "flowable-or-dynamic" -> "is a flowable / dynamic task; egret runs these natively";
        case "trigger" -> "is a plugin trigger (roadmap #18d)";
        default -> "is not a runnable task";
    };
    throw new Refused("type " + type + " " + why);
}
```

Keep the exit code path untouched (`Refused` → `EXIT_REFUSED`, Task 0 §2.3). Leave `exclusion`'s `:617` human string as-is (it feeds the stderr log; `exclusionCategory` is the machine path).

- [ ] **Step 4: Run the Java test to verify it passes, then the full suite.** Step-2 command → PASS; then `just test-plugin-host` → `BUILD SUCCESS`.
- [ ] **Step 5: Roadmap bookkeeping.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`: (a) line 621 `Interfaces run` row — change "flowables and dynamic-result tasks are refused" to "flowables and dynamic-result tasks are **refused by name since #18c** (egret runs these natively; a possible 18f would run them in the host), triggers refused naming #18d"; (b) line 93 (#18) — note 18c done (named refusals), 18e owes the jars that make it live, 18d owes triggers. Keep wording factual; no measurement claims beyond what the tasks proved.
- [ ] **Step 6: Census note.** In `crates/egret-workflow/src/spec/schema/README.md`, add a one-line note that the catalog's `excluded` map is not a `property-treatment.json` cell (it records interface admissibility, not a flow/task property), so #18c moves no census cell.
- [ ] **Step 7: Rust gate re-check.** `cargo check -p egret-workflow` and `cargo fmt --all --check` (the README/roadmap are docs, but confirm nothing else drifted).
- [ ] **Step 8 (controller commits).** Stage the four files by explicit path. Commit: `docs(workflow): record #18c interface refusals in roadmap + census (#18c)`.

---

## Whole-branch review + finish

After Task 3, dispatch the whole-branch review (most capable model) per subagent-driven-development. On MERGEABLE: controller opens the PR (`feat(workflow): plugin-host interface refusals (flowable & dynamic-result) [#18c]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. The owed combined #18 docs follow-up (user-facing `egret-data/docs`) covers #18c's named refusals; next free KI id = **KI-372** (only if a user-visible gap remains — none expected, since this replaces a generic refusal with a clearer one).

---

## Self-review (writing-plans)

- **Spec coverage:** §2.1→Task 0; §2.2→Task 0; §2.3→Task 0 + Task 1 Step 3 + Task 3 Step 3; §3.1 (host describe)→Task 1; §3.2 (Rust refusal)→Task 2; §3.3 (backstop)→Task 3; §4 (error handling / compat)→Global Constraints + Task 2 Step 3 (`#[serde(default)]`); §5 (testing)→each task's tests; §6 (gaps)→Global Constraints + Task 3; §7 (bookkeeping)→Task 3. No gap.
- **Type consistency:** `ExcludedCategory` variants (`FlowableOrDynamic`, `Trigger`, `Abstract`, `Native`, `NeedsStorage`, `NotRunnable`) ↔ `#[serde(rename_all = "kebab-case")]` ↔ Task 1 tokens (`flowable-or-dynamic`, `trigger`, `abstract`, `native`, `needs-storage`, `not-runnable`): consistent. `exclusionCategory` (Java) returns those exact tokens. Codes `unsupported_plugin_flowable` / `unsupported_plugin_trigger` used identically in Task 2 code and tests.
- **Placeholder scan:** The few `<… from Task 0>` markers are deliberate — Task 0 is the measurement that pins the exact excluded FQCN / trigger FQCN, exactly as #18b's plan deferred concrete values to its Task 0. Every code step carries real code.
