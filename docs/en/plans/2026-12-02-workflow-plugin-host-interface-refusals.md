# Workflow plugin-host interface refusals (flowable & dynamic-result) — package #18c Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refuse flowable and dynamic-result (`dynamicWorkerResult`, e.g. `ForEachItem`) plugin task types **by name at save**, pointing to egret's native flowables, instead of today's generic "not in the plugin catalog" refusal — by threading the host's already-computed exclusion reasons into the embedded catalog and consulting them in egret's validator.

**Architecture:** The plugin host is a one-shot JVM subprocess that runs `RunnableTask` only; flowable / dynamic-result tasks cannot be driven in one shot and egret ports them natively, so the correct behaviour is a clean named refusal, not a new runtime capability. The host's `describe` mode already computes a per-class exclusion reason (`exclusion(cls)`, `EgretPluginHost.java:612`) but prints it to stderr and drops it. #18c (1) adds an `excluded` map (FQCN → category) to `catalog.json`; (2) parses it into the Rust `Catalog` and makes `type_refusal` (`plugins/mod.rs:425`) emit a category-specific error — flowable/dynamic → "egret runs these natively", trigger → names #18d; (3) names the category in the host dispatch backstop (`:371`/`:617`). This is **capability-ahead** (the admitted JDBC jars contain no flowable/dynamic task type, so it is exercised by fixtures until 18e admits a jar that contains one), like #18a (KV) and #18b (rendering).

