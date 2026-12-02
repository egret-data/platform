# Workflow plugin-host host-side rendering (deferred + per-row) — package #18b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give egret's plugin host a real Kestra renderer: a plugin's `runContext.render*` calls evaluate Pebble over a variable snapshot egret ships in `task.json`, so deferred-with-extra-variables and per-row rendering work — replacing the identity passthrough — while egret keeps pre-rendering properties and resolving `secret()` in Rust.

**Architecture:** The host is a one-shot JVM subprocess (`task.json` in, `::{"outputs":…}::`/`::{"kv":…}::` markers out; `EgretPluginHost`/`ShimRunContext`). Today the Rust handler renders the task's properties once (`render_with_secrets`) and the shim's `render*` are identity (`ShimRunContext.java:161-215`). #18b keeps the Rust pre-render and adds (1) a `variables` snapshot in `task.json` — the execution's render context (`task.render`), **masked with its `redactions()`** so no SECRET-input clear value leaks (KI-112); and (2) a standalone Kestra `VariableRenderer` in the host (built like the Pebble oracle, `oracle/src/main/java/host/Oracle.java:134-161`) that the twelve `render*` methods call over that snapshot plus any per-call extra variables. An already-pre-rendered value (no live `{{ }}`) renders to itself, so the admitted JDBC jars do not regress. This is a **capability ahead of its consumer** (no admitted jar does per-row / deferred-with-extra-vars rendering), like #18a's KV bridge. Raw property passthrough (Fork B) is **not** built here.

**Tech Stack:** Java 25 (plugin host, Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Kestra `96893b589` (`io.kestra.core.runners.VariableRenderer`, `VariableConfiguration`).

## Global Constraints

- Base branch `feat-workflow-18b-plugin-host-render`, off fresh `main` (`f70762c97`, the #18a merge). Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (a new `task.json` field only). Task 0 confirms.
- **Keep Rust pre-render + `secret()` in Rust unchanged** (Fork A, spec §1.3). The host renderer is additive; egret still renders properties and resolves `secret()` before dispatch.
- **Secret-free snapshot is load-bearing.** The snapshot is masked with `task.render.redactions()` (the KI-112 secret-value list) before it is written to `task.json`. A test asserts a SECRET input's clear value is absent from the snapshot. `secret()` is never in the snapshot (it is a function, and the host has no secret source); a host render that calls `secret()` fails (exit 3), never leaks.
- **No admitted-jar regression.** A value egret already fully rendered contains no live `{{ }}`, so the host's real render of it is the identity string. Task 2 proves this with a brace-free value.
- **Byte cap.** The serialised snapshot is capped at `MAX_VARS_BYTES` (`commands.rs:214`, 1 MiB constant — not a `workflow.storage.*` key). Over the cap ⇒ the run fails before dispatch with `plugin_variables_too_large`; the snapshot is never silently truncated.
- **Exit protocol unchanged:** `0` ok, `2` refused/invalid, `3` plugin threw, `4` needs-what-egret-does-not-provide. A render failure in the host is the plugin's work failing ⇒ **exit 3** (not 2 or 4); do not touch `exitCodeFor`/`EXIT_NEEDS_W9`.
- The nine kept-refused `RunContext` methods from #18a stay refused (§3.1/§3.2); #18b does not touch them.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; scoped tests include the binary Task 0 finds the plugin-task tests in (the in-crate `worker::handlers::kestra` and `worker::commands`), plus any suite Task 0's grep sweep flags; `cargo check -p egret-workflow` (no `--tests`). Java gate: `just test-plugin-host` = `plugin-host/fetch-plugins.sh plugin-host/target/plugins` then `mvn -f plugin-host/pom.xml verify`, with **`JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home`** (Task 0 Finding 5: the PATH `java` is Temurin 21; Kestra 2.x needs JDK 25). Read the real `test result:` / Maven `BUILD SUCCESS` line, never a `| tail`'d exit code. No `timeout` (not on macOS).
- Docs: user-visible changes ride the owed combined #18 docs follow-up in `egret-data/docs` (out of scope here; Task 3 updates only the in-repo roadmap + plan-adjacent notes).

---

## File Structure

- `crates/egret-workflow/src/runners/env.rs` *(modify)* — add `RenderContext::variables_snapshot(&self) -> serde_json::Value`: serialise each binding to JSON and mask the result with the context's `redactions`. One responsibility: produce the secret-free snapshot the host renders over.
- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify)* — a `variables: serde_json::Value` field on the `Bridge` builder (`:156`); fill it from `task.render.variables_snapshot()`; byte-cap it against `MAX_VARS_BYTES`; serialise it into `task.json` beside `storage`/`namespaceFiles`/`kv` (`:283-296`).
- `plugin-host/src/main/java/io/kestra/core/runners/EgretVariableRenderer.java` *(create)* — a tiny factory that builds a standalone Kestra `VariableRenderer` (mirrors `Oracle.wireRenderFunctions`): `VariableConfiguration` (cache off, default `maxRenderDepth`) + the Pebble engine with Kestra's extension. One responsibility: the renderer, constructible without Micronaut.
- `plugin-host/src/main/java/io/kestra/core/runners/ShimRunContext.java` *(modify)* — hold the `VariableRenderer` and the snapshot variables (via `setVariables`); replace the twelve identity `render*`/`renderTyped`/`renderMap` bodies (`:161-215`) with real renders over `getVariables()` (+ extra vars).
- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify)* — parse `task.json`'s `variables` object into a `Map<String,Object>` and pass it to the `ShimRunContext`; construct/inject the `VariableRenderer`.
- `plugin-host/src/test/java/io/kestra/core/runners/ShimRunContextRenderTest.java` *(create)* — the twelve render methods over a snapshot; per-row extra vars; no-op on a brace-free value; undefined var / over-depth → throws; a Kestra-parity fixture row.
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTest.java` *(modify)* — e2e: a `task.json` with a `variables` object; a run whose task renders `{{ … }}` from it; a render failure exits 3.
- `crates/egret-workflow/src/worker/handlers/kestra.rs` tests (in-crate `#[cfg(test)]`) *(modify)* — snapshot shape in `task.json`; byte-cap failure; the secret-mask test is a unit test on `variables_snapshot` in `env.rs`.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — §7/§8: the "Deferred and per-row rendering" item of #18 is served in part; raw passthrough moves to 18e.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record every finding, with exact file:line, in the task report — later tasks reference it.

