# Workflow plugin-host interface refusals (flowable & dynamic-result) — package #18c design

**Status:** approved 2026-12-02 (brainstorming). User decisions recorded in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"Flowable and dynamic-result plugin tasks"). **Sub-package #18c**, the third of a decomposition of
#18 (#18a `namespaceKv()` bridge merged `f70762c97`; #18b host-side rendering merged `776f910b8`).
**Base:** branches off fresh `main` (`776f910b8`). Task 0 records BASE. Touches the Java plugin host
`describe` path (`plugin-host/`), the embedded catalog (`crates/egret-workflow/src/plugins/`), and the
plugin-task validation path (`crates/egret-workflow/src/spec/`); it does **not** touch triggers (18d),
raw-passthrough or the jar set (18e), or any runtime task-execution path.

## 1. Goal

### 1.1 What exists today

egret's plugin host runs **`RunnableTask` only**. Two Kestra interface families are refused:

- **Flowable tasks** (`io.kestra.core.models.tasks.FlowableTask`) — tasks that resolve a subtask tree
  and are driven by the executor across many rounds (`resolveNexts` as children complete):
  `ForEachItem` and the like.
- **Dynamic-result tasks** — tasks that emit `WorkerTaskResult`s dynamically (`dynamicWorkerResult`,
  e.g. `ForEachItem` splitting items into per-batch sub-executions). This is **flowable-family**: it
  is not a distinct `RunnableTask` shape that fits the one-shot host (spike memory
  `kestra-plugin-host-spike`: *"Both are flowable/dynamic tasks, which egret ports natively anyway."*).

Both are refused in **two** places today, with a **generic** message:

1. **Host dispatch** (`EgretPluginHost.java:370-371`): a loaded task that is `!(task instanceof
   RunnableTask<?>)` throws `Refused("type <T> is not a runnable task")`.
2. **Host `describe`** (`EgretPluginHost.java:575-602`): when building the embedded catalog, each
   class in an admitted jar's `plugins.lock` is tested by `exclusion(cls)` (`:612`), which returns a
   reason — `"a trigger (plugin triggers are out of scope, spec §11)"`, `"not a runnable task"`,
   `"abstract"`, `"egret ports it natively (spec::registry::TASK_TYPES)"`, or a `NEEDS_STORAGE`
   reason. Excluded classes are **printed to stderr only** (`describe: excluded <fqcn>: <why>`) and
   then **dropped** — `catalog.json` carries `classes`, `kestra`, `lockSha256` and nothing about what
   was excluded or why.

Because the catalog records only the **admitted** classes (9 JDBC/`egret.sql` types), egret's
validator cannot tell a flowable plugin type from a typo from a not-yet-admitted runnable. A
`kestra.<FQCN>` outside the catalog is refused by `validate_plugin_tasks`' generic type refusal (a
bare catalog FQCN, a `kestra.` type outside the catalog); a type egret neither ports nor has in the
catalog is `unknown_task_type` (`spec/unrunnable.rs:21`). Neither says *"egret runs flowables
natively; this interface is deliberately not run in the host."*

### 1.2 The problem #18c solves

The host **cannot** run flowable / dynamic-result tasks in one shot (it is a JVM subprocess:
`task.json` in → `::outputs::` markers out → exit; it has no multi-round resolution loop), and egret
**already ports these natively** (`Sequential`, `Parallel`, `Dag`, `Loop`, `ForEach`, …). So the
correct behaviour is a **clean, named refusal**, not a runtime capability. Today's refusal is generic
and does not name the native alternative.

#18c builds the **exclusion-reason pipeline** so an excluded plugin type is refused **at save** with a
message that names its category and its native alternative:

1. **Host `describe` carries exclusions** — `catalog.json` gains an `excluded` map (FQCN → category)
   beside `classes`, so egret knows which loadable plugin types are excluded and why.
2. **egret refuses an excluded plugin type by name** — `validate_plugin_tasks` consults the catalog's
   `excluded` map: a flowable / dynamic-result type → *"egret runs this natively; use Sequential /
   Parallel / Dag / Loop / ForEach"*; a trigger → names **#18d**. A truly unknown type still falls
   back to the generic refusal / `unknown_task_type`.
3. **Host backstop message** — `EgretPluginHost.java:371` / `:617` names the category (defense in
   depth; the save refusal is the real gate).

### 1.3 User decisions (2026-12-02)

- **Order:** the remaining #18 work runs **18c → 18e → 18d** (18c first; 18e raw-passthrough + jars;
  18d triggers last, coordinated with roadmap #11).