**Tech Stack:** Java 25 (plugin host, Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Kestra `96893b589` (`io.kestra.core.models.tasks.FlowableTask`, `io.kestra.core.models.triggers.AbstractTrigger`).

## Global Constraints

- Base branch `feat-workflow-18c-plugin-host-interfaces`, off fresh `main` (`776f910b8`, the #18b merge). Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (a new `catalog.json` key only). Task 0 confirms.
- **No new runtime capability.** #18c does not run, poll, or admit any flowable / dynamic-result / trigger task. No multi-round host, no `resolveNexts`, no sub-plan return. Running a plugin flowable is a possible future **18f**, out of scope.
- **Trigger refusal is LIVE; flowable is capability-ahead.** Task 0 measured `excluded` = exactly the 3 admitted JDBC triggers (`io.kestra.plugin.jdbc.{mysql,postgresql,trino}.Trigger`) and **zero** flowable/dynamic types. So the **trigger** named-refusal is a real, user-facing improvement today (those types are currently refused generically); the **flowable** named-refusal has no live type and is exercised **synthetically** (an injected `excluded` entry via `type_refusal_in`), going live when 18e admits a jar containing a flowable. Do not invent a jar to make flowable live.
- **`ForEachItem` is NOT a valid test type** (Task 0 verdict): it is neither native-ported nor in Kestra `core-2.0.0-rc13`; unprefixed it is already `unsupported_flow_task`, prefixed it is the generic refusal — it would never appear in `excluded`. Supersedes the spec §2.2 example. Task 2's flowable test uses a **synthetic** FQCN (`io.example.flow.Fan`) injected into a `Catalog`, never a `core.flow.*` type.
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

- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify, Task 1)* — add a package-private `static String exclusionCategory(Class<?> cls)` returning a stable category token (the existing `exclusion(cls)` keeps returning the human stderr string); `describe`'s return-map (`:606-609`) puts an `excluded` map (FQCN → category token) beside `classes`. **No change to the host dispatch gates** (`:337` catalog gate / `:371` deep backstop): Task 0 found `:371` is dead for catalog-gated types (`:337` fires first) and the save-time refusal is the real gate, so a host-backstop message change is YAGNI and dropped.
- `crates/egret-workflow/src/plugins/catalog.json` *(regenerate, Task 1)* — gains the `excluded` object; with the current lock it is exactly the 3 JDBC triggers (`io.kestra.plugin.jdbc.{mysql,postgresql,trino}.Trigger` → `"trigger"`). `lockSha256` unchanged; the only byte diff is the new `"excluded"` block (lands alphabetically between `classes` and `kestra`).
- `crates/egret-workflow/src/plugins/mod.rs` *(modify, Task 2)* — `Catalog` gains `#[serde(default)] excluded: BTreeMap<String, String>` (category token as a plain string, matching the host's emitted token; no enum/serde-rename coupling); a `lookup_excluded(type_id) -> Option<&str>` helper; a testable `type_refusal_in(&Catalog, type_id)` seam (current `type_refusal` body moves there, reads the injected catalog) with `type_refusal(type_id)` the thin wrapper over `catalog()`; `type_refusal_in` consults `excluded` and returns a category-specific `PluginRefusal`.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify, Task 1)* — `exclusionCategory` on real classpath classes: `If`/`Switch`/`Dag`/`Pause`/`AllowFailure` (FlowableTask) and `Subflow` (ExecutableTask) → `"flowable-or-dynamic"`; a JDBC `.Trigger` → `"trigger"`; an admitted JDBC `Query` → `null`. Extend the existing `describe_lists_the_runnable_task_classes_and_nothing_else` test (`:476`) to assert the 3 trigger entries in `catalog.excluded`.
- `crates/egret-workflow/src/plugins/mod.rs` tests (in-crate `#[cfg(test)]`) *(modify, Task 2)* — `catalog()` parses the embedded catalog's `excluded` (the 3 triggers) and a hand-written catalog without `excluded` (→ empty map); `lookup_excluded` maps a prefixed type to its token.
- `crates/egret-workflow/src/spec/validate.rs` tests + `crates/egret-workflow/tests/plugins_gate.rs` *(modify, Task 2)* — a real `kestra.<postgresql.Trigger>` → `unsupported_plugin_trigger` naming #18d (**update** the existing `plugins_gate.rs:128-140` assertion, which pins the old generic message for that type); a synthetic injected flowable → `unsupported_plugin_flowable`; an unknown `kestra.` type → the generic refusal (no regression; `unrunnable.rs:196`'s `io.example.Nope` pin stays); an admitted type → accepted.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — §7 line 621 (`Interfaces run`) + line 93 (#18): "Flowable and dynamic-result plugin tasks" refused **by name** since #18c (flowable synthetic/capability-ahead; the 3 JDBC triggers refused naming #18d live); cross-reference native flowables and a possible 18f.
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
- Consumes: Task 0's `exclusion(cls)` return set + the category mapping (§2.3); `describe`'s return-map site (`:606-609`); the raw `java … EgretPluginHost describe target/plugins` regeneration command (no repo wrapper — Task 0 records the exact `-cp`).
- Produces: `catalog.json` shape `{ classes, excluded, kestra, lockSha256 }` (keys alphabetical — the mapper sorts) where `excluded` is `{ FQCN: "<token>" }`, token ∈ {`trigger`, `flowable-or-dynamic`, `abstract`, `native`, `needs-storage`, `not-runnable`}. With the current lock, `excluded` = the 3 JDBC triggers → `"trigger"`. Task 2's Rust parser reads `excluded`.

- [ ] **Step 1: Write the failing Java test.** In `EgretPluginHostTest`, add a test driving `exclusionCategory` directly on real classpath classes (Task 0 confirmed these are on the test classpath via `core-2.0.0-rc13`; they are NOT in the scanned jars, so call the method directly rather than through a jar scan):

```java
@Test
void exclusion_category_tokens_each_kind() {
    // FlowableTask implementations (If/Switch/Dag/Pause/AllowFailure) and the
    // ExecutableTask (Subflow) are "flowable-or-dynamic".
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.core.flow.If.class)).isEqualTo("flowable-or-dynamic");
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.core.flow.Switch.class)).isEqualTo("flowable-or-dynamic");
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.core.flow.Subflow.class)).isEqualTo("flowable-or-dynamic");
    // A JDBC trigger is "trigger"; an admitted JDBC task is null (not excluded).
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.postgresql.Trigger.class)).isEqualTo("trigger");
    assertThat(EgretPluginHost.exclusionCategory(io.kestra.plugin.jdbc.mysql.Query.class)).isNull();
}
```

- [ ] **Step 2: Run it to verify it fails.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest#exclusion_category_tokens_each_kind`. Expected: FAIL (`exclusionCategory` undefined / `exclusion` is `private`).
- [ ] **Step 3: Add `exclusionCategory`.** Add a **package-private** `static String exclusionCategory(Class<?> cls)` returning the stable token (null for an admitted runnable). Keep the existing `exclusion(cls)` returning the human stderr string unchanged. **Order is load-bearing** (Task 0: `AbstractBranch` is abstract AND flowable, so flowable must win): trigger → flowable/executable → not-runnable → abstract → native → needs-storage → null.

```java
static String exclusionCategory(Class<?> cls) {
    if (AbstractTrigger.class.isAssignableFrom(cls)) return "trigger";
    if (FlowableTask.class.isAssignableFrom(cls) || ExecutableTask.class.isAssignableFrom(cls)) return "flowable-or-dynamic";
    if (!Task.class.isAssignableFrom(cls) || !RunnableTask.class.isAssignableFrom(cls)) return "not-runnable";
    if (java.lang.reflect.Modifier.isAbstract(cls.getModifiers())) return "abstract";
    if (NATIVE_TYPES.contains(cls.getName())) return "native";
    return NEEDS_STORAGE.containsKey(cls.getName()) ? "needs-storage" : null;
}
```

Add imports `io.kestra.core.models.tasks.FlowableTask` and `io.kestra.core.models.tasks.ExecutableTask` if absent (`AbstractTrigger`, `Task`, `RunnableTask` are already imported). `ExecutableTask` captures the dynamic-result / `ForEachItem`-style (`Subflow`) family (spec's "dynamic-result" — Task 0: it has no distinct interface beyond `FlowableTask`/`ExecutableTask`).

- [ ] **Step 4: Emit `excluded` into the catalog.** In `describe`, the loop already fills the local `Map<String,String> excluded` (`:582`, `:596-597`) with the human reason. Change those two put sites to store `exclusionCategory(cls)` (the token) rather than the human string (the human string stays in the `System.err.println` at `:603`). In the return map (`:606-609`) add `catalog.put("excluded", excluded)` after the `classes` put.
- [ ] **Step 5: Extend the existing describe test.** In `describe_lists_the_runnable_task_classes_and_nothing_else` (`EgretPluginHostTest.java:476`), add assertions that the built catalog's `excluded` map has exactly the 3 keys `io.kestra.plugin.jdbc.{mysql,postgresql,trino}.Trigger`, each `"trigger"`.
- [ ] **Step 6: Run the Java tests.** Step-2 command for the new test (PASS); then full `just test-plugin-host` (with `JAVA_HOME`): expected `BUILD SUCCESS`, all plugin-host tests green.
- [ ] **Step 7: Regenerate `catalog.json`.** Run the raw `describe` command Task 0 recorded (`<corretto-25>/bin/java -cp 'target/classes:target/lib/*:target/plugins/*' io.kestra.core.runners.EgretPluginHost describe target/plugins > ../crates/egret-workflow/src/plugins/catalog.json` from `plugin-host/`, after `fetch-plugins.sh`). Confirm with `git diff crates/egret-workflow/src/plugins/catalog.json` that the **only** change is the new `"excluded"` block holding exactly the 3 triggers, and `"lockSha256"` is byte-identical (`e318ddd3…690a`).
- [ ] **Step 8 (controller commits).** Stage `EgretPluginHost.java`, `EgretPluginHostTest.java`, `catalog.json` by explicit path. Commit: `feat(workflow): plugin host describe records excluded-class categories (#18c)`.

---

## Task 2: Rust — parse `excluded` and refuse excluded plugin types by name

**Files:**
- Modify: `crates/egret-workflow/src/plugins/mod.rs` (`Catalog.excluded`, `ExcludedCategory`, `lookup_excluded`, `type_refusal`)
- Test: in-crate `#[cfg(test)]` in `plugins/mod.rs` (parse + `lookup_excluded`) and `spec/validate.rs` (the named refusals + no-regression)

**Interfaces:**
- Consumes: Task 1's `catalog.json` `excluded` map (`{FQCN: token}` strings); `type_refusal` (`plugins/mod.rs:424-460`); the `refusal(code, path, message)` constructor (`:239-248`); `PREFIX` (`:63`); `crate::spec::registry::known_type`; the routing through `validate_plugin_tasks` (`validate.rs:1064`).
- Produces: `Catalog.excluded: BTreeMap<String, String>` (`#[serde(default)]`, token as plain string); `pub(crate) fn lookup_excluded_in(cat: &Catalog, type_id: &str) -> Option<&str>`; a testable `pub(crate) fn type_refusal_in(cat: &Catalog, type_id: &str) -> PluginRefusal` seam (current `type_refusal` body moves here) with `type_refusal(type_id)` the thin wrapper over `catalog()`; two codes `CODE_TYPE_PLUGIN_FLOWABLE = "unsupported_plugin_flowable"` and `CODE_TYPE_PLUGIN_TRIGGER = "unsupported_plugin_trigger"`.

- [ ] **Step 1: Write the failing Rust tests.** In `plugins/mod.rs` `#[cfg(test)]`, drive `type_refusal_in` over a synthetic `Catalog` for the flowable case (no real flowable exists — Task 0), and over the real embedded `catalog()` for the live trigger case:

```rust
#[test]
fn an_excluded_flowable_type_is_refused_naming_native_flowables() {
    // Synthetic: no real flowable is in the catalog (Task 0). Inject one.
    let mut cat = catalog().clone();
    cat.excluded.insert("io.example.flow.Fan".to_string(), "flowable-or-dynamic".to_string());
    let r = type_refusal_in(&cat, "kestra.io.example.flow.Fan");
    assert_eq!(r.code, CODE_TYPE_PLUGIN_FLOWABLE);
    assert!(r.message.contains("egret runs these natively"));
    assert!(r.message.contains("ForEach"));
}

#[test]
fn an_excluded_trigger_type_is_refused_naming_18d() {
    // Live: the embedded catalog already lists the 3 JDBC triggers (Task 0).
    let r = type_refusal_in(catalog(), "kestra.io.kestra.plugin.jdbc.postgresql.Trigger");
    assert_eq!(r.code, CODE_TYPE_PLUGIN_TRIGGER);
    assert!(r.message.contains("18d"));
}

#[test]
fn an_unknown_plugin_type_still_gets_the_generic_refusal() {
    let r = type_refusal_in(catalog(), "kestra.io.example.Nope");
    assert_eq!(r.code, CODE_TYPE_UNKNOWN); // unchanged generic path
}

#[test]
fn a_catalog_without_excluded_parses_to_an_empty_map() {
    let c: Catalog = serde_json::from_str(r#"{"lockSha256":"x","classes":{},"kestra":"t"}"#).unwrap();
    assert!(c.excluded.is_empty());
}
```

- [ ] **Step 2: Run them to verify they fail.** `cargo test -p egret-workflow --lib plugins::`. Expected: FAIL — `type_refusal_in`/`CODE_TYPE_PLUGIN_*` undefined, `Catalog` has no `excluded`, `Catalog` is not `Clone` with the field.
- [ ] **Step 3: Add the `excluded` field + lookup.** In `plugins/mod.rs`, extend `Catalog` (keep `#[derive(Debug, Clone, Deserialize)]`):

```rust
#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    #[serde(rename = "lockSha256")]
    pub lock_sha256: String,
    pub classes: BTreeMap<String, PluginClass>,
    #[serde(default)]
    pub excluded: BTreeMap<String, String>,
}

/// The excluded-category token a `kestra.<FQCN>` type names in `cat`, if any.
pub(crate) fn lookup_excluded_in<'a>(cat: &'a Catalog, type_id: &str) -> Option<&'a str> {
    let fqcn = type_id.strip_prefix(PREFIX)?;
    cat.excluded.get(fqcn).map(String::as_str)
}
```

`#[serde(default)]` is load-bearing (a pre-18c catalog has no `excluded`). The token is a plain string matching Task 1's host output exactly (`flowable-or-dynamic`, `trigger`, …) — no enum/serde-rename to drift from the host.

- [ ] **Step 4: Add the two codes and the `type_refusal_in` seam.** Define `pub(crate) const CODE_TYPE_PLUGIN_FLOWABLE: &str = "unsupported_plugin_flowable";` and `pub(crate) const CODE_TYPE_PLUGIN_TRIGGER: &str = "unsupported_plugin_trigger";` beside the other `CODE_*` consts (`:165-175`), and add both to the module-doc bullet list (`:31-48`). Rename the current `fn type_refusal(type_id)` body to `pub(crate) fn type_refusal_in(cat: &Catalog, type_id: &str) -> PluginRefusal` (its existing logic uses `catalog()` internally only via `known_type`, which is global — keep that), consult `excluded` at the top, and keep `type_refusal` as the wrapper:

```rust
pub(crate) fn type_refusal_in(cat: &Catalog, type_id: &str) -> PluginRefusal {
    if let Some(token) = lookup_excluded_in(cat, type_id) {
        match token {
            "flowable-or-dynamic" => return refusal(
                CODE_TYPE_PLUGIN_FLOWABLE, "type",
                format!("'{type_id}' is a Kestra flowable / dynamic task; egret runs these natively \
                         — use Sequential, Parallel, Dag, Loop or ForEach"),
            ),
            "trigger" => return refusal(
                CODE_TYPE_PLUGIN_TRIGGER, "type",
                format!("'{type_id}' is a plugin trigger; plugin triggers are not yet supported \
                         (roadmap #18d)"),
            ),
            "abstract" | "not-runnable" => return refusal(
                CODE_TYPE_UNKNOWN, "type", format!("'{type_id}' is not a runnable plugin task"),
            ),
            // "native" / "needs-storage" / anything else: fall through to the existing message.
            _ => {}
        }
    }
    // ---- existing body unchanged below this line ----
    if let Some(hint) = bare_hint(type_id) { /* … */ }
    // … strip_prefix, native check, generic "not in the plugin catalog" …
}

fn type_refusal(type_id: &str) -> PluginRefusal { type_refusal_in(catalog(), type_id) }
```

Keep `type_refusal` private (its callers `parse`/`bare_plugin_types` are in-module); `type_refusal_in` is `pub(crate)` for the tests.

- [ ] **Step 5: Run the Rust tests to verify they pass.** `cargo test -p egret-workflow --lib plugins::`. Expected: PASS, no existing in-crate test broken.
- [ ] **Step 6: Update the integration test Task 0 flagged.** `crates/egret-workflow/tests/plugins_gate.rs:128-140` (`a_bare_catalog_fqcn_is_refused_with_the_prefixed_hint`) asserts the OLD generic message for `kestra.io.kestra.plugin.jdbc.postgresql.Trigger`; that type is now in `excluded`, so update that assertion to expect `CODE_TYPE_PLUGIN_TRIGGER` / `"unsupported_plugin_trigger"` and the #18d message (keep the rest of the test's cases — a genuinely bare/unknown FQCN — intact). Leave `src/spec/unrunnable.rs:196` (`io.example.Nope` → `CODE_TYPE_UNKNOWN`) as the generic-unknown pin. Run `cargo test -p egret-workflow --test plugins_gate` (pure, no DB for `errors_of`; use `EGRET_ALLOW_DB_SKIP` if the DB-gated items in that file demand it).
- [ ] **Step 7: Rust gates.** `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`. All clean.
- [ ] **Step 8 (controller commits).** Stage `plugins/mod.rs` and `tests/plugins_gate.rs` by explicit path. Commit: `feat(workflow): refuse excluded (flowable/dynamic/trigger) plugin types by name (#18c)`.

---

## Task 3: Roadmap bookkeeping + census note (docs-only)

**Files:**
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (§7 line 621 + line 93)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (census note)

**Why no host backstop here:** Task 0 found the host's **first** gate for a non-catalog type is `EgretPluginHost.java:337` ("not in the plugin host's catalog"), which fires *before* the `:371` "not a runnable task" deep backstop — so `:371` is dead for catalog-gated types, and the real, user-facing gate is the **save-time** refusal (Task 2). A flow with an excluded type is rejected at publish and never reaches the host. Naming the category in a host backstop would be gold-plating an abnormal (hand-crafted-`task.json`) path — YAGNI — so Task 3 makes no Java change.

**Interfaces:**
- Consumes: the Task 1/2 outcomes (host `excluded` emission; Rust named refusals; the live 3-trigger / synthetic-flowable split).
- Produces: the roadmap rows marking #18c done; a census note. No code, no tests.

- [ ] **Step 1: Roadmap bookkeeping.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`: (a) line 621 `Interfaces run` row — change "flowables and dynamic-result tasks are refused" to note they are **refused by name at save since #18c** (flowable via the catalog `excluded` map, synthetic/capability-ahead until 18e admits a jar carrying one; egret runs flowables natively, a possible 18f would run them in the host), and that the **3 admitted JDBC triggers** are refused naming #18d; (b) line 93 (#18) — note 18c done (named refusals + the `excluded` catalog seam), 18e owes jars that make flowable live, 18d owes triggers. Keep wording factual; no measurement claims beyond what Tasks 1–2 proved.
- [ ] **Step 2: Census note.** In `crates/egret-workflow/src/spec/schema/README.md`, add a one-line note that the catalog's new `excluded` map records interface admissibility (not a flow/task property), so it is not a `property-treatment.json` cell and #18c moves no census cell.
- [ ] **Step 3: Gate re-check.** `cargo check -p egret-workflow` (the README/roadmap are docs, but confirm the Task 2 code still builds clean at branch head). No test change in this task.
- [ ] **Step 4 (controller commits).** Stage the two files by explicit path. Commit: `docs(workflow): record #18c interface refusals in roadmap + census (#18c)`.

---

## Whole-branch review + finish

After Task 3, dispatch the whole-branch review (most capable model) per subagent-driven-development. On MERGEABLE: controller opens the PR (`feat(workflow): plugin-host interface refusals (flowable & dynamic-result) [#18c]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. The owed combined #18 docs follow-up (user-facing `egret-data/docs`) covers #18c's named refusals; next free KI id = **KI-372** (only if a user-visible gap remains — none expected, since this replaces a generic refusal with a clearer one).

---

## Self-review (writing-plans)

- **Spec coverage:** §2.1/§2.2/§2.3→Task 0 (findings folded above); §3.1 (host describe)→Task 1; §3.2 (Rust refusal)→Task 2; §3.3 (host backstop)→**dropped** (Task 0: `:371` dead for catalog-gated types; save-time gate is real; recorded in Task 3's "Why no host backstop"); §4 (error handling / compat)→Global Constraints + Task 2 Steps 3–4 (`#[serde(default)]`); §5 (testing)→each task's tests; §6 (gaps)→Global Constraints + Task 3; §7 (bookkeeping)→Task 3. No gap; the §3.3 drop is a measured YAGNI, not a missing requirement.
- **Type consistency:** the category token is a **plain string** end-to-end — Java `exclusionCategory` returns `"flowable-or-dynamic"` / `"trigger"` / …; Task 1's catalog emits them; Rust `Catalog.excluded: BTreeMap<String,String>` parses them; `type_refusal_in` matches on those exact `&str` literals. No enum/serde-rename to drift. Codes `unsupported_plugin_flowable` / `unsupported_plugin_trigger` (consts `CODE_TYPE_PLUGIN_FLOWABLE`/`CODE_TYPE_PLUGIN_TRIGGER`) used identically in Task 2 code and tests.
- **Placeholder scan:** no `<… from Task 0>` markers remain — Task 0 ran and its findings are folded (synthetic `io.example.flow.Fan` for flowable; real `io.kestra.plugin.jdbc.postgresql.Trigger` for trigger). Every code step carries real code.
