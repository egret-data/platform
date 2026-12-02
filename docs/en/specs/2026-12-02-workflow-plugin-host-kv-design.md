# Workflow plugin-host `namespaceKv()` bridge + RunContext refusal taxonomy — package #18a design

**Status:** approved 2026-12-02 (brainstorming). User decisions recorded in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"The `RunContext` gaps (exit code 4)"). **Sub-package #18a**, the first of a decomposition of #18.
**Base:** branches off fresh `main`. Task 0 records BASE. Touches the Java plugin host
(`plugin-host/`) and the Rust plugin-task dispatch/collection path (`crates/egret-workflow`); it does
**not** touch triggers, flowables, per-row rendering, or the jar catalog (those are 18b–18e).

## 1. Goal

### 1.1 What exists today

A Kestra plugin task runs in egret's one-shot plugin host (a JVM subprocess: `task.json` in on
stdin, a `::{"outputs":…}::` marker line out; `EgretPluginHost.java`, `ShimRunContext.java`). The
shim provides `logger`, `render*` (identity), `validate`, `metric` (DEBUG log only), `workingDir`,
`storage` (internal storage + read-only namespace files). Ten `RunContext` methods throw
`EgretUnsupported`, which the host maps to **exit code 4** (`EXIT_NEEDS_W9`,
`EgretPluginHost.exitCodeFor`):

`logFileURI`, `namespaceKv`, `inputAndOutput`, `localPath`, `encrypt`, `decrypt`, `acl`, `sdk`,
`cloneForPlugin`, `services`, `getTaskProperty`.

The three admitted jar families (jdbc-postgres, jdbc-mysql, jdbc-trino — 9 classes, `plugins.lock`)
call **none** of these; they use only the provided methods. So no admitted plugin hits exit 4 today.

### 1.2 The problem #18a solves

Of the ten exit-4 methods, exactly one names a capability **egret has but has not bridged**:
`namespaceKv()`. egret runs a full KV store (the `io.kestra.plugin.core.kv.*` tasks and the `kv()`
function, `worker/handlers/kv.rs`), but a plugin that reads or writes KV through its `RunContext`
cannot reach it — W9c deliberately routed plugin KV through `core.kv` tasks instead
(`ShimRunContext.java:343`: "use a `core.kv` task before or after this one").

#18a:

1. **Bridges `namespaceKv()`** to egret's KV store, so a plugin reads and writes KV directly, bound
   by egret's existing KV rules (scope, caps).
2. **Classifies the other nine** exit-4 methods into a formal **kept-by-design taxonomy** (§3.1
   security / §3.2 execution model) with actionable messages, replacing today's ad-hoc strings.

### 1.3 User decisions (2026-12-02)

- **Entry point into #18:** 18a (RunContext gaps) first.
- **Shape of 18a:** bridge `namespaceKv()` (read **and** write); classify the rest.
- `logFileURI()` stays **refused** (egret keeps logs in Postgres, not a storage file) — noted as a
  possible future bridge, not in 18a.
- KV bridge is **read + write** (not read-only).

### 1.4 Non-goals

Plugin triggers (18d), flowable / dynamic-result plugin tasks (18c), deferred / per-row rendering
(18b), new plugin jars (18e), and `logFileURI`/`encrypt`/`decrypt`/`acl`/`sdk`/`services`/
`getTaskProperty`/`cloneForPlugin`/`inputAndOutput` capabilities (all kept refused). No change to the
`core.kv` tasks or the `kv()` function.

## 2. Measurement

### 2.1 The exit-4 surface (source of truth: `ShimRunContext.java:333-396`)

Each method and whether egret *can* back it:

| Method | egret capability | Decision |
|---|---|---|
| `namespaceKv(ns)` | **Yes** — the KV store (`worker/handlers/kv.rs`) | **Bridge (18a)** |
| `logFileURI()` | Partial — logs are in Postgres, not a storage file | Keep refused (§3.2) |
| `encrypt` / `decrypt` | No — no author-facing secret key by design | Keep refused (§3.1) |
| `localPath()` | No — reads outside the working directory | Keep refused (§3.1) |
| `acl()` | No — egret has no Kestra namespace ACLs | Keep refused (§3.1) |
| `sdk()` | No — no Kestra server | Keep refused (§3.2) |
| `services()` | No — no Kestra application context | Keep refused (§3.2) |
| `getTaskProperty()` | No — no Kestra application context | Keep refused (§3.2) |
| `cloneForPlugin()` | No — nested task runners are egret-native flowables | Keep refused (§3.2) |
| `inputAndOutput()` | No admitted plugin calls it (W9a Task 9) | Keep refused (§3.2) |

### 2.2 Kestra's `KVStore` interface (source: `kestra/core/.../storages/kv/KVStore.java`)

Six abstract methods to implement on the bridge:

- `String namespace()`
- `void put(String key, KVValueAndMetadata value, boolean overwrite)`
- `Optional<KVValue> getValue(String key)`
- `boolean delete(String key)`
- `List<KVEntry> list()`
- `Optional<KVEntry> get(String key)`