- [ ] **BASE + migration.** `git rev-parse HEAD` on `feat-workflow-18b-plugin-host-render` (off `main` `f70762c97`). Confirm no migration (grep newest `migrations/` number only to record it).
- [ ] **The identity render surface.** In `ShimRunContext.java:161-215` record every `render*` method to replace, with exact signatures and line numbers: `render(String)` (`:163`), `renderTyped(String)` (`:168`), `render(String,Map)` (`:173`), `render(List)` (`:178`), `render(List,Map)` (`:183`), `render(Set)` (`:188`), `render(Set,Map)` (`:193`), `render(Map)` (`:198`), `render(Map,Map)` (`:203`), `renderMap(Map)` (`:208`), `renderMap(Map,Map)` (`:213`). Confirm `render(Property)` is **not** overridden (it delegates to `DefaultRunContext`, which reaches the overridden `render(String)` — so no extra override is needed). Record the constructor's `setVariables(Collections.emptyMap())` (`:147`) and `setPluginConfiguration` (`:148`), the signatures of `DefaultRunContext.getVariables()`/`setVariables(Map)`, and how `renderTyped` differs from `render` in `DefaultRunContext` (what type it infers and the Kestra helper it uses).
- [ ] **VariableRenderer construction (the load-bearing feasibility).** In `oracle/src/main/java/host/Oracle.java:121-161` (`wireRenderFunctions`) record exactly how a standalone `VariableRenderer` is built: the `VariableConfiguration` fields set (`cacheEnabled=false`, `maxRenderDepth` default 16), the Pebble `extension`/engine construction, and the `new VariableRenderer(factory, configuration)` call. Record the public constructor signature of `io.kestra.core.runners.VariableRenderer` and `VariableConfiguration` in Kestra `96893b589`, and whether `VariableRenderer.render(String, Map)` is the method to call (and what it throws — `IllegalVariableEvaluationException`). Confirm these classes are on the plugin-host classpath (they are: `plugin-host/pom.xml:9` links the same Kestra core the oracle uses).
- [ ] **EgretPluginHost anchors.** Where `task.json` is parsed (`storageSpec(doc)`), where the `ShimRunContext` is constructed, where `run()` is invoked and outputs/kv printed, and `exitCodeFor`. Record how to read a new top-level `variables` object beside `storage`/`kv` and pass a `Map<String,Object>` to the `ShimRunContext`; and where the `VariableRenderer` should be built (once) and injected.
- [ ] **Rust: the snapshot source.** In `worker/handlers/kestra.rs`: the `Bridge` struct (`:156-181`) and its `task.json` serialisation (`:283-296`, the `json!` with `storage`/`namespaceFiles`/`kv`/`context`); the `render_with_secrets(&parsed.properties, &task.render, …)` call (`:961`) and that `task.render` is a `RenderContext`; where `self.bridge(task, &rendered)` builds the `Bridge` (`:978`). Record the exact point to fill `bridge.variables` and the byte-cap failure path to mirror (how a pre-dispatch refusal becomes `Outcome::failed_with`).
- [ ] **RenderContext API.** In `runners/env.rs:352-470`: `bindings()` (`:385`, `&[(String, MjValue)]`), `redactions()` (`:419`, `&[String]`), `from_json_object` (`:462`). Confirm `MjValue` is `minijinja::Value` and that `serde_json::to_value(&mj_value)` serialises a binding (if not, record the inverse of `json_to_minijinja` to use). Record `crate::logs::mask(text, &[String]) -> Cow<str>` (used at `claim.rs:1858`) as the masking function `variables_snapshot` reuses.
- [ ] **SECRET inputs are revealed into bindings (the security premise).** Confirm `render.rs:250` reveals the sealed SECRET inputs into the `inputs` binding (KI-112) and that `task.render.redactions()` carries exactly those clear values (`claim.rs:271`, `.masked(&redactions)` at `:374`). This is why the snapshot must be masked; record the one place redactions are populated so the test can reproduce it.
- [ ] **MAX_VARS_BYTES.** Confirm `commands.rs:214` `pub const MAX_VARS_BYTES: usize = 1_048_576;` and how the outputs/`vars`/`kv` paths apply it (`commands.rs` `ingest_line`), so the snapshot cap mirrors it and its failure message style.
- [ ] **Admitted-jar no-regression premise.** Confirm (via `javap -p -c` over `plugin-host/target/plugins/plugin-jdbc-postgres-2.0.0.jar`, class `io.kestra.plugin.jdbc.AbstractJdbcBaseQuery`) that every property is `Property<T>` rendered via `render(Property).as(Class)`, and that no admitted class calls `render(String, Map)` with per-row vars. Record this as the guard Task 2 proves (a brace-free pre-rendered value renders to itself).
- [ ] **Census.** Confirm `property-treatment.json` / `measure.rs` do not track the plugin-host render surface (expected: no cell moves — the census tracks flow/task properties, not RunContext methods). Record the verdict for Task 3.
- [ ] **Grep-all-tests sweep.** `grep -rn` across `plugin-host/src/test/` and `crates/egret-workflow/src/` + `tests/` for tests that assert the OLD identity render (any test that passes `{{ … }}` to a `ShimRunContext.render*` and expects it back unchanged). Record each, so Tasks 1–2 update them (the diff-based review cannot see a pre-existing test the change invalidates).
- [ ] **Build commands.** Confirm `just test-plugin-host`, Java 25 (`java -version`), and the Rust test binary holding the kestra-handler tests. Note that the secret-mask test (Task 1) is a pure `env.rs` unit test and needs **no** DB; the `task.json` snapshot-shape test is likewise pure (no DB).