- **Scope stance:** **capability-ahead**, as #18a/#18b were. The admitted JDBC jars contain no
  flowable / dynamic-result *task* types (Task 0 confirms), so the exclusion pipeline is exercised by
  test fixtures and a synthetic catalog entry now, and goes **live** when 18e admits a jar that
  contains such a type.
- **Flowable architecture:** **refuse** flowable plugin tasks (decision C of the brainstorm). Running
  a plugin flowable in the host (static resolve-once = incorrect for result-branching flowables;
  per-round re-invocation = a package of its own) is **not** built now; it is a possible future
  **18f** if a consumer ever needs it. Dynamic-result is flowable-family and refused on the same
  footing.

### 1.4 Non-goals

- **Running** any flowable / dynamic-result task in the host (deferred to a possible 18f). No
  multi-round host, no `resolveNexts`, no sub-plan return.
- Triggers (18d) — 18c only makes the *message* for a trigger plugin type name #18d; it does not run,
  poll or admit any trigger.
- Raw-passthrough and new jars (18e). The nine kept-refused `RunContext` methods (#18a) and the host
  renderer (#18b) are untouched.
- No change to how egret ports flowables natively; no new native task type.

## 2. Measurement (Task 0, before any code)

Task 0 records BASE (`git rev-parse HEAD`) and pins these from source — the plan folds the findings in
before Task 1, as #18b's Task 0 did:

### 2.1 The current `excluded` contents

Run the host `describe` against the current `plugins.lock` and capture the stderr `describe: excluded
…` lines. Confirm: the admitted JDBC/`egret.sql` jars contribute **no** flowable or dynamic-result
*task* type to `excluded` (only `"not a runnable task"` helper/abstract classes, if any). This fixes
the capability-ahead premise: there is no live flowable plugin type today.

### 2.2 How a flowable plugin type is refused today

For a representative flowable type (e.g. `io.kestra.plugin.core.flow.ForEachItem`): determine whether
egret **ports it natively** under that exact FQCN (`spec::registry::TASK_TYPES` / `known_type`) — if
so it is handled natively and is **not** a plugin-task refusal at all — or whether it reaches
`validate_plugin_tasks` / `unknown_task_type`. Record the exact code path and message, so Task 2
replaces the right one and does not shadow native handling.

### 2.3 The exclusion categories

Enumerate `exclusion(cls)`'s return values (`EgretPluginHost.java:612`) and map each to a stable
**category** token for the catalog (`flowable-or-dynamic`, `trigger`, `abstract`, `native`,
`needs-storage`, `not-runnable`). Decide the backstop **exit code** for a dispatch-time refusal
(`:371`): today `Refused` → `EXIT_REFUSED` (2); confirm 2 is correct for "egret does not run this
interface" (it is a refusal, not `EgretUnsupported`/4 and not a plugin throw/3) and record it.

## 3. Design

### 3.1 Host: `describe` carries exclusions

`buildCatalog` already computes `excluded` (`Map<String,String>` FQCN → reason). Replace the
stderr-only emission with a catalog field:

- Add `catalog.put("excluded", excludedCategories)` where `excludedCategories` maps each excluded FQCN
  to its **category** token (§2.3), not the free-text reason, so egret matches on a stable value.
- Keep the stderr line for operators (it is a useful build log), but the category map is the
  machine-readable record.
- `exclusion(cls)` is refactored to return a `(category, humanReason)` pair (or a small enum); the
  human reason stays the stderr text, the category goes to the catalog.

`catalog.json` becomes `{ classes, excluded, kestra, lockSha256 }`. The `lockSha256` gate
(`worker/handlers/kestra.rs:1743`, the catalog-freshness check) is unaffected: it hashes the lock, not
the catalog.

### 3.2 Rust: refuse an excluded plugin type by name

- `crate::plugins::catalog()` gains an `excluded: BTreeMap<String, ExcludedCategory>` field parsed
  from the new catalog key (absent → empty map, for a catalog built before 18c).
- `validate_plugin_tasks` (`spec/validate.rs`): for a `kestra.<FQCN>` leaf not in `classes`, consult
  `excluded`:
  - `flowable-or-dynamic` → `unsupported_plugin_flowable`: *"<type> is a Kestra flowable / dynamic
    task; egret runs these natively — use Sequential, Parallel, Dag, Loop or ForEach."*
  - `trigger` → `unsupported_plugin_trigger`: *"<type> is a plugin trigger; plugin triggers are not
    yet supported (roadmap #18d)."*
  - `abstract` / `not-runnable` → a precise "not a runnable plugin task" error.
  - absent from `excluded` → the **existing** generic refusal / `unknown_task_type`, unchanged.
- The error is emitted at the same validation door as the existing plugin-type refusal, so `publish`,
  the run refusal and the `Subflow` refusal all read it the same way (`spec::unrunnable::describe`).

### 3.3 Host: backstop message

`EgretPluginHost.java:371` and `:617` ("not a runnable task") name the category when the class is a
flowable/trigger (`FlowableTask` / `AbstractTrigger` `isAssignableFrom`): *"type <T> is a flowable /
dynamic task; egret runs these natively"* / *"type <T> is a plugin trigger (roadmap #18d)"*. This is a
backstop — a flow that reaches dispatch has already passed save-time validation — so it is
defense-in-depth, tested at the host level but not the primary gate.

## 4. Error handling

- Save-time refusal is a validation error (same shape as the no-silent-drops package #1), not a run
  failure: the flow is rejected at publish with the named reason and path.
- The host backstop refusal keeps today's exit code (§2.3, expected `EXIT_REFUSED` = 2).
- A catalog **without** the `excluded` key (pre-18c build) yields an empty map → egret falls back to
  today's generic refusal; no crash, no behaviour change. Forward/backward compatible.

## 5. Testing

- **Rust (`spec/validate.rs`, `plugins`):**
  - A flow with a synthetic `excluded` catalog entry of category `flowable-or-dynamic` →
    `unsupported_plugin_flowable`, naming the native alternative (not the generic refusal).
  - Category `trigger` → `unsupported_plugin_trigger` naming #18d.
  - A `kestra.` type **absent** from both `classes` and `excluded` → the existing generic refusal /
    `unknown_task_type` (no regression).
  - An admitted JDBC type → still accepted (no regression).
  - `catalog()` parses a catalog **with** and **without** the `excluded` key (empty map on absence).
- **Java (`EgretPluginHostTest`):**
  - `describe` against a lock whose jar contains a flowable class → `catalog.excluded` lists it with
    category `flowable-or-dynamic`; a trigger → `trigger`.
  - The dispatch backstop for a non-runnable task names the category (exit code per §2.3).
- **Gates:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo check -p egret-workflow`. The catalog census (`spec/schema`) still reconciles.

## 6. Risks and known gaps (recorded, for the #18 docs follow-up)

- **Capability-ahead, no live trigger today.** The admitted jars contain no flowable/dynamic task
  type (§2.1), so the named refusal is exercised by fixtures until 18e admits a jar that contains one.
  This is the same footing as #18a (KV) and #18b (rendering). Documented, not a defect.
- **Flowable not run (by design).** A user who wants `ForEachItem`-style behaviour uses egret's native
  flowables. If a future consumer genuinely needs a plugin flowable run in the host, that is **18f**
  (static resolve-once vs. per-round re-invocation — see brainstorm), out of scope here.
- **`excluded` is per-admitted-jar.** `describe` scans only classes in `plugins.lock`; a core flowable
  not in any admitted jar is not enumerated. That is correct: a type egret does not load is refused as
  `unknown_task_type` / native-ported, and only a type inside an admitted jar can be a plugin-task
  refusal. 18e, by admitting jars, is what populates `excluded` with real entries.

## 7. Roadmap bookkeeping

- Roadmap line 93 (#18) and the §7 engine-divergence rows (`Interfaces run`, line 621): mark
  "Flowable and dynamic-result plugin tasks" as **refused by name since #18c** (not merely "refused"),
  cross-referencing egret's native flowables and a possible 18f for ever running them.
- Record the exclusion-pipeline (catalog `excluded`) as the seam 18d (triggers) and 18e (jars) build
  on.

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement.** Record BASE; §2.1 (current `excluded`), §2.2 (how a flowable type is
  refused today, native-port check), §2.3 (categories + backstop exit code). Fold findings into the
  plan before Task 1.
- **Task 1 — Host `describe` carries `excluded`** (§3.1): `exclusion(cls)` returns category +
  reason; `catalog.put("excluded", …)`; Java test that `describe` lists an excluded flowable/trigger
  by category.
- **Task 2 — Rust named refusal** (§3.2): `catalog()` parses `excluded`; `validate_plugin_tasks`
  emits `unsupported_plugin_flowable` / `unsupported_plugin_trigger` / precise not-runnable, with the
  generic fallback intact; Rust tests (§5).
- **Task 3 — Host backstop + docs + bookkeeping** (§3.3, §7): backstop message names the category;
  roadmap §7/line 93 updated; schema README census note. The bilingual `egret-data/docs` user-facing
  note rides the owed combined #18 docs follow-up (out of scope here).
