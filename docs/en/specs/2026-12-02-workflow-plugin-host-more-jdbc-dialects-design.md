# Workflow plugin-host — more JDBC dialects — package #18e design

**Status:** approved 2026-12-02 (brainstorming). User decisions recorded in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"More plugin jars"). **Sub-package #18e**, the fourth of a decomposition of #18 (#18a
`namespaceKv()` bridge merged `f70762c97`; #18b host-side rendering merged `776f910b8`; #18c interface
refusals PR #939 open at `e16d90ae4`). **Base:** stacks on #18c (its `excluded` catalog pipeline is
load-bearing here); implementation rebases onto fresh `main` once #18c merges. Task 0 records BASE.
Touches `plugin-host/plugins.lock`, the embedded `catalog.json`, and the catalog-count-sensitive Rust
tests; it does **not** touch triggers (18d), raw-passthrough (deferred — see §1.4), or any
runtime-execution path.

## 1. Goal

### 1.1 What exists today

egret's plugin host admits a fixed set of Kestra plugin jars named in `plugin-host/plugins.lock`
(coordinate + sha256 each), fetched and byte-verified by `plugin-host/fetch-plugins.sh`, from which
`EgretPluginHost describe` builds the embedded `crates/egret-workflow/src/plugins/catalog.json`. Today
the lock names **three** JDBC dialect jars — `plugin-jdbc-postgres`, `plugin-jdbc-trino`,
`plugin-jdbc-mysql` (all `2.0.0`) — whose `RunnableTask` classes (`Query`, `Queries`, `Batch`, …)
share one RunContext surface (`AbstractJdbcQuery`/`AbstractJdbcBaseQuery`: `render(Property)`,
`logger`, `metric`, `storage`/`workingDir` for `fetchType: STORE`, `validate`). The catalog holds 9
admitted classes; after #18c, each dialect's `*.Trigger` is listed in the catalog's `excluded` map
(→ `"trigger"`) and refused by name (naming #18d).

### 1.2 The problem #18e solves

Kestra ships many more JDBC dialects (ClickHouse, DuckDB, SQLite, MariaDB, Vertica, Redshift, …), all
built on the same `AbstractJdbcQuery` surface the three admitted dialects already prove egret serves.
A flow that uses one today is refused (`unknown_task_type` / "not in the plugin catalog"), even though
the host could run it. #18e **admits the driver-bundled dialects** by extending `plugins.lock` and
regenerating `catalog.json`. This is the package that turns #18b's host renderer and #18c's exclusion
pipeline from capability-tested into **exercised by more real tasks** (more admitted `Query`/`Batch`
classes; more real `*.Trigger` entries refused by name).

No new host capability: the admission mechanism exists. #18e is **measurement-driven admission** — Task
0 vets each candidate dialect against a principled criterion, then the lock and catalog grow.

### 1.3 User decisions (2026-12-02)

- **Order:** 18e now (after 18c), then 18d (triggers) — the locked #18 order.
- **Jar scope:** **more JDBC dialects** (not non-JDBC plugins), because they share the proven
  `AbstractJdbcQuery` RunContext surface and need no raw-passthrough.
- **Dialect set:** **all driver-bundled dialects** — Task 0 enumerates every Kestra `2.0.0`
  `plugin-jdbc-*` module whose full jar set (plugin jar + any JDBC driver jar) is fetchable from Maven
  Central with a pinned sha256 and whose tasks use only the proven surface; admit all of them. Dialects
  needing a **licensed / non-Central driver** (historically Oracle `ojdbc`, IBM DB2, MS SQL Server) go
  to a **deferred list**, not forced in.

### 1.4 Non-goals

- **Raw property passthrough (Fork B).** Settled non-goal for 18e: JDBC binds PreparedStatement
  parameters and never renders a per-row template *inside* a property, so no admitted or candidate
  JDBC dialect needs it. Fork B stays deferred (the #18b §1.4/§6 gap) until a non-JDBC jar demonstrably
  needs it — possibly never. #18e builds none of it.
- **Non-JDBC plugins** (http, fs, notifications, …) — each needs its own RunContext vetting and may hit
  the nine kept-refused methods; out of scope.
- **Licensed-driver dialects** — deferred list only (§1.3).
- **Live database connectivity / integration.** egret has no live ClickHouse/SQLite/etc. in CI.
  Admission is **capability-ahead**: the jar loads, the type parses/validates/dispatches, its `Trigger`
  is refused by name. Connecting to a real database is a deployment concern.
- Plugin triggers (18d); running flowables (18f); the nine kept-refused RunContext methods (#18a).

## 2. Measurement (Task 0, before any change)

Task 0 records BASE (`git rev-parse HEAD`) and produces the **admitted list** (coords + sha256 per
jar) and the **deferred list**, pinning each fact from source / Maven Central:

### 2.1 Enumerate the candidates

List every Kestra `2.0.0` `io.kestra.plugin:plugin-jdbc-*` module (from Kestra's `plugin-jdbc`
monorepo at the pinned line, and/or Maven Central's `io.kestra.plugin` group). Record each module's
artifact id.

### 2.2 Per-dialect admission vetting

For each candidate, determine and record:
1. **Jar set fetchable from Central with a pinned sha256** — the `plugin-jdbc-<dialect>:2.0.0` jar, and
   whether it **bundles its JDBC driver** or needs a separate driver artifact (also on Central →
   add it to the lock too; licensed / not on Central → **defer**). `javap`/`jar tf` the plugin jar to
   see if the driver classes are inside.
2. **RunContext surface = the proven set only** — the dialect's `RunnableTask` classes extend
   `AbstractJdbcQuery`/`AbstractJdbcBaseQuery` and call no RunContext method outside what the three
   admitted dialects call (no `localPath`/`encrypt`/`decrypt`/`acl`/`sdk`/`services`/`getTaskProperty`/
   `cloneForPlugin`/`inputAndOutput`/`logFileURI`; nothing beyond the `storage`/`workingDir` the host
   already provides for STORE). Confirm `describe`'s `exclusion`/`exclusionCategory` admits its
   `Query`/`Queries`/`Batch` and excludes its `*.Trigger` (→ `"trigger"`), matching the three admitted
   dialects.
3. **No new native collision** — none of the dialect's admitted classes is in `NATIVE_TYPES` or
   `spec::registry::TASK_TYPES` (they are `kestra.<FQCN>` plugin types, not egret-native).

Produce the final **admitted** list (every jar coord + sha256 to add to the lock) and the **deferred**
list (dialect → reason, e.g. "Oracle driver is licensed, not on Central").

### 2.3 Count-sensitive sites

Record every test / assertion that hardcodes the current catalog size or lock hash, so Task 1 updates
them deterministically: `plugins/mod.rs:514` (the committed-catalog-from-lock test; `lockSha256`),
`worker/handlers/kestra.rs:1743` (asserts the registered handler count — currently "exactly 9"), and
any `prefixed_types`/`reg.type_ids()` count, `flow_schema.rs`, or `spec/schema` census that enumerates
the catalog. Record the current counts and what they become.

### 2.4 Image-size / fetch impact

Record the added jar count and total bytes (each dialect + any driver jar), so the plan notes the host
image growth and the `fetch-plugins.sh` runtime. Confirm `fetch-plugins.sh` needs no change (it loops
over `plugins.lock` already) and that `deploy/docker/plugin-host.Dockerfile` regenerates its own
catalog from the lock (so the image stays consistent).

## 3. Design

### 3.1 Extend the lock, regenerate the catalog

- Add the Task 0 **admitted** jars (plugin + any driver, each `coord sha256`) to `plugin-host/plugins.lock`.
- Run `fetch-plugins.sh plugin-host/target/plugins` (byte-verifies every jar against the new lock) and
  `EgretPluginHost describe plugin-host/target/plugins > crates/egret-workflow/src/plugins/catalog.json`.
- The catalog grows by each dialect's admitted `Query`/`Queries`/`Batch` classes and gains each
  `*.Trigger` in `excluded` (→ `"trigger"`). `lockSha256` changes to the new lock's hash (expected and
  correct — unlike #18a–#18c, this package **does** change the lock).

### 3.2 Update the count-sensitive Rust tests

No Rust **logic** changes — `plugins::lookup`, `type_refusal_in`, `prefixed_types`, and the handler
registration already work for any catalog entry. Only the count/hash assertions Task 0 listed (§2.3)
move to the new values. Add one validation test that a flow using a newly-admitted dialect type parses
and validates (capability), and one that the dialect's `*.Trigger` is refused by name
(`unsupported_plugin_trigger`, the #18c path exercised with a real new entry).

### 3.3 Host load-smoke (capability-ahead evidence)

A plugin-host test that the host can **load** a newly-admitted dialect's `Query` class from the
catalog (deserialize a minimal `task.json`, reach the dispatch point) without a live database —
proving the jar is on the classpath and the class is runnable, the same capability-ahead evidence
#18a/#18b carry. A real query against a live database is out of scope.

## 4. Error handling

- A jar whose sha256 does not match the lock fails `fetch-plugins.sh`, naming the jar (existing
  behaviour; the build re-checks every byte).
- A dialect whose driver is not bundled and not added to the lock would fail at **run** time against a
  real database (`ClassNotFoundException` for the driver) — which is why Task 0's criterion requires
  the driver jar be in the lock, not merely the plugin jar. A dialect that cannot meet this is
  **deferred**, never admitted half-way.
- No change to the exit protocol or the refusal codes; #18e only enlarges the catalog.

## 5. Testing

- **Rust:** the updated count/hash assertions (§2.3) pass at the new values; a new-dialect type parses
  and validates (capability); the new-dialect `*.Trigger` → `unsupported_plugin_trigger`. `plugins::`
  lib + `plugins_gate` (the latter against a throwaway Postgres, per the DB-gated pattern) green.
- **Java:** `just test-plugin-host` green with the enlarged lock; the `describe` test asserts the new
  admitted classes and the new `excluded` trigger entries; the load-smoke for one new dialect.
- **Gates:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo check -p egret-workflow`; the catalog census reconciles at the new counts.

## 6. Risks and known gaps (recorded, for the #18 docs follow-up)

- **Host image size.** Each dialect (+ driver) adds to the plugin-host image. Task 0 quantifies it; the
  plan notes it. If the growth is unacceptable, the admitted set can be trimmed to a subset without any
  design change (the mechanism is per-jar).
- **Capability-ahead, no live DB.** Admission is proven by parse/validate/dispatch/load, not by a real
  query (no live databases in CI), the same footing as #18a–#18c. A user deploying a dialect supplies
  the database; the driver ships in the image.
- **Deferred licensed dialects.** Oracle/DB2/SQL Server (if their drivers are not on Central) stay
  refused by name (`unknown_task_type` / catalog miss) until a packaging decision admits their drivers
  — a later package, not 18e.
- **Raw-passthrough still deferred** (§1.4) — no JDBC consumer; possibly never built.

## 7. Roadmap bookkeeping

- Roadmap line 93 (#18): mark "More plugin jars" as **done for the driver-bundled JDBC dialects since
  #18e**, with the deferred licensed-driver dialects named; note 18d (triggers) is the last remaining
  #18 piece.
- §7 engine-divergence: update the admitted-catalog count and note the enlarged dialect set.

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement.** Record BASE; §2.1 (enumerate), §2.2 (per-dialect vetting → admitted +
  deferred lists with coords/shas), §2.3 (count-sensitive sites + current/new counts), §2.4
  (image/fetch impact). Fold findings into the plan before Task 1.
- **Task 1 — Extend lock + regenerate catalog + update count tests** (§3.1, §3.2): add admitted jars to
  `plugins.lock`; regenerate `catalog.json`; move the count/hash assertions; add the new-dialect
  parse/validate test and the new-dialect `*.Trigger` refusal test.
- **Task 2 — Host load-smoke + docs** (§3.3, §7): the load-smoke for one new dialect; roadmap §7/line
  93 bookkeeping; the admitted/deferred dialect list for the owed #18 docs follow-up.
