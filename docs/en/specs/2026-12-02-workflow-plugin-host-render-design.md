# Workflow plugin-host host-side rendering (deferred + per-row) — package #18b design

**Status:** approved 2026-12-02 (brainstorming). User decisions recorded in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"Deferred and per-row rendering"). **Sub-package #18b**, the second of a decomposition of #18
(#18a `namespaceKv()` bridge + RunContext taxonomy merged `f70762c97`).
**Base:** branches off fresh `main` (`f70762c97`). Task 0 records BASE. Touches the Java plugin host
(`plugin-host/`) and the Rust plugin-task dispatch path (`crates/egret-workflow`); it does **not**
touch triggers (18d), flowables / dynamic-result tasks (18c), or the jar catalog (18e).

## 1. Goal

### 1.1 What exists today

A Kestra plugin task runs in egret's one-shot plugin host (a JVM subprocess: `task.json` in on
stdin, `::{"outputs":…}::` / `::{"kv":…}::` markers out; `EgretPluginHost.java`,
`ShimRunContext.java`). The Rust handler (`worker/handlers/kestra.rs`) **renders the author's task
properties once** with `render_with_secrets` — resolving `secret()` in the execution's workspace and
masking the values — and writes the **already-rendered** properties into `task.json`'s `properties`.
The shim's rendering methods are therefore **identity**: every `render*` returns its input
(`ShimRunContext.java:161-215`, class Javadoc line 43: "egret rendered the properties before
dispatch").

The three admitted jar families (jdbc-postgres, jdbc-mysql, jdbc-trino, `plugins.lock`) declare
**every** property as Kestra `Property<T>` (`url`, `username`, `password`, `sql`, `afterSQL`,
`fetchType`, `fetchSize`, `parameters`, `outputFiles`, …) and read them via
`runContext.render(Property).as(Class)`. `render(Property)` is **not** overridden by the shim; it
reaches `DefaultRunContext`, which extracts the property's raw value and calls the shim's overridden
`render(String)` — identity. Because egret already pre-rendered that value, the plugin receives the
final value. **So the admitted jars run correctly today**, and none performs per-row rendering (JDBC
binds PreparedStatement parameters per row; it does not render a Pebble template per row).

### 1.2 The problem #18b solves

Identity rendering has no live Pebble engine. It is correct only while every expression a plugin
renders was **fully resolvable by egret at dispatch**. It cannot serve two Kestra patterns:

1. **Deferred rendering with additional variables** — a plugin calls `render(template, extraVars)`
   inside `run()`, supplying variables egret could not know at dispatch.
2. **Per-row rendering** — a plugin iterates records (items, query rows) and renders a template once
   per record against that record's variables (`render(template, Map.of("row", record))`).

Both require a **real renderer in the host**, seeded with the execution's variables plus the
per-call extra variables. egret already holds Kestra core on the plugin-host classpath (the same
artifact the Pebble oracle links, `plugin-host/pom.xml:9`), and a standalone `VariableRenderer` is
constructible without Micronaut — the oracle does exactly this
(`crates/egret-workflow/oracle/src/main/java/host/Oracle.java:134-161`:
`new VariableRenderer(factory, configuration)`).

#18b:

1. **Ships a variable snapshot** of the execution's render context into `task.json` (`variables`),
   secret-free by construction, byte-capped like the outputs path.
2. **Replaces the shim's identity `render*`** with a real Kestra `VariableRenderer` over that
   snapshot (plus any per-call extra variables), constructed once per host run.

Like #18a's KV bridge, this is a **capability added ahead of the jars (18e) that will use it**: no
admitted jar performs deferred-with-extra-vars or per-row rendering, so #18b is capability-tested and
must not regress the admitted jars (whose pre-rendered values render as a no-op).

### 1.3 User decisions (2026-12-02)

- **Scope:** build #18b now as a **capability ahead of its consumer** (as #18a did for KV), not defer
  it to 18c/18d.
- **Architecture:** **host render over a snapshot, keeping Rust pre-render** (Fork A). The shim's
  `render*` becomes a real Kestra `VariableRenderer` over `task.json`'s `variables`; egret continues
  to pre-render properties and resolve `secret()` in Rust, unchanged. Raw-passthrough (Fork B) is
  **not** built now.

### 1.4 Non-goals

- **Raw property passthrough (Fork B).** egret keeps pre-rendering plugin-task properties. A per-row
  template placed **inside a property** is pre-rendered against base variables at dispatch (its
  per-row variables undefined) and so does not survive to the host. Making egret ship such properties
  raw — and refusing `secret()` in a host-rendered property, since the host holds no secret key
  (§3.1) — is deferred to 18e, when a jar needs it. Recorded as a known gap (§6).
- No change to `secret()` resolution: it stays in Rust, resolved into the pre-rendered properties and
  masked. The `variables` snapshot carries no secret material.
- No change to the `render`/`renderOnce`/`errorLogs`/`subflow` **Pebble functions** egret refuses in
  its own renderer (roadmap #5); this is about the **host's** renderer surface, not egret's.
- Plugin triggers (18d), flowable / dynamic-result plugin tasks (18c), new jars (18e). The nine
  kept-refused `RunContext` methods from #18a stay refused.

## 2. Measurement

### 2.1 The render surface (source of truth: `ShimRunContext.java:161-215`)

Twelve identity methods, all delegating to or returning their input:

| Method | Today | #18b |
|---|---|---|
| `render(String)` | returns input | render over snapshot |
| `render(String, Map)` | returns input | render over snapshot + Map |
| `renderTyped(String)` | returns input | render then type-infer over snapshot |
| `render(List<String>)` / `(List, Map)` | returns input | render each element |
| `render(Set<String>)` / `(Set, Map)` | returns input | render each element |
| `render(Map<String,Object>)` / `(Map, Map)` | returns input | render values |
| `renderMap(Map<String,String>)` / `(Map, Map)` | returns input | render keys and values |

`render(Property<T>)` is not overridden and stays delegated to `DefaultRunContext`, which now reaches
the real `render(String)` above.

### 2.2 The variable snapshot (source of truth: `task.render`, `render.rs:836` / `env.rs:352`)

The snapshot is the execution's render context — the `RenderContext` egret pre-renders with
(`task.render`): its bindings (`inputs`, `vars`, `flow`, `labels`, `execution`, `trigger`, and the
outputs/parents already folded in) serialised to a JSON object.

**Secret handling is NOT free.** Two sources of secret material must be kept out of the snapshot:

- **`secret()`** is a Pebble **function** resolved at render time, not a binding, and the host's
  `VariableRenderer` has no secret source — so `secret()` never lands in the snapshot, and a host
  render that calls `secret()` fails (unsupported; §6 gap), never leaks.
- **SECRET-typed inputs ARE bindings with clear values.** `render.rs:250` reveals the sealed SECRET
  inputs (KI-112) into the `inputs` binding, so `{{ inputs.pw }}` renders the real secret during
  egret's pre-render. The `RenderContext` therefore holds clear secret values in its bindings. The
  snapshot **must be masked** before it is written to `task.json`, using the context's own
  `redactions()` (the exact KI-112 secret-value list) through `crate::logs::mask` — the same
  mechanism that keeps a SECRET input off every log line. After masking, a host render of
  `{{ inputs.pw }}` yields `******`, never the secret.

A value that cannot serialise (non-JSON minijinja value) is dropped from the snapshot, not failed.

### 2.3 No current consumer

Confirmed by decompiling the admitted jars (`javap` over `plugin-jdbc-postgres-2.0.0.jar`): all
properties are `Property<T>`, rendered via `render(Property).as(Class)` / `.asMap(...)`; no call to
`render(String, Map)` with per-row variables, and no per-row render loop (Batch binds parameters).
So #18b changes **no admitted-jar behaviour**: their pre-rendered values contain no live `{{ }}`, and
real rendering of a brace-free string is the identity string.

## 3. Design

### 3.1 Rust: the `variables` snapshot

The `Bridge` builder (the serialised `task.json` shape in `kestra.rs:156`) gains a `variables` field:
the execution render context as `serde_json::Value` (a JSON object), produced from `task.render` and
**masked with `task.render.redactions()`** so no SECRET-input clear value survives. A new
`RenderContext::variables_snapshot(&self) -> serde_json::Value` on `env.rs` encapsulates it: map each
binding to JSON (`serde_json::to_value` over the minijinja value; a value that fails to serialise is
dropped), build the object, then mask it with the context's `redactions`. It is written for every
plugin task run, beside `storage`/`namespaceFiles`/`kv` (`kestra.rs:283-296`).

- **Byte cap.** Serialised `variables` is capped at the `MAX_VARS_BYTES` constant
  (`commands.rs:214`, 1 MiB — the same cap the host-protocol `vars`/`kv` ingest uses; it is a
  constant, not a `workflow.storage.*` key). Over the cap ⇒ the task run fails before dispatch with a
  clear message (`plugin_variables_too_large`), consistent with the outputs byte-cap behaviour
  (`commands.rs`). The snapshot is never silently truncated (a truncated variable map renders wrong
  values).
- **Secret-free invariant.** A unit test asserts that a context built with a resolved `secret()` in a
  property does not place the secret value anywhere in `variables` (the secret lives only in the
  masked pre-rendered property). This is the load-bearing security property.

### 3.2 Java: the host renderer

A single `VariableRenderer` is built once per host run (not per task; the one-shot host runs one
task, but the renderer is a field so tests can exercise it directly), mirroring
`Oracle.wireRenderFunctions`:

- `VariableConfiguration` with `cacheEnabled=false` and the default `maxRenderDepth` (16);
- the Pebble engine Kestra builds, with Kestra's extension registered (so `{{ }}`, filters, tests and
  the recursion/raw-region handling match Kestra exactly).

`ShimRunContext` holds the renderer and the snapshot variables (parsed from `task.json` into a
`Map<String, Object>` and merged into `getVariables()` so `DefaultRunContext` paths see them). Each
`render*` method:

- `render(String s)` → `renderer.render(s, getVariables())`;
- `render(String s, Map extra)` → `renderer.render(s, merge(getVariables(), extra))` (extra wins on
  key collision, matching Kestra's `render(expression, variables)`);
- the List/Set/Map/renderMap variants map the single-string render over elements / values (and keys
  for `renderMap`), with the same optional extra-variable merge.

A render error (`IllegalVariableEvaluationException`) propagates as the plugin's own failure — the
host maps a plugin exception to **exit code 3** (`EgretPluginHost.exitCodeFor`), unchanged. It is not
exit 2 or 4: a render failure is the plugin's work failing, not egret refusing a capability.

### 3.3 Consistency with egret's renderer

The host renders with Kestra's **real** Pebble engine. egret's Rust renderer reached parity with it
in roadmap #5, so an expression rendered in the host behaves as it does elsewhere in egret. Each
expression is rendered **exactly once by whoever owns it**: egret pre-renders the property values at
dispatch; the host renders only what a plugin passes to `render*` at runtime (per-row / extra-var
templates, and — as a no-op — the already-resolved property values). There is no path where the same
expression is rendered by both renderers with different variable sets, except the narrow
double-render edge in §6.

## 4. Error handling

| Case | Behaviour |
|---|---|
| `variables` over `MAX_VARS_BYTES` | Rust fails the run before dispatch (`plugin_variables_too_large`); nothing is dispatched. |
| A value in `variables` is not JSON-serialisable | Dropped from the snapshot (not failed); a debug log notes it. |
| A plugin's `render*` call references an undefined variable | Kestra's renderer throws `IllegalVariableEvaluationException`; the plugin fails; host exits 3; the run fails. Matches Kestra. |
| Render recursion over `maxRenderDepth` | Kestra's renderer throws; host exits 3. Matches Kestra. |
| An already-pre-rendered value (no live braces) passed to `render*` | Renders to itself (no-op). No admitted-jar regression. |

## 5. Testing

**Rust (`worker::handlers::kestra`, `worker::commands`):**

- `variables` is written into `task.json` with the expected shape for a task run with inputs /
  outputs / vars in context.
- **Secret-free:** a property using `secret()` renders and masks correctly, and the secret value
  appears nowhere in `variables` (load-bearing).
- Byte cap: a snapshot over `MAX_VARS_BYTES` fails the run with `plugin_variables_too_large`; nothing
  dispatched.
- A non-serialisable context value is dropped, not failed.

**Java (`mvn -f plugin-host/pom.xml test`, JDK 25):**

- `render(String)` and the List/Set/Map/renderMap variants render `{{ }}` from the snapshot.
- `render(String, Map)` merges extra variables (per-row), extra wins on collision.
- An already-resolved (brace-free) value renders to itself (no-op) — the admitted-jar guard.
- `renderTyped` infers the type after rendering.
- An undefined variable / over-depth recursion throws and the host exits 3.
- The renderer is Kestra's: a filter / test / raw-region case matches Kestra's output (reuse an
  oracle corpus row or two as the fixture).

**Capability (no regression):** the constructed host renders a JDBC task's pre-rendered `sql`
(brace-free) as a no-op; the task still produces its outputs as before #18b.

## 6. Risks and known gaps (recorded, for the #18 docs follow-up and 18e)

- **Per-row template inside a property is not supported (Fork B gap).** egret pre-renders property
  values against base variables at dispatch; a `{{ row.col }}` placed in a property is resolved then
  (its per-row variable undefined) and does not reach the host raw. #18b serves per-row only for
  templates a plugin constructs at runtime and passes to `render(x, extraVars)`. Full support needs
  raw passthrough (18e), which also requires refusing `secret()` in a host-rendered property (the
  host holds no secret key, §3.1).
- **Double-render of a literal brace.** A pre-rendered property value that contains a literal `{{`
  (rare: escaped braces, or rendered data that itself looks like a template) is rendered a second time
  by the host when the plugin calls `render*` on it, where identity previously passed it through.
  Kestra would render such a value once; egret renders it twice. Narrow — egret's pre-render seldom
  emits live braces. Recorded, not fixed.
- **`secret()` in a host render is unsupported.** The host's `VariableRenderer` has no secret source
  (§3.1: the host holds no key), so a per-row / deferred expression that calls `secret()` fails at
  render (exit 3), never leaks. egret resolves `secret()` only in its Rust pre-render. Recorded; a jar
  that needs `secret()` inside a host-rendered expression is 18e work (secret injection, roadmap #10).
- **SECRET-input values render as `******` in the host.** A host render of `{{ inputs.secretField }}`
  yields the mask, not the secret (the snapshot is masked, §3.1). This is the correct, safe behaviour,
  noted so a plugin author is not surprised.
- **Snapshot size.** The snapshot duplicates context already used to pre-render; the byte cap bounds
  it. Large upstream outputs could hit the cap on a task that never renders anything at runtime; the
  cap message names the setting.

## 7. Roadmap bookkeeping

- Roadmap line 93 (#18) item "Deferred and per-row rendering" is served in part by #18b; the raw
  passthrough half moves to 18e (noted in the roadmap doc §7/§8 and the roadmap memory).
- `plugin-host` README / in-repo census note updated (the host's render surface, like the RunContext
  surface in #18a, is not tracked by `property-treatment.json`; no cell moves).
- No migration (no schema change).

## 8. Task decomposition (for the plan)

- **T0** — measurement: record BASE; confirm the identity surface and the admitted-jar no-regression
  premise; stand up the throwaway Postgres for the Rust DB-gated path if needed.
- **T1** — Rust: `variables` snapshot into `task.json`, byte cap, secret-free test.
- **T2** — Java: construct `VariableRenderer`; wire the twelve `render*` methods; Java tests.
- **T3** — taxonomy / in-repo docs: class Javadoc, README census note, roadmap §7/§8, justfile
  comment if any; whole-branch opus review.

The user-facing bilingual docs ride the owed combined #18 docs follow-up in `egret-data/docs`
(out of scope here).