---

## Task 1: Rust — the masked variable snapshot into `task.json`

**Files:**
- Modify: `crates/egret-workflow/src/runners/env.rs` (add `variables_snapshot`)
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs` (`Bridge.variables`, fill, cap, serialise)
- Test: in-crate `#[cfg(test)]` in `env.rs` (secret-mask + shape) and `kestra.rs` (task.json shape + byte cap)

**Interfaces:**
- Consumes: Task 0's `RenderContext::bindings()`/`redactions()`, `crate::logs::mask`, `serde_json::to_value` over `MjValue`; the `Bridge` struct + its `task.json` serialisation site; `MAX_VARS_BYTES`.
- Produces: `RenderContext::variables_snapshot(&self) -> serde_json::Value` (a masked JSON object); `Bridge.variables: serde_json::Value`; `task.json` carries a top-level `variables` object for every plugin task run; an over-cap snapshot fails the run with `plugin_variables_too_large`.

- [ ] **Step 1 (env.rs): failing test for `variables_snapshot`.** In `env.rs` `#[cfg(test)]`:

```rust
#[test]
fn variables_snapshot_is_json_and_masks_redactions() {
    let mut cx = RenderContext::new();
    cx.insert("inputs", serde_json::json!({"user": "alice", "pw": "s3cr3t-value"}));
    cx.insert("vars", serde_json::json!({"n": 3}));
    cx.redact(&["s3cr3t-value".to_string()]); // KI-112: a SECRET input's clear value

    let snap = cx.variables_snapshot();
    assert_eq!(snap["inputs"]["user"], serde_json::json!("alice"));
    assert_eq!(snap["vars"]["n"], serde_json::json!(3));
    // the secret never survives into the snapshot
    let text = serde_json::to_string(&snap).unwrap();
    assert!(!text.contains("s3cr3t-value"), "snapshot leaked a SECRET input value");
    assert!(text.contains("******"), "the secret value should be masked");
}

#[test]
fn variables_snapshot_masks_secrets_with_json_special_chars() {
    // Task 0 Finding 3: masking the serialised text would miss a secret with " or \
    // (JSON-escaped in the text). variables_snapshot must mask the leaves, so it does not.
    let mut cx = RenderContext::new();
    let secret = r#"a"b\c"#;
    cx.insert("inputs", serde_json::json!({"token": secret}));
    cx.redact(&[secret.to_string()]);

    let snap = cx.variables_snapshot();
    let text = serde_json::to_string(&snap).unwrap();
    assert!(!text.contains("a\\\"b"), "escaped secret leaked through text masking");
    assert_eq!(snap["inputs"]["token"], serde_json::json!("******"));
}
```

