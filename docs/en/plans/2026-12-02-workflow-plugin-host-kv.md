# Workflow plugin-host `namespaceKv()` bridge + RunContext taxonomy — package #18a Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a Kestra plugin task running in egret's plugin host read and write the KV store through `RunContext.namespaceKv()`, and turn the other nine unprovided `RunContext` methods into a classified kept-by-design (§3.1/§3.2) refusal taxonomy.

**Architecture:** The host is a one-shot JVM subprocess (`task.json` in, `::{"outputs":…}::` marker out; `EgretPluginHost`/`ShimRunContext`). KV flows exactly as the already-bridged internal storage and namespace files do: the Rust handler (`worker/handlers/kestra.rs`) **stages** the flow-namespace's KV (own namespace + children) into a new `task.json` `kv` array; a new Java `EgretKVStore` serves reads from it and **records** `put`/`delete` mutations; the host prints them on a new `::{"kv":…}::` marker; the Rust handler **harvests** that marker (a new `CommandsResult`/`Outcome` field) and, **on a clean exit (0), applies the mutations through egret's existing KV write path (`set`/`put_merge`/`delete`) at handler time — the same way the `core.kv` task handlers write — made re-claim-safe by `CreatedBy::TaskRun` idempotence** (`reclaimed()`). A non-zero exit applies nothing. (This is *not* the #15 fenced-transaction pattern: KV writes touch the object store, which cannot join the Postgres outcome transaction — controller ruling 2026-12-02, matching `core.kv`.) The nine remaining exit-4 methods keep throwing `EgretUnsupported` (exit code 4 unchanged) but with new §3.1/§3.2 messages.

**Tech Stack:** Java 25 (plugin host, Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Measured against Kestra `96893b589` (`io.kestra.core.storages.kv.KVStore`).

## Global Constraints

- Base branch `feat-workflow-18a-plugin-host-kv`, off fresh `main` (at plan time `58761c50d`, the #17a merge). Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no new table (KV already has its store). Task 0 confirms.
- **Read scope = the flow's own namespace and its children**, never the whole workspace (the one-shot host has no live DB connection; spec §3.1). A `namespaceKv(ns).get(key)` for anything outside that set returns empty, never exit 4.
- **Write scope = the flow's own namespace only** (egret's existing `Set`/`Put`/`Delete` rule, `worker/handlers/kv.rs`). A `put`/`delete` on any other namespace is refused in-host (exit 2) and re-checked on write-back.
- **KV writes apply only on a clean plugin exit (0)**, at **handler time** through egret's existing `set`/`put_merge`/`delete` (the `core.kv` handler path), made re-claim-safe by `CreatedBy::TaskRun` idempotence (`reclaimed()` → `KvWritten::Already`/`Deleted::Already`). A non-zero exit applies nothing. **Not** the #15 fenced-transaction pattern — KV touches the object store, which cannot join the Postgres outcome txn, and that txn is retried (controller ruling 2026-12-02). The "non-zero exit ⇒ no writes" guarantee holds; atomic-with-outputs does not, exactly as `core.kv` itself is not.
- egret's existing KV value-size / density / digit caps apply on write-back (W9c §15); a violation **fails the task run** with the KV error.
- The `::{"kv":…}::` marker line is **unmasked**, like the outputs line (W5b §6).
- The exit protocol is unchanged: `0` ok, `2` refused/invalid, `3` plugin threw, `4` needs-what-egret-does-not-provide (`EgretUnsupported`). The taxonomy changes the exit-4 *messages*, not the codes.
- `logFileURI` stays refused (classified §3.2); no new capability beyond `namespaceKv`.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; scoped tests include `--test kestra_plugin_host` (and whichever binary Task 0 finds the plugin-task tests in) plus any suite Task 0's grep sweep flags. Java gate: `mvn -f plugin-host/pom.xml verify` (after `plugin-host/fetch-plugins.sh plugin-host/target/plugins`), i.e. `just test-plugin-host`. Read the real `test result:` / Maven `BUILD SUCCESS` line, never a `| tail`'d exit code. No `timeout` (not on macOS). Postgres for DB-gated Rust tests: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret`.
- Docs: user-visible; the bilingual `egret-data/docs` update is owed as a combined #18 follow-up docs PR (out of scope here; Task 4 updates only the in-repo roadmap + plan-adjacent notes).

---

## File Structure

- `plugin-host/src/main/java/io/kestra/core/runners/EgretKVStore.java` *(create)* — a `KVStore` over `task.json`'s staged `kv` entries; read methods serve them, `put`/`delete` record mutations for collection. One responsibility: the KV bridge data structure.
- `plugin-host/src/main/java/io/kestra/core/runners/ShimRunContext.java` *(modify)* — `namespaceKv(ns)` returns an `EgretKVStore` (was `throw EgretUnsupported`); hold the staged KV + the mutation sink; reword the nine kept-refused methods into §3.1/§3.2.
- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify)* — parse `task.json`'s `kv` into the `ShimRunContext`; after a successful `run()`, print the `::{"kv":…}::` marker from the collected mutations.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretKVStoreTest.java` *(create)* — read/list/put/delete over staged entries; key validation; the marker shape.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify)* — end-to-end: a staged `kv`, a run that reads + writes it, the emitted `::{"kv":…}::` line; the foreign-namespace write refusal; the §3.1/§3.2 messages.
- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify)* — a `kv` field on the `task.json` builder struct; stage the flow namespace's KV (own + children) via the KV read primitives; parse the `::{"kv":…}::` marker; apply `put`/`delete` on exit 0.
- `crates/egret-workflow/src/worker/handlers/kv.rs` or the KV store module *(read; possibly a small `pub(crate)` helper)* — reuse `put_merge`/`delete`/`list_live`/`read_value`/`ancestors`; Task 0 records exact signatures and whether a thin helper is needed for the batch apply.
- `crates/egret-workflow/tests/kestra_plugin_host.rs` (name per Task 0 — in practice the in-crate `kestra` tests) *(modify)* — Rust-side staging, marker parsing, handler-time apply (exit-0 only), failure-discards-writes, scope/caps.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 4)* — §7 (RunContext gaps row) + §8 (plugin-KV divergence) updated.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record every finding, with exact file:line, in the task report — later tasks reference it.