Plus default methods (`put(k, v)`, `exists`, `putIfAbsent`, `validateKey`) that compose the six. Data
types: `KVValueAndMetadata`, `KVValue`, `KVEntry`, `KVMetadata` (description + expiration). This is a
smaller surface than the already-bridged `StorageInterface` (16 methods, `EgretStorage`).

### 2.3 egret's KV rules (source: `worker/handlers/kv.rs:10-37`)

- **Writes** (`Set`, `Put`, `Delete`) go only to the **flow's own namespace**.
- **Reads** (`Get`, `GetKeys`) reach **any namespace of the workspace**.
- `PurgeKV` covers the flow's own namespace and its children.
- Value size, density and digit caps apply (W9c §15).
- Primitives: `put_merge`, `delete`, `read_value`, `list_live`, `namespaces_with_kv`, `ancestors`.

The bridge reuses these rules verbatim: no new policy.

## 3. Design

### 3.1 KV staged in (`task.json` gains a `kv` section)

When the Rust worker dispatches a plugin task, it stages the KV entries the task may **read** into
`task.json`, under a new top-level `kv` array (absent ⇒ no KV, same convention as `storage`,
`namespaceFiles`). Each entry:

```json
{ "namespace": "a.b", "key": "last_run", "value": <json>, "description": "...", "expiration": "<rfc3339|null>" }
```

**Scope of what is staged:** the flow's own namespace **and its children** (the write target plus the
common read case, matching `PurgeKV`'s and `kv()`'s default). The staging reuses the KV read
primitives (`list_live`, `read_value`).

**Why not "any workspace namespace":** egret's `core.kv Get` can read any workspace namespace because
it holds a live DB connection. The plugin host is a one-shot subprocess with no live connection, and
the namespace/key a plugin reads is often computed at run time (not a literal property the worker
could scan and pre-stage). So #18a stages the flow's own namespace and its children; a
`namespaceKv(ns).get(key)` for anything outside that set returns **empty** (never an exit 4), and the
limitation is documented (§6). A plugin that must read another namespace's KV uses a `core.kv Get`
task upstream and passes the value in — the pre-#18a pattern, still available.

### 3.2 `EgretKVStore` (Java, new — `plugin-host/.../EgretKVStore.java`)

A `KVStore` over the staged entries:

- `namespace()`, `get`, `getValue`, `list` — read the staged map for this store's namespace.
- `put(key, value, overwrite)`, `delete(key)` — **record** the mutation in an in-memory list (the
  host has no live store); `put` honours `overwrite` against the staged + pending state; `validateKey`
  runs first (bad key ⇒ exception ⇒ exit 2).
- Expiration/TTL metadata is carried through unchanged.

`ShimRunContext.namespaceKv(ns)` returns an `EgretKVStore` for `ns` backed by the staged entries of
`ns`, and registers its mutation list with the context so the host can collect them.