- [ ] **Step 2: run it, verify it fails** (`variables_snapshot` does not exist).

Run: `cargo test -p egret-workflow --lib runners::env::`
Expected: FAIL (method not found).

- [ ] **Step 3 (env.rs): implement `variables_snapshot`.** Map each binding to JSON (`serde_json::to_value(&MjValue)` works — Task 0 F-serialize, confirmed against minijinja 2.24.0 source; Task 1 Step 1's test is also the round-trip proof), build the object, then **mask the JSON TREE at its string leaves and map keys — NOT the serialised text** (Task 0 Finding 3: `crate::logs::mask` is a plain string replace, so a secret containing `"`, `\` or a control char would be JSON-escaped in the serialised form and slip past the mask; masking the leaves closes that leak):

```rust
/// The render context as a JSON object, masked with [`Self::redactions`] at every
/// string leaf and map key so no SECRET value survives (KI-112). What the plugin
/// host renders over (#18b). A binding whose minijinja value cannot serialise is
/// dropped (Task 0: file-function objects are not in `bindings()`, only in
/// `to_minijinja()`, so nothing lossy reaches here).
pub fn variables_snapshot(&self) -> JsonValue {
    let mut object = serde_json::Map::new();
    for (name, value) in &self.bindings {
        if let Ok(json) = serde_json::to_value(value) {
            object.insert(name.clone(), json);
        }
    }
    let mut snapshot = JsonValue::Object(object);
    mask_json(&mut snapshot, &self.redactions);
    snapshot
}

/// Masks every string leaf AND every object key of `value` with `redactions`,
/// in place (the secret-free guarantee, applied to the structure not its text).
fn mask_json(value: &mut JsonValue, redactions: &[String]) {
    match value {
        JsonValue::String(s) => { *s = crate::logs::mask(s, redactions).into_owned(); }
        JsonValue::Array(items) => items.iter_mut().for_each(|v| mask_json(v, redactions)),
        JsonValue::Object(map) => {
            // mask keys too: a SECRET value used as a map key must not survive.
            let remapped: serde_json::Map<String, JsonValue> = std::mem::take(map)
                .into_iter()
                .map(|(k, mut v)| {
                    mask_json(&mut v, redactions);
                    (crate::logs::mask(&k, redactions).into_owned(), v)
                })
                .collect();
            *map = remapped;
        }
        _ => {}
    }
}
```

(`mask_json` is a free function in `env.rs`, not a method — it needs no `self`.)

- [ ] **Step 4: run it, verify it passes.** `cargo test -p egret-workflow --lib runners::env::`

- [ ] **Step 5 (kestra.rs): failing test for the `task.json` snapshot + cap.** In the `kestra.rs` `#[cfg(test)]` module (reuse the `task_json(cmds)` helper at `:1168`), a test that dispatches a plugin task whose `task.render` has `inputs`/`vars` and asserts `task_json(cmds)["variables"]` is the masked object; and a second test that a snapshot over `MAX_VARS_BYTES` fails the run with a message containing `plugin_variables_too_large` and dispatches nothing.

- [ ] **Step 6: run it, verify it fails** (no `variables` field yet).

- [ ] **Step 7 (kestra.rs): add + fill + cap + serialise `Bridge.variables`.** Add the field to `Bridge` (`:156`):

```rust
/// `task.json`'s `variables` (#18b): the execution render context, masked with
/// `task.render.redactions()`, that the host's VariableRenderer renders over.
pub variables: serde_json::Value,
```

Fill it where `self.bridge(task, &rendered)` builds the `Bridge` (near `:978`), from `task.render.variables_snapshot()`; before returning the `Bridge`, if its serialised length exceeds `MAX_VARS_BYTES`, return `Outcome::failed_with(format!("{type_id}: plugin_variables_too_large: …"))` (mirror the existing pre-dispatch refusal shape). Serialise it into `task.json` beside `kv` (`:289`): add `"variables": bridge.variables,` to the `json!` block.

- [ ] **Step 8: run it, verify it passes.** `cargo test -p egret-workflow --lib worker::handlers::kestra`

- [ ] **Step 9: update the three Rust `task.json` key-set assertions** that break when `variables` is added (Task 0 Finding 7): `kestra.rs:1429` (keys `kv,mask,namespaceFiles,properties,storage,type`), `:1931` and `:1975` (the sets that include `baseUri,context,…`), and the module doc comment at `kestra.rs:39-40` listing the keys. Add `variables` to each expected set / doc line. Run the scoped bar (`worker::handlers::kestra`, `worker::commands`).

- [ ] **Step 10: leave uncommitted for review** (controller commits). Report the Rust test names run and their `test result:` lines.

---

## Task 2: Java — the host renderer over the snapshot

**Files:**
- Create: `plugin-host/src/main/java/io/kestra/core/runners/EgretVariableRenderer.java`, `plugin-host/src/test/java/io/kestra/core/runners/ShimRunContextRenderTest.java`
- Modify: `plugin-host/.../ShimRunContext.java`, `plugin-host/.../EgretPluginHost.java`, `plugin-host/.../EgretPluginHostTest.java`

**Interfaces:**
- Consumes: Task 0's `VariableRenderer`/`VariableConfiguration` construction (from `Oracle.wireRenderFunctions`) and `VariableRenderer.render(String, Map)`; the eleven identity methods at `ShimRunContext.java:161-215`; `DefaultRunContext.getVariables()`/`setVariables(Map)`; Task 1's `task.json` `variables` object.
- Produces: `EgretVariableRenderer.build()` returns a standalone `VariableRenderer`; `ShimRunContext` renders through it over `getVariables()` (+ extra vars); `EgretPluginHost` parses `variables` into the context. A render failure throws `IllegalVariableEvaluationException` → host exit 3.

- [ ] **Step 1: failing test for the renderer wiring.** In `ShimRunContextRenderTest.java`:

```java
@Test
void renders_over_the_snapshot_and_merges_extra_vars() {
    var ctx = ShimRunContext.forTest(
        Map.of("inputs", Map.of("name", "alice"), "vars", Map.of("n", 3)),
        EgretVariableRenderer.build());

    // smoke: the real VariableRenderer actually evaluates (Task 0 F7 — the oracle never
    // called the real render(), so prove the wiring renders an expression, not just a var).
    assertThat(ctx.render("{{ 1 + 1 }}")).isEqualTo("2");
    assertThat(ctx.render("hi {{ inputs.name }}")).isEqualTo("hi alice");
    assertThat(ctx.render("n={{ vars.n }}")).isEqualTo("n=3");
    // per-row: extra variables win and are visible
    assertThat(ctx.render("{{ row.col }}-{{ inputs.name }}", Map.of("row", Map.of("col", "X"))))
        .isEqualTo("X-alice");
    // a value egret already rendered (no braces) renders to itself — no JDBC regression
    assertThat(ctx.render("SELECT 1")).isEqualTo("SELECT 1");
    // list / map variants
    assertThat(ctx.render(List.of("{{ inputs.name }}", "lit"))).isEqualTo(List.of("alice", "lit"));
    assertThat(ctx.renderMap(Map.of("{{ 'k' }}", "{{ vars.n }}"))).isEqualTo(Map.of("k", "3"));
}

@Test
void an_undefined_variable_throws() {
    var ctx = ShimRunContext.forTest(Map.of(), EgretVariableRenderer.build());
    assertThatThrownBy(() -> ctx.render("{{ missing.x }}"))
        .isInstanceOf(IllegalVariableEvaluationException.class);
}
```

(`ShimRunContext.forTest(Map, VariableRenderer)` is a small test factory to add in Step 3; adapt the exact `render` assertions to Kestra's output if Task 0 shows a trailing-newline / coercion nuance.)

- [ ] **Step 2: run it, verify it fails.** `mvn -f plugin-host/pom.xml test -Dtest=ShimRunContextRenderTest` → FAIL (class/factory not found).

- [ ] **Step 3: implement `EgretVariableRenderer` + wire `ShimRunContext`.**

`EgretVariableRenderer.java` — port `Oracle.wireRenderFunctions` **in full** (Task 0 Finding 7: `new VariableRenderer(factory, cfg)` calls `factory.create()` eagerly, which needs an `ApplicationContext`; `VariableConfiguration`'s fields are package-private, so `cacheEnabled=false` needs reflection; and the Oracle never calls the real `render()`, so this must be smoke-tested). Mirror the Oracle's recorded steps (`oracle/src/main/java/host/Oracle.java:121-201`), then set the Pebble engine by hand as the Oracle's `generate` path does:

```java
package io.kestra.core.runners;
// imports (Task 0, Oracle :22-34): io.kestra.core.runners.VariableRenderer,
// io.kestra.core.runners.configuration.VariableConfiguration,
// io.kestra.core.runners.pebble.{Extension, PebbleEngineFactory},
// io.kestra.core.runners.pebble.functions.{RenderFunction, RenderOnceFunction},
// io.pebbletemplates.pebble.PebbleEngine, io.micronaut.context.ApplicationContext,
// java.lang.reflect.{Field, Proxy}, java.util.List

public final class EgretVariableRenderer {
    private EgretVariableRenderer() {}

    /** A standalone Kestra VariableRenderer, no Micronaut — built like the Pebble oracle
     *  (Oracle.wireRenderFunctions + buildEngine). Smoke-tested in ShimRunContextRenderTest. */
    public static VariableRenderer build() {
        try {
            var extension = new Extension();
            var configuration = new VariableConfiguration();
            setField(configuration, VariableConfiguration.class, "cacheEnabled", false);

            VariableRenderer[] holder = new VariableRenderer[1];
            ApplicationContext context = (ApplicationContext) Proxy.newProxyInstance(
                EgretVariableRenderer.class.getClassLoader(),
                new Class<?>[]{ApplicationContext.class},
                (proxy, method, args) -> switch (method.getName()) {
                    case "getBean" -> holder[0];
                    case "getBeansOfType" -> List.of(extension);
                    case "hashCode" -> System.identityHashCode(proxy);
                    case "equals" -> proxy == args[0];
                    case "toString" -> "egret plugin-host ApplicationContext";
                    default -> throw new UnsupportedOperationException(method.getName());
                });

            var render = new RenderFunction();
            var renderOnce = new RenderOnceFunction();
            setField(render, RenderFunction.class, "applicationContext", context);
            setField(render, RenderFunction.class, "variableConfiguration", configuration);
            setField(renderOnce, RenderOnceFunction.class, "applicationContext", context);
            setField(renderOnce, RenderOnceFunction.class, "variableConfiguration", configuration);
            setField(extension, Extension.class, "renderFunction", render);
            setField(extension, Extension.class, "renderOnceFunction", renderOnce);

            var factory = (PebbleEngineFactory) PebbleEngineFactory.class
                .getConstructors()[0].newInstance(context, configuration, null); // 3rd arg MeterRegistry=null
            holder[0] = new VariableRenderer(factory, configuration);

            PebbleEngine engine = new PebbleEngine.Builder()
                .extension(extension).strictVariables(true).cacheActive(false)
                .newLineTrimming(false).autoEscaping(false).allowOverrideCoreOperators(true).build();
            holder[0].setPebbleEngine(engine);
            return holder[0];
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("could not build the plugin-host VariableRenderer", e);
        }
    }

    private static void setField(Object target, Class<?> owner, String name, Object value)
            throws ReflectiveOperationException {
        Field f = owner.getDeclaredField(name);
        f.setAccessible(true);
        f.set(target, value);
    }
}
```

(Adjust the exact field names / constructor arity only if Task 0's recorded signatures differ in this Kestra pin; the shape is the Oracle's, verified at `Oracle.java:121-201`.)

In `ShimRunContext`: hold a `VariableRenderer renderer`; add it to the constructor chain (default to `EgretVariableRenderer.build()` so existing constructors still compile) and set the variables via `setVariables(snapshot)` instead of `Collections.emptyMap()` when a snapshot is provided. Replace each identity method:

```java
@Override public String render(String inline) { return renderer.render(inline, this.getVariables()); }
@Override public String render(String inline, Map<String, Object> variables) {
    return renderer.render(inline, merged(variables));            // extra vars win on collision
}
@Override public List<String> render(List<String> inline) { return inline.stream().map(this::render).toList(); }
@Override public List<String> render(List<String> inline, Map<String, Object> v) {
    return inline.stream().map(s -> render(s, v)).toList();
}
// Set, Map(values), renderMap(keys+values), and their (…, Map) variants: map the single render over elements.
// renderTyped: render then infer the type the way DefaultRunContext does (Task 0 records the helper).

private Map<String, Object> merged(Map<String, Object> extra) {
    var m = new HashMap<String, Object>(this.getVariables());
    m.putAll(extra);
    return m;
}
```

Add `static ShimRunContext forTest(Map<String,Object> variables, VariableRenderer renderer)` that builds a context with those variables set and that renderer.

- [ ] **Step 4: run it, verify it passes.** `mvn -f plugin-host/pom.xml test -Dtest=ShimRunContextRenderTest`

- [ ] **Step 5: parse `variables` in `EgretPluginHost`.** Beside the `storage`/`kv` parsing, read an optional top-level `variables` object into a `Map<String,Object>` (absent ⇒ empty map) and pass it to the `ShimRunContext` (with a renderer from `EgretVariableRenderer.build()`). A malformed `variables` (not an object) ⇒ `Refused` (exit 2), same as the other `task.json` validation.

- [ ] **Step 6: e2e render test.** In `EgretPluginHostTest.java`, a `task.json` with `variables: {"inputs": {...}}` and a task that renders `{{ inputs.x }}` at run time; assert the rendered output. Add a case where the task renders `{{ missing }}` and assert the host exits **3** (plugin threw), not 2 or 4. Run `-Dtest=EgretPluginHostTest`.

- [ ] **Step 7: Kestra-parity fixture.** Add one assertion that the host renderer matches Kestra on a non-trivial case (a filter or raw-region row borrowed from `oracle/corpus.json`, e.g. a `{{ 'a' | upper }}` or a `{% raw %}` case), proving the renderer is Kestra's, not a reimplementation.

- [ ] **Step 8: rewrite the old identity test** at `EgretPluginHostTest.java:213-217` (`render_is_identity`, the only Java test asserting identity — Task 0 Finding 7). It asserts `render("{{ not rendered }}") == "{{ not rendered }}"` and `render("{{ x }}", Map.of("x","y")) == "{{ x }}"`. Rewrite to the real-render expectation: with a snapshot/renderer, `render("{{ x }}", Map.of("x","y"))` is `"y"`, and `render("{{ missing }}")` under strict variables throws `IllegalVariableEvaluationException` (rename the test accordingly, e.g. `render_evaluates_templates`).

- [ ] **Step 9: leave uncommitted.** Report every Java test run with its `BUILD SUCCESS` / result line.

---

## Task 3: Docs, roadmap, census and whole-branch review

**Files:**
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (§7/§8)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` **only if** Task 0 found a census cell moves (expected: none)
- Modify: `ShimRunContext.java` class Javadoc (line 43 "render* returns its input" is now stale)

- [ ] **Step 1: roadmap §7/§8.** Record that the "Deferred and per-row rendering" item of #18 is served in part by #18b: the host renders over a masked `task.json` `variables` snapshot (deferred-with-extra-vars + per-row for runtime-constructed templates); raw property passthrough and `secret()`-in-host move to 18e. Note it is capability-tested (no admitted jar uses it) and the double-render / per-row-in-property gaps (spec §6).
- [ ] **Step 2: Javadoc.** Update `ShimRunContext.java`'s class Javadoc (`:43`, "Every `render*` returns its input") to describe the real renderer over the snapshot, and note `secret()` is unsupported in a host render.
- [ ] **Step 3: census.** If Task 0 found no tracked cell (expected), add a one-line note in `README.md` that the plugin-host render surface is not tracked by `property-treatment.json`, so #18b moves no census cell. If a cell does move, regenerate per the `measure.rs` bless path and run the census goldens.
- [ ] **Step 4: run the full gates** (controller). Rust: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, the scoped bar + any Task-0-flagged suite, `cargo check -p egret-workflow` (no `--tests`). Java: `just test-plugin-host`. Record every real result line.
- [ ] **Step 5: leave uncommitted.** Report.

---

## Self-review notes (for the executor)

- **Spec coverage:** masked snapshot into `task.json` (Task 1, env.rs `variables_snapshot` + kestra.rs `Bridge.variables`); byte cap (Task 1); host `VariableRenderer` over the snapshot, per-row extra-vars, no-op on resolved values (Task 2); render failure → exit 3 (Task 2); Kestra-parity of the renderer (Task 2 fixture); taxonomy/roadmap/Javadoc (Task 3). ✓
- **Secret-free is load-bearing and tested at the unit level** (Task 1 Step 1, `env.rs`, no DB): a SECRET input's clear value is masked out of the snapshot via `redactions`. Do not weaken it to an integration-only check.
- **No admitted-jar regression** (Task 2): a brace-free pre-rendered value renders to itself. This is the guard that the JDBC jars keep working; keep it in the suite.
- **Capability-tested, not corpus-tested:** no admitted jar performs per-row / deferred-with-extra-vars rendering (spec §2.3), so the per-row proof is a constructed host run, not a Kestra-corpus golden.
- **Exit codes unchanged** — a render failure is exit 3 (plugin threw); do not add a new exit code and do not touch `exitCodeFor`/`EXIT_NEEDS_W9`.
- **The feasibility hinge is the standalone `VariableRenderer`** (Task 0 + Task 2): it is proven by `Oracle.wireRenderFunctions`; if its construction differs in this Kestra pin, Task 0 records the exact calls before Task 2 writes `EgretVariableRenderer`.
- **The pre-existing-test trap:** Task 0's grep sweep must list every test that pins the OLD identity render, so Tasks 1–2 update them (the diff-based review cannot see a test the change silently invalidates).