- [ ] **BASE + migration.** `git rev-parse HEAD` on `feat-workflow-18a-plugin-host-kv` (off fresh `main`). Confirm no migration is needed (KV store already exists; grep newest `migrations/` number only to record it).
- [ ] **KVStore surface.** In `kestra/core/src/main/java/io/kestra/core/storages/kv/KVStore.java`, record the exact signatures of the six abstract methods (`namespace()`, `put(String, KVValueAndMetadata, boolean)`, `getValue(String)→Optional<KVValue>`, `delete(String)→boolean`, `list()→List<KVEntry>`, `get(String)→Optional<KVEntry>`) and the default methods. Record the shapes/constructors of `KVValueAndMetadata`, `KVValue`, `KVEntry`, `KVMetadata` (fields: value, description, expiration/`creationDate`/`updateDate`), and `KVStore.validateKey`. Confirm whether `KVValue.value()` is `Object` (JSON-deserialized) and how `KVValueAndMetadata` wraps `(KVMetadata, Object value)`.
- [ ] **ShimRunContext anchors.** `ShimRunContext.java`: the current `namespaceKv` (`:340`), the constructor chain + where `storageSpec` is held (`:116-152`), and the exact nine kept-refused method bodies to reword (`logFileURI :334`, `inputAndOutput :353`, `localPath :359`, `decrypt :364`, `encrypt :369`, `acl :374`, `sdk :379`, `cloneForPlugin :384`, `services :389`, `getTaskProperty :394`). Note `EgretUnsupported`'s constructor.
- [ ] **EgretPluginHost anchors.** Where `task.json` is parsed into the `StorageSpec`/`Loaded` (`storageSpec(doc)`, `:347`), where `run()` is invoked and outputs printed (`:220-240`, `outputsLine` `:250`), `exitCodeFor` (`:425`), and the `instanceof RunnableTask` refusal (`:341`). Record how a new `kv` doc section would be read beside `storage`/`namespaceFiles`, and where to print the `::{"kv":…}::` line (after the outputs line, same `MAPPER.writeValueAsString`).
- [ ] **Rust handler anchors.** `worker/handlers/kestra.rs`: the `task.json` builder struct (`:148-174`, the `storage`/`baseUri`/`maxTaskBytes`/`context`/`namespace_files` fields) and its serialization site; the `namespaceFiles` staging code (the pattern to mirror); where the `::{"outputs":…}::` marker is parsed and the `Outcome` built; `outcome_of` and the exit-code mapping (0/2/3/4/other); the flow namespace + workspace in scope at dispatch.
- [ ] **KV primitives + caps.** In the KV store module (imports at `worker/handlers/kv.rs:81`: `put_merge`, `delete`, `read_value`, `list_live`, `namespaces_with_kv`, `ancestors`): record exact signatures (args: pool/txn, workspace_id, namespace, key, value, metadata; return types), whether they take a transaction handle (for the fenced-txn apply), and where the value-size / density / digit caps are enforced (so write-back reuses them, not a re-implementation). Record how `core.kv Set` writes own-namespace-only and how "children" is computed (dot-prefix; `ancestors`/`split`).
- [ ] **Fenced-txn apply site (the #15 pattern).** Find where metrics are inserted after a plugin/task returns (the #15 `insert_metrics` in `claim.rs`, inside the fenced transaction with outputs/files). Record the exact function and txn handle the KV apply must join, so KV writes commit atomically with the outcome and roll back on failure.
- [ ] **Census.** Confirm whether `property-treatment.json` / `measure.rs` track any plugin-host RunContext surface (expected: no — the census tracks flow/task *properties*, not RunContext methods). If it does, record the cells `namespaceKv` would move. If not, record "no census move" (Task 4 just notes it).
- [ ] **Grep-all-tests sweep.** `grep -rn` across `plugin-host/src/test/` and `crates/egret-workflow/tests/` + `src/` for: `namespaceKv`, `EgretUnsupported`, `logFileURI`, `exit 4` / `EXIT_NEEDS_W9`, and the existing refusal strings being reworded. Record every test that pins the OLD `namespaceKv` refusal or an exit-4 message, so Tasks 1–3 update them (the diff-based review cannot see a pre-existing test the change invalidates).
- [ ] **Build commands.** Confirm `just test-plugin-host` = `plugin-host/fetch-plugins.sh plugin-host/target/plugins` then `mvn -f plugin-host/pom.xml verify`; confirm Java 25 (`java -version`). Confirm the Rust binary holding the plugin-task tests (`--test <name>`) and that the DB-gated ones need `DATABASE_URL`.

---

## Task 1: KV read path — stage in, serve reads

**Files:**
- Create: `plugin-host/src/main/java/io/kestra/core/runners/EgretKVStore.java`
- Create: `plugin-host/src/test/java/io/kestra/core/runners/EgretKVStoreTest.java`
- Modify: `plugin-host/src/main/java/io/kestra/core/runners/ShimRunContext.java`, `plugin-host/.../EgretPluginHost.java`, `crates/egret-workflow/src/worker/handlers/kestra.rs`
- Test: `EgretKVStoreTest.java`, `EgretPluginHostTest.java` (read e2e), `tests/kestra_plugin_host.rs` (Rust staging)

**Interfaces:**
- Consumes: Task 0's `KVStore` signatures (`get`/`getValue`/`list`/`namespace`), `KVValue`/`KVEntry` shapes; the `task.json` builder struct and `namespaceFiles` staging pattern; the KV read primitives (`list_live`, `read_value`, `ancestors`).
- Produces: `task.json` carries a `kv` array `[{namespace,key,value,description,expiration}]`; `EgretKVStore` serves reads from it; `ShimRunContext.namespaceKv(ns)` returns an `EgretKVStore` for `ns` (no longer throws).

- [ ] **Step 1 (Java): failing test for `EgretKVStore` reads.** In `EgretKVStoreTest.java`:

```java
@Test
void serves_staged_entries_for_its_namespace() throws Exception {
    var entries = List.of(
        new EgretKVStore.Staged("a.b", "greeting", "hello", null, null),
        new EgretKVStore.Staged("a.b", "count", 3, null, null),
        new EgretKVStore.Staged("a.b.child", "x", "y", null, null));
    var kv = new EgretKVStore("a.b", entries);

    assertThat(kv.namespace()).isEqualTo("a.b");
    assertThat(kv.getValue("greeting").orElseThrow().value()).isEqualTo("hello");
    assertThat(kv.get("count").isPresent()).isTrue();
    assertThat(kv.getValue("missing")).isEmpty();
    assertThat(kv.list().stream().map(KVEntry::key).sorted().toList())
        .isEqualTo(List.of("count", "greeting")); // only this namespace's keys, not a.b.child
}
```

- [ ] **Step 2: run it, verify it fails** (`EgretKVStore` does not exist).

Run: `mvn -f plugin-host/pom.xml test -Dtest=EgretKVStoreTest`
Expected: FAIL (compile error / class not found).

- [ ] **Step 3: implement `EgretKVStore` reads.** A `KVStore` whose read methods serve a per-namespace view of the staged entries. (Confirm `KVValue`/`KVEntry`/`KVValueAndMetadata` constructors against Task 0; the shape below is the intent.)

```java
package io.kestra.core.runners;
// imports: io.kestra.core.storages.kv.{KVStore,KVValue,KVEntry,KVValueAndMetadata,KVMetadata}, java.time.Instant, java.util.*

public final class EgretKVStore implements KVStore {
    /** One entry of task.json's `kv` array. value is the JSON-decoded value. */
    public record Staged(String namespace, String key, Object value, String description, Instant expiration) {}
    /** A recorded mutation, collected after run(). op is "put" or "delete". */
    public record Mutation(String op, String namespace, String key, Object value, String description, Instant expiration) {}

    private final String namespace;
    private final Map<String, Staged> own = new LinkedHashMap<>();   // this namespace's keys
    private final List<Mutation> mutations;                          // shared sink (Task 2)

    public EgretKVStore(String namespace, List<Staged> staged) { this(namespace, staged, new ArrayList<>()); }

    EgretKVStore(String namespace, List<Staged> staged, List<Mutation> sink) {
        this.namespace = namespace;
        this.mutations = sink;
        for (Staged s : staged) if (s.namespace().equals(namespace)) own.put(s.key(), s);
    }

    @Override public String namespace() { return namespace; }

    @Override public Optional<KVEntry> get(String key) {
        return Optional.ofNullable(own.get(key)).map(EgretKVStore::toEntry);
    }
    @Override public Optional<KVValue> getValue(String key) throws java.io.IOException {
        return Optional.ofNullable(own.get(key)).map(s -> new KVValue(s.value()));
    }
    @Override public List<KVEntry> list() { return own.values().stream().map(EgretKVStore::toEntry).toList(); }

    static KVEntry toEntry(Staged s) { /* build KVEntry(key, creationDate=null, updateDate=null, expiration, description) per Task 0 */ }

    // put/delete: Task 2.
    @Override public void put(String key, KVValueAndMetadata value, boolean overwrite) { throw new UnsupportedOperationException("Task 2"); }
    @Override public boolean delete(String key) { throw new UnsupportedOperationException("Task 2"); }

    List<Mutation> mutations() { return mutations; }
}
```

- [ ] **Step 4: run the Java read test, verify it passes.** `mvn -f plugin-host/pom.xml test -Dtest=EgretKVStoreTest`

- [ ] **Step 5 (Java): wire `ShimRunContext.namespaceKv`.** Replace the throwing body (`:340`) so it returns an `EgretKVStore` over the staged entries for `ns`, sharing one mutation sink held on the context:

```java
private final List<EgretKVStore.Staged> stagedKv;          // from EgretPluginHost (task.json "kv")
private final List<EgretKVStore.Mutation> kvMutations = new ArrayList<>();

@Override public KVStore namespaceKv(String namespace) {
    return new EgretKVStore(namespace, stagedKv, kvMutations);  // package-private 3-arg ctor
}
List<EgretKVStore.Mutation> kvMutations() { return kvMutations; }  // read by the host after run()
```

Add a constructor parameter (or setter) for `stagedKv`, defaulting to `List.of()` so existing constructors/tests still compile.

- [ ] **Step 6 (Java): parse `task.json` "kv" in `EgretPluginHost`.** Beside `storageSpec(doc)`, read an optional `kv` array into `List<EgretKVStore.Staged>` and pass it to the `ShimRunContext`. An absent/empty `kv` ⇒ `List.of()`. A malformed entry ⇒ `Refused` (exit 2), same as the `storage`/`namespaceFiles` validation.

- [ ] **Step 7 (Java): e2e read test.** In `EgretPluginHostTest.java`, add a `task.json` with a `kv` entry and a task that reads it (a test task, or assert via a `ShimRunContext` built from the parsed doc that `namespaceKv("a.b").getValue("k")` returns it). Run `mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTest`.

- [ ] **Step 8 (Rust): failing test for KV staging.** In `tests/kestra_plugin_host.rs` (name per Task 0), a test that builds a plugin task.json for a flow in namespace `a.b` with KV entries in `a.b`, `a.b.child` and `other.ns`, and asserts the serialized `kv` array contains the first two (own + child) and **not** `other.ns`, each `{namespace,key,value,description,expiration}`.

- [ ] **Step 9 (Rust): run it, verify it fails** (no `kv` field yet).

- [ ] **Step 10 (Rust): stage KV into task.json.** Add a `kv: Vec<StagedKv>` field to the builder struct; populate it from the KV read primitives (`list_live` for the flow's own namespace and its children via `ancestors`/dot-prefix, `read_value` for each), scoped to the execution's workspace. Serialize beside `namespace_files`.

```rust
#[derive(serde::Serialize)]
struct StagedKv { namespace: String, key: String, value: serde_json::Value,
                  description: Option<String>, expiration: Option<String> }
```

- [ ] **Step 11 (Rust): run the staging test, verify it passes.**

- [ ] **Step 12: leave uncommitted for review** (controller commits). Report the Java + Rust test names run and their `BUILD SUCCESS` / `test result:` lines.

---

## Task 2: KV write path — record, emit, apply at handler time (exit-0, idempotent)

**Files:**
- Modify: `plugin-host/.../EgretKVStore.java`, `ShimRunContext.java`, `EgretPluginHost.java`, `EgretKVStoreTest.java`, `EgretPluginHostTest.java`
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs`, `tests/kestra_plugin_host.rs`

**Interfaces:**
- Consumes: Task 1's `EgretKVStore` + shared `Mutation` sink + `ShimRunContext.kvMutations()`; Task 0's `set`/`put_merge`/`delete` signatures (all `&PgPool`, `CreatedBy::TaskRun`), the caps enforcement site (`check_readable`/`readable`), the marker-ingest site `commands.rs:954-976` (`ingest_line`, which today reads only `outputs`/`egretFailure`), `CommandsResult` (`commands.rs:501`, derives `Default/Eq`), and the `Outcome` struct (`mod.rs:453`) + the handler-time write pattern of the `core.kv` handlers (`worker/handlers/kv.rs:536`, the `by(task)=TaskRun` write + `split(...)` error map).
- Produces: `put`/`delete` record a `Mutation`; the host prints `::{"kv":[…]}::` after a clean run; the Rust handler **harvests** the marker into a new `CommandsResult.kv` + `Outcome.kv` field (byte-capped like `max_vars_bytes`), and on exit 0 **applies** each mutation at handler time via `set`/`put_merge`/`delete` with `CreatedBy::TaskRun` (idempotent on re-claim), discarding them on any non-zero exit; a foreign-namespace write is refused (exit 2 in-host, and the own-namespace rule in `access.rs:206` fails the run on write-back); a cap violation fails the run.

- [ ] **Step 1 (Java): failing test for record + marker.** In `EgretKVStoreTest.java`:

```java
@Test
void put_and_delete_record_mutations_for_this_namespace() throws Exception {
    var sink = new ArrayList<EgretKVStore.Mutation>();
    var kv = new EgretKVStore("a.b", List.of(), sink);
    kv.put("k", new KVValueAndMetadata(new KVMetadata("note", null), "v"), true);
    kv.delete("old");
    assertThat(sink).extracting(EgretKVStore.Mutation::op, EgretKVStore.Mutation::key)
        .containsExactly(tuple("put", "k"), tuple("delete", "old"));
    assertThat(sink.get(0).value()).isEqualTo("v");
}

@Test
void put_validates_the_key() {
    var kv = new EgretKVStore("a.b", List.of());
    assertThatThrownBy(() -> kv.put("", new KVValueAndMetadata(new KVMetadata(null, null), "v"), true))
        .isInstanceOf(IllegalArgumentException.class); // KVStore.validateKey
}
```

- [ ] **Step 2: run it, verify it fails.** `mvn -f plugin-host/pom.xml test -Dtest=EgretKVStoreTest`

- [ ] **Step 3: implement `put`/`delete`.** Record a `Mutation`; call `KVStore.validateKey(key)` first; respect `overwrite` against `own`+pending (a non-overwrite `put` of an existing key throws, Kestra semantics — confirm the exact exception in Task 0). `delete` returns whether the key existed in `own` or a pending put.

- [ ] **Step 4: run it, verify it passes.**

- [ ] **Step 5 (Java): emit the `::{"kv":…}::` marker.** In `EgretPluginHost`, after a successful `run()` and the outputs line, if `runContext.kvMutations()` is non-empty print `"::" + MAPPER.writeValueAsString(Map.of("kv", mutations)) + "::"`. Each mutation serializes as `{op,namespace,key,value?,description?,expiration?}`. Not masked (same as outputs).

- [ ] **Step 6 (Java): e2e write test.** In `EgretPluginHostTest.java`, a run whose task writes a KV entry; assert the emitted `::{"kv":…}::` line parses to the expected mutation. Add a test that a write to a namespace other than the flow's own is refused (exit 2) — see Step 11 for where the own-namespace check lives (in-host, from `task.json`'s flow namespace). Run `-Dtest=EgretPluginHostTest`.

- [ ] **Step 7 (Rust): failing test for marker parsing.** In `tests/kestra_plugin_host.rs`, feed a fake host stdout containing an outputs line and a `::{"kv":[{"op":"put",...},{"op":"delete",...}]}::` line; assert the handler parses both mutations.

- [ ] **Step 8: run it, verify it fails.**

- [ ] **Step 9 (Rust): harvest the `kv` marker.** In `commands.rs` `ingest_line` (`:954-976`, under `host_protocol`), add a `kv` branch beside `outputs`/`egretFailure`: capture the array into a new `CommandsResult.kv: serde_json::Value` field (`:501`; it derives `Default/Eq`, so `Value` is fine), byte-capped like `max_vars_bytes`. Thread it to a new `Outcome.kv` field (`mod.rs:453`), updating the `Outcome` literals Task 0 listed (`container.rs:107/121`, `tests/worker.rs:774/10304/10312/15449`) with `..Default::default()` / `..Outcome::...` where possible. Parse the array into `Vec<KvMutation>` at apply time:

```rust
#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum KvMutation {
    Put { namespace: String, key: String, value: serde_json::Value,
          description: Option<String>, expiration: Option<String> },
    Delete { namespace: String, key: String },
}
```

- [ ] **Step 10: run it, verify it passes.**

- [ ] **Step 11 (Rust): failing test for apply + scope + atomicity.** DB-gated (`DATABASE_URL`). Three cases: (a) exit 0 with a `put` to the flow's own namespace → `core.kv Get` reads it back after the task; (b) exit 0 with a `put`/`delete` to a **foreign** namespace → the task run fails with the own-namespace rule, nothing written; (c) a **non-zero** exit with a pending `put` → nothing written.

- [ ] **Step 12: run it, verify it fails.**

- [ ] **Step 13 (Rust): apply the mutations at handler time.** In `kestra.rs`'s `TaskHandler::run`, after `outcome_of` returns a succeeded outcome (exit 0) and before the outcome is handed back for committing, apply each `KvMutation` with the `core.kv` write path — `set`/`put_merge` for `Put` (build `NewValue`/`KvData` from the JSON + metadata) and `delete` for `Delete` — each with `by = CreatedBy::TaskRun { execution: task.execution_id, task_run: task.run_id }` so a re-claim re-applies idempotently (`reclaimed()` → `Already`). Build the `Grant`/`KvKey` as the `core.kv` handlers do (`worker/handlers/kv.rs`), which already enforces the own-namespace write rule (`access.rs:206`) and the caps (`check_readable`); map a write error with the same `split(...)` helper so a scope/cap violation **fails the run**. A non-terminal/non-zero exit never reaches this apply. Do NOT place these `&PgPool` calls inside `apply_outcome_on`/`transaction!` (Task 0 Finding A).

- [ ] **Step 14: run it, verify it passes** (all three cases).

- [ ] **Step 15: leave uncommitted.** Report every Java + Rust test run with its real result line.

---

## Task 3: Classify the nine kept-refused RunContext methods

**Files:**
- Modify: `plugin-host/.../ShimRunContext.java`, `plugin-host/.../EgretPluginHostTest.java` (or a new `ShimRunContextTest.java` — per Task 0's existing-test map)

**Interfaces:**
- Consumes: Task 0's nine method anchors + `EgretUnsupported`.
- Produces: each of `logFileURI`, `inputAndOutput`, `localPath`, `encrypt`, `decrypt`, `acl`, `sdk`, `cloneForPlugin`, `services`, `getTaskProperty` throws `EgretUnsupported` (exit 4 unchanged) with a message carrying its class — `(plugin host §3.1)` for security/isolation, `(plugin host §3.2)` for the execution model — and, where one exists, what to use instead.

- [ ] **Step 1: failing test for the taxonomy messages.** Assert each method throws `EgretUnsupported` whose message contains the right class marker and guidance, e.g.:

```java
@Test
void security_methods_are_refused_as_3_1() {
    var c = new ShimRunContext(Path.of(System.getProperty("java.io.tmpdir")));
    assertThatThrownBy(c::localPath).isInstanceOf(EgretUnsupported.class)
        .hasMessageContaining("(plugin host §3.1)");
    assertThatThrownBy(() -> c.decrypt("x")).hasMessageContaining("(plugin host §3.1)");
    assertThatThrownBy(c::acl).hasMessageContaining("(plugin host §3.1)");
}

@Test
void model_methods_are_refused_as_3_2() {
    var c = new ShimRunContext(Path.of(System.getProperty("java.io.tmpdir")));
    assertThatThrownBy(c::sdk).hasMessageContaining("(plugin host §3.2)");
    assertThatThrownBy(c::services).hasMessageContaining("(plugin host §3.2)");
    assertThatThrownBy(c::logFileURI).hasMessageContaining("(plugin host §3.2)");
    assertThatThrownBy(c::cloneForPlugin /* pass a dummy Plugin per Task 0 */).hasMessageContaining("(plugin host §3.2)");
}
```

- [ ] **Step 2: run it, verify it fails** (current messages lack the markers).

- [ ] **Step 3: reword the nine methods.** Keep `throw new EgretUnsupported(...)` (exit 4), add the class marker + guidance. §3.1: `localPath` ("reads files outside the working directory (plugin host §3.1)"), `encrypt`/`decrypt` ("egret's host holds no author secret key (plugin host §3.1)"), `acl` ("egret has no Kestra namespace ACLs (plugin host §3.1)"). §3.2: `sdk`/`services`/`getTaskProperty` ("needs a Kestra server / application context egret's host does not run (plugin host §3.2)"), `cloneForPlugin` ("nested task runners are egret's native flowables (plugin host §3.2)"), `inputAndOutput` ("no plugin egret admits calls it (plugin host §3.2)"), `logFileURI` ("egret keeps a task's logs in its log store, not a file in internal storage (plugin host §3.2)").

- [ ] **Step 4: run it, verify it passes.** Also run the full `EgretPluginHostTest` to confirm no existing message assertion broke (update any Task 0 flagged).

- [ ] **Step 5: leave uncommitted.** Report results.

---

## Task 4: Docs, roadmap and the parity note

**Files:**
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (§7 RunContext-gaps row; §8 plugin-KV divergence)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` **only if** Task 0 found a census cell moves (expected: none)

**Interfaces:**
- Consumes: Task 0's census verdict.

- [ ] **Step 1: roadmap §7.** Update the "RunContext gaps (exit code 4)" row to record that `namespaceKv()` is now bridged (read + write, task.json + marker, handler-time apply on exit 0, own-namespace writes / own+children reads) and the other nine are classified §3.1/§3.2 kept-by-design.
- [ ] **Step 2: roadmap §8.** Update the plugin-KV deliberate-divergence entry: plugin KV is reachable through `namespaceKv()` since #18a (previously routed only through `core.kv` tasks); note the read-scope limitation (own namespace + children) and that it is capability-tested (no admitted jar uses it yet).
- [ ] **Step 3: census.** If Task 0 found no tracked cell (expected), add a one-line note in `README.md` that the plugin-host RunContext surface is not tracked by `property-treatment.json`, so #18a moves no census cell. If a cell does move, regenerate the JSON + recount per the measure.rs bless path and run the census goldens.
- [ ] **Step 4: run the full gates** (controller). Rust: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, the scoped bar + any Task-0-flagged suite, `cargo check -p egret-workflow` (no `--tests`). Java: `just test-plugin-host`. Record every real result line.
- [ ] **Step 5: leave uncommitted.** Report.

---

## Self-review notes (for the executor)

- **Spec coverage:** KV bridge in (Task 1) / out+apply (Task 2); scope own+children read / own-only write (Tasks 1–2); handler-time apply, exit-0-only, re-claim idempotent via `CreatedBy::TaskRun` (Task 2 — NOT fenced-txn; controller ruling 2026-12-02 per Task 0 Finding A); caps on write-back (Task 2); taxonomy of the nine (Task 3); roadmap + caveats (Task 4). `logFileURI` stays refused (Task 3, §3.2). ✓
- **Capability-tested, not corpus-tested:** no admitted jar calls `namespaceKv`, so the e2e read/write proof is a host run constructed for the test (spec §6). Do not expect a Kestra-corpus golden to exercise it.
- **Exit codes unchanged** — Task 3 edits messages only; do not touch `exitCodeFor` or `EXIT_NEEDS_W9`.
- **The #17c lesson:** the plugin-task Rust tests and the Java host tests pin the OLD `namespaceKv` refusal and exit-4 messages; Task 0's grep sweep must list them so Tasks 1–3 update them (the diff-based review cannot see a pre-existing test the change invalidates).