**Write scope enforced in-host, fail fast:** a `put`/`delete` whose `ns` is not the flow's own
namespace throws a clear exception (egret's write rule) → exit 2 (refused), before the plugin
continues — the author learns at once, not after the run.

### 3.3 KV mutations collected out (new marker line)

On return, the host prints the collected mutations on a marker line, after outputs:

```
::{"kv":[{"op":"put","namespace":"a.b","key":"k","value":<json>,"description":"...","expiration":null},
         {"op":"delete","namespace":"a.b","key":"old"}]}::
```

Empty ⇒ no line. The line is **not masked** (same rule as outputs; a secret a plugin writes to KV is
the plugin's choice, and egret stores the same bytes).

### 3.4 egret applies the mutations (Rust)

After the plugin returns **successfully** (exit 0), the worker parses the `kv` line and applies each
mutation at **handler time** through the existing KV write path (`set`/`put_merge` for `put`, `delete`
for `delete`), exactly as the `core.kv` task handlers write — made re-claim-safe by
`CreatedBy::TaskRun` idempotence (`reclaimed()` → `KvWritten::Already`/`Deleted::Already`). A non-zero
exit ⇒ the mutations are discarded (no KV write).

**Not the #15 fenced-transaction pattern** (corrected 2026-12-02, Task 0 Finding A): the KV write
primitives take `&PgPool`, spawn detached work, and write to the **object store**, which cannot join
the Postgres outcome transaction (and that transaction is retried). So KV is applied like `core.kv`'s
own writes — on exit 0, idempotent on re-claim — not atomically with the outcome. The guarantee
"non-zero exit ⇒ no writes" holds; "atomic with outputs" does not, exactly as `core.kv` is not.

**Caps & scope on write-back:** the write path applies egret's value-size / density / digit caps and
the own-namespace rule; a violation **fails the task run** with the KV error (so a plugin cannot
smuggle past the caps). Scope is already checked in-host (§3.2); the write-back re-checks as defence
in depth.

### 3.5 The nine kept-refused methods → taxonomy

Replace the ad-hoc `EgretUnsupported` strings with two labelled classes and actionable messages,
following #17's §3.1/§3.2 convention:

- **§3.1 — security / isolation:** `encrypt`, `decrypt` ("egret's host holds no author secret key"),
  `localPath` ("reads files outside the working directory"), `acl` ("egret has no Kestra namespace
  ACLs").
- **§3.2 — egret execution model:** `sdk`, `services`, `getTaskProperty` ("needs a Kestra
  server/application context egret's host does not run"), `cloneForPlugin` ("nested task runners are
  egret's native flowables"), `inputAndOutput` ("no admitted plugin calls it"), `logFileURI` ("egret
  keeps a task's logs in its log store, not as a file in internal storage").

Each message names the class and, where one exists, what to use instead. The exit code stays **4**
(`EXIT_NEEDS_W9`) — the taxonomy changes the message, not the protocol.

## 4. Error handling

| Case | Behaviour |
|---|---|
| Read of a missing key | `Optional.empty()` (Kestra semantics). |
| Read of an un-staged namespace | Empty list / `Optional.empty()` — never exit 4. |
| Invalid key (`validateKey`) | Exception in-host → exit 2 (refused). |
| `put`/`delete` on a foreign namespace | Exception in-host → exit 2, naming the own-namespace rule. |
| Cap violation on write-back | Task run fails with the KV error (the `core.kv` write path refuses it). |
| Plugin throws / non-zero exit | KV mutations discarded; nothing written. |
| Malformed `kv` marker line | Treated as an egret bug (exit path), fails the task with a clear message. |

## 5. Testing

- **Java (`plugin-host` tests):** `EgretKVStore` `get`/`getValue`/`list`/`namespace` over staged
  entries; `put`/`delete` recording with `overwrite`; `validateKey` rejection; the kv-out marker
  line shape; the foreign-namespace write refusal; the §3.1/§3.2 messages for the nine methods.
- **Rust:** staging KV into `task.json` scoped to the flow's namespace + children; parsing the kv-out
  line; applying `set`/`put_merge`/`delete` at handler time with `CreatedBy::TaskRun`; failure ⇒ no writes;
  cap violation fails the run; foreign-namespace write refused on write-back.
- **Integration (capability test):** a host run that reads a staged key and writes one, round-tripped
  so a subsequent `core.kv Get` sees the write. No admitted jar exercises KV today, so this is
  capability-tested, on the same footing as `egret.sql` (W3b).
- **Census/parity:** if the parity census tracks the plugin RunContext surface, `namespaceKv` moves
  refused → honoured; the nine classified methods record their taxonomy class. (Task 0 confirms
  whether the census has such cells; most plugin-host surface is not in `property-treatment.json`.)

## 6. Notes & caveats

- **Reverses a W9c decision.** W9c deliberately routed plugin KV through `core.kv` tasks. #18a adds
  the direct `namespaceKv()` path so a plugin that uses KV internally runs without rewriting the flow.
  The roadmap §8 "deliberate divergences" entry for plugin KV is updated accordingly.
- **Capability ahead of its consumer.** With today's three jdbc jars nothing exercises `namespaceKv`.
  #18a is a capability added ahead of the jars (18e) that will use it; it is capability-tested, not
  corpus-tested. This is an accepted, recorded trade-off of doing 18a first (see the brainstorming
  decision).
- **JVM cost unchanged.** #18a adds no startup cost; the KV staging/collection is JSON in `task.json`
  and one marker line.
- **Masking.** The kv-out line is unmasked, consistent with the outputs line and egret's measured
  masking decision (W5b §6).
- **Read scope is the flow's namespace + children, not the whole workspace** (§3.1). This is narrower
  than `core.kv Get`, which reads any workspace namespace over a live connection the one-shot host
  does not have. A plugin needing a foreign namespace's KV reads it with an upstream `core.kv Get`.
  Widening this later (e.g. a literal-namespace scan of rendered properties, or a live read-back
  channel) is a possible follow-up, out of #18a.

## 7. Decomposition (one M-sized plan)

- **T0 — Measure.** Confirm BASE; re-read `ShimRunContext`/`EgretPluginHost`; confirm the `KVStore`
  method set and data types against the pinned Kestra; confirm egret's KV write primitives and caps;
  confirm whether the census tracks the surface.
- **T1 — KV in + reads.** `task.json` `kv` section (Rust staging via KV read primitives) +
  `EgretKVStore` read methods (`get`/`getValue`/`list`/`namespace`) + `ShimRunContext.namespaceKv`.
- **T2 — KV out + apply.** `EgretKVStore` `put`/`delete` recording + the kv-out marker line (Java);
  Rust harvest the marker (new `CommandsResult`/`Outcome` field) + apply `set`/`put_merge`/`delete` at
  handler time with `CreatedBy::TaskRun`; scope + caps on write-back.
- **T3 — Taxonomy.** Reword the nine kept-refused methods into §3.1/§3.2 messages.
- **T4 — Tests & docs.** The tests of §5; update roadmap §7/§8 and the plugin-host docs.
