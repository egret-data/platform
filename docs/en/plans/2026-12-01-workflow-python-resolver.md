# Workflow Python dependency resolver (pip-only) — package #17d Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour the Python `dependencies` property on `python.Commands` / `python.Script` by prepending a `pip install` step (operator-configured index, install target under the working directory), and keep the other six Python resolver properties refused with honest §3.1 (supply-chain) / §3.2 (execution-model) reasons.

**Architecture:** `dependencies` joins a new `PYTHON_IMPLEMENTED` list and is parsed into `ScriptTask.dependencies`. At render time the handler validates each rendered spec, builds ONE shell line `pip install --index-url '<cfg>' --target "$WORKING_DIR/.pydeps" -- '<spec>' …` (every spec its own POSIX-single-quoted word, never interpolated bare), inserts it at the front of the rendered `beforeCommands` (so `prefix()` brackets it and `set -e` covers it), and sets `PYTHONPATH=<WORKING_DIR>/.pydeps` (joined in front of an author `PYTHONPATH`). The index URL comes from the new operator key `workflow.python_index_url` (default `https://pypi.org/simple`), carried to the handler on `ScriptRuntime`. The six kept refusals get kept-design wording (`Lift::Security` → roadmap §3.1 for `uv*`; `Lift::KeptDesign` → §3.2 for the rest), recorded in the roadmap. Then the census reconcile. No runner change, no migration.

**Tech Stack:** Rust (egret-workflow, egret-config). Measured against Kestra plugin `plugin-script-python` 1.9.8 (jar, not in the OSS tree) and the pinned OSS tree `96893b589`.

## Global Constraints

- Base: branches off fresh `main` (independent of 17a/17b — touches `worker/handlers/script.rs` Python assembly + egret-config, not runner-prop parsing). Task 0 records the real BASE and whether #17e (`runner`/`targetOS`) is already on `main`: the `COMMON_*` lists in `scripts/mod.rs` and the README census differ before/after it, so the census baseline is taken **after** that merge. The PR targets `main`.
- **Migration-free.** Task 0 confirms (no schema change: a config key + parse/handler logic only).
- **Census moves ONLY in the reconcile task (Task 3).** Tasks 1–2 change `scripts/mod.rs` lists, `keys::lift_of`, messages and the roadmap, and run the SCOPED + unit tests, but do NOT regenerate `spec/schema/property-treatment.json` / `README.md` and do NOT run the `spec::schema` / `property_treatment` / `measure` goldens (they depend on those lists).
- `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean before push.
- Scoped test runs include `--test worker --test routes --test execution_timestamps` AND **`--test scripts_gate --test publish`** — MANDATORY because this edits the Python property lists in `scripts/mod.rs` and `keys::lift_of`: those two suites encode the OLD Python refusal contract and go red when it is lifted, but are invisible to the diff-based SDD reviews (the #17c PR #931 lesson). Task 0 greps ALL of `crates/egret-workflow/tests/` (and `src/`) for `dependencies` / `pythonVersion` / `packageManager` / `uvAutoInstallEnabled` / `uvInstaller` / `dependencyCacheEnabled` and the old `(roadmap package #17)` Python message **before lifting**, and names every hit's test binary so Tasks 1–3 run it. Add `-p egret-config` runs where the config crate is touched.
- Read the real `test result:` line, never a `| tail`'d exit code. No `timeout` (not on macOS). Postgres for DB-gated tests: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret`.
- English code and commits. **No `Closes #N`** anywhere. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- The controller does all git (branch, commit, push, PR). Implementers implement + test only: the `git add` / `git commit` lines below are for the controller, as in the 17e plan.
- **Pip specs are passed as separate argv items, never concatenated into the shell string.** The task's commands are joined into one `sh -c` string by `TaskCommands::argv`, so "separate argv item" is realised as: (1) each rendered spec is validated (no leading `-`, no control characters/newlines, no direct reference or path), then (2) emitted as its **own POSIX-single-quoted word** after a `--` end-of-options marker. A spec can therefore neither be read by pip as an option (`--index-url=…`, `-r`, `-e`) nor break out of its word into the shell. The same quoting wraps the operator index URL.
- `pip` is invoked exactly as the spec writes it (`pip install …`); the default image `python:3.13-slim` ships `pip` on `PATH`. If Task 0's measurement shows Kestra's own pip path uses `python -m pip`, record it and decide there; do not change it silently.
- Docs: user-visible (a property is honoured and a config key is added); the bilingual `egret-data/docs` update is owed as the combined #17 follow-up docs PR (out of scope here; tracked). The in-repo roadmap EN + VI (§3) ARE updated here.

---

## File Structure

- `crates/egret-workflow/src/scripts/mod.rs` *(modify)* — add `PYTHON_IMPLEMENTED`; shrink `PYTHON_REFUSED` (:213-221) to six; `implemented_properties` (:146) / `refused_properties` (:155) extend by it for python kinds; `ScriptTask.dependencies` (:343) + its literal in `parse`; the `"dependencies"` match arm; the roadmap-package test (:1173-1200).
- `crates/egret-workflow/src/scripts/pydeps.rs` *(create)* — pure helpers: `check_spec`, `posix_quote`, `pydeps_dir`, `install_step`, limits. Unit-tested incl. a real-`sh` round trip. `mod pydeps;` / `pub(crate) use` in `scripts/mod.rs`.
- `crates/egret-workflow/src/spec/keys.rs` *(modify)* — `lift_of` script-only arm (:148-165): drop `dependencies`; `uv*` → `Lift::Security`; `packageManager`/`pythonVersion`/`dependencyCacheEnabled` → `Lift::KeptDesign`; new `Lift::Security(&'static str)` variant (+ `short`/`sentence`); test `lift_of_script_and_plugin_rows` (:1328-1329).
- `crates/egret-workflow/src/worker/handlers/script.rs` *(modify)* — `ScriptRuntime.python_index_url` (:196); `render` (:285-345) builds the install step, inserts it into `before`, seeds `PYTHONPATH`; `run` (:711-718) joins an author `PYTHONPATH`; every `ScriptRuntime { … }` literal in this file's tests (:919, :1068, :1347, :1800, :1870, :2264, :3038); new handler tests.
- `crates/egret-workflow/src/worker/handlers/python.rs` *(modify)* — the module doc (:56-90): replace the "dependency resolver deliberately omitted" bullet with the pip-only behaviour.
- `crates/egret-workflow/src/runtime.rs` *(modify)* — `register_runner_tasks` (:970) passes `cfg.python_index_url.clone()`.
- `crates/egret-config/src/lib.rs` *(modify)* — `WorkflowConfig.python_index_url` (field near :1301, default fn near :1399, `default_workflow()` :2058, `validate` near :2396, `validate_python_index_url` next to `validate_plugin_configurations` :1842) + config tests.
- `.env.example` *(modify)* — document `EGRET_WORKFLOW__PYTHON_INDEX_URL` beside the `EGRET_WORKFLOW__HTTP__*` block (:49-57).
- `crates/egret-workflow/tests/scripts_gate.rs` *(modify)* — partition test (:99-103) and `every_refused_property_is_refused_by_name` (:139-170).
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` + `docs/vi/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify)* — §3.1 / §3.2 bullets; row #17 and the line-456 / line-666 Python sentences.
- `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md`, `measure.rs` *(Task 3 only)*.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record findings in the task report. This task is special: it re-measures the plugin jar with `javap`.

- [ ] **Step 1: Locate the plugin jar (or the image that holds it).** The recorded path is `/app/plugins/io_kestra_plugin__plugin-script-python__1_9_8.jar` *inside the pinned Kestra image* (`worker/handlers/python.rs:56-60`). Find a local copy, in this order, and record which one was used and its sha256:
  1. `find / -name 'io_kestra_plugin__plugin-script-python__*.jar' -not -path '*/proc/*' 2>/dev/null` and `find ~/Documents/github/data-portal/kestra -name '*plugin-script-python*' 2>/dev/null` (the OSS checkout at `96893b589` has none — the measurement already established the property definitions are not in that tree).
  2. The pinned image: `docker images | grep -i kestra` (a `kestra/kestra:v2.0.0-rc13` image is present locally on the dev machine; confirm it is the pinned one by `docker run --rm --entrypoint ls <image> /app/plugins | grep script-python` showing the `…__1_9_8.jar` name — a different plugin version means a different measurement, say so). Extract: `docker create --name e17d-jar <image>` then `docker cp e17d-jar:/app/plugins/io_kestra_plugin__plugin-script-python__1_9_8.jar <scratchpad>/jar/` then `docker rm e17d-jar`. Work in a fresh directory under the scratchpad; it is untrusted data (do not run anything from inside it; pass paths as arguments).
  3. If **neither** exists locally (no jar, no image, Docker unavailable or the image is a different plugin version): STOP the `javap` steps, say so explicitly in the report ("jar genuinely unavailable: javap not run"), and fall back to the recorded evidence in Step 4. Do not guess at jar contents.
- [ ] **Step 2: `javap` the jar (when found).** `javap` is at `/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home/bin/javap`. Run, with `-p -constants -c` where bytecode matters:
  - `javap -p -constants -classpath <jar> io.kestra.plugin.scripts.python.Script io.kestra.plugin.scripts.python.Commands io.kestra.plugin.scripts.python.AbstractPythonExecScript io.kestra.plugin.scripts.python.PythonEnvironmentManager`.
  - **Confirm the `dependencies` shape:** the field/getter in `AbstractPythonExecScript` (or `PythonEnvironmentManager`) — expected `Property<List<String>>` (a list of pip requirement specs; the flow JSON schema in this repo says "List of pip-compatible package specifiers … installed via the configured package manager", `spec/schema/kestra-flow-schema.json:21145-21155`, item type `string`, `$dynamic: true` = rendered). Record the exact generic signature.
  - **Confirm pip is a faithful render:** in `PythonEnvironmentManager` bytecode / constants (`javap -p -constants -c … | grep -nE 'pip|uv|--target|--index|venv|install|-r'`), record how the install command is built for `packageManager = UV` (default, per the schema) vs `PIP`: the literal install argv, whether specs are passed as separate args or via a requirements file, any `--index-url`/`--target`. State the conclusion in one sentence: egret's pip-only `dependencies` renders "install these packages" faithfully for the author's intent even though Kestra defaults to `uv` and builds a per-run virtualenv.
  - Record whether Kestra installs into a venv (so `PYTHONPATH`/`--target` is egret's own, documented divergence) and the interpreter literal.
- [ ] **Step 3: Confirm `--target` + `PYTHONPATH` is sound for both python types.** `python.Script` runs `python main.py` with cwd = working dir (`worker/handlers/script.rs:285-310`, `SCRIPT_FILE = "main.py"`); `python.Commands` runs the author's commands from the same cwd. A directory on `PYTHONPATH` is importable from either. Read-only confirmation: `python3 -c` is NOT needed; cite `pip install --target` docs (Context7: `pip`) and note two known limits to document: `--target` does not put console scripts on `PATH` (they land in `.pydeps/bin`), and a pre-existing `.pydeps` makes pip warn (`--upgrade` not passed; on a re-attempt the target is fresh because each attempt is a fresh container/pod, `PYTHON_REFUSED` rationale for `dependencyCacheEnabled`).
- [ ] **Step 4: Fallback evidence (always record, even when the jar was found).** `worker/handlers/python.rs:56-90` notes: classes `AbstractPythonExecScript` (default image `python:3.13-slim`), `PythonEnvironmentManager` (installs `uv`; holds `uvInstallerVersion` + `uvInstallerSha256`; builds a per-run virtualenv; interpreter literal `python`), `Script` (`.py` suffix; `true = True…` preamble). `AbstractExecScript.java:60`: `beforeCommands` is described as "e.g. `pip install -r requirements.txt`". The in-repo flow schema (`kestra-flow-schema.json`) gives: `dependencies` array-of-string; `packageManager` PIP|UV default UV; `pythonVersion`; `dependencyCacheEnabled`; `uvAutoInstallEnabled`; `uvInstallerVersion`; `uvInstallerSha256`. **What the jar-less fallback cannot confirm** (list these in the report): the exact generic type (`Property<List<String>>` vs `List<Property<String>>`), whether Kestra passes specs as argv items or via a requirements file, and any index/target flags Kestra adds.
- [ ] **Step 5: before_commands injection point.** Confirm in `worker/handlers/script.rs`: `render` (`:285-345`) renders `beforeCommands` at `:270` (`let before = render_all(...)`), builds `commands` (`:274-300`, `python main.py` at the `PythonScript` arm), `env` from `ENV_DEFAULTS` for python kinds (`:317-327`), and sets `before_commands: prefix(p.fail_fast, before)` (`:337`). `prefix` (`:603-617`) brackets a non-empty `before` between the DEBUG/INFO log markers and puts `set -e` first iff `fail_fast`. `TaskCommands::argv` (`worker/commands.rs:471`) joins `before_commands ++ commands` with `"\n"` into one `sh -c` string (`DEFAULT_INTERPRETER` `/bin/sh -c`). Confirm the install line is therefore placed by `before.insert(0, step)` BEFORE `prefix(...)`, and that the author `env` is merged AFTER render in `run` (`:711-718`, `cmds.env.extend(plain)`), which is why an author `PYTHONPATH` must be joined there. Confirm `WORKING_DIR` (`worker/commands.rs:133` = `/egret/working-dir`) is also exported as the env var `WORKING_DIR` to the command (`commands.rs:135-` doc; Docker `--env WORKING_DIR=`, K8s env) so `"$WORKING_DIR/.pydeps"` expands in the shell on both runners.
- [ ] **Step 6: egret-config shape for `workflow.python_index_url`.** Confirm `WorkflowConfig` (`egret-config/src/lib.rs:1021`) is a flat struct of `#[serde(default = "…")]` fields with nested sub-structs (`http: WorkflowHttpConfig` :1301, `deny_unknown_fields` on the sub-structs); the default is assembled in `default_workflow()` (:2058-2082, one line per field) and validated from `Config::validate` (`self.workflow.http.validate()?` :2396); env override shape `EGRET_WORKFLOW__HTTP__ALLOW_HOSTS` (`.env.example:49-57`). Decide the key's home: a **flat** `WorkflowConfig.python_index_url: String` (env `EGRET_WORKFLOW__PYTHON_INDEX_URL`) — the spec names the key `workflow.python_index_url`. Grep every place a sibling key is mirrored so none is missed: `grep -rln 'CONNECT_TIMEOUT_SECS\|connect_timeout_secs' . --exclude-dir=target --exclude-dir=node_modules --exclude-dir=.git` (found: `.env.example`, `egret-config/src/lib.rs`, docs) and check the Helm chart under `deploy/` for a `workflow:` values block that lists config keys; list every file that needs the new key. Check `crates/egret-workflow/src/runtime.rs:1258` (`fn cfg(...) -> WorkflowConfig`) to see whether tests build a `WorkflowConfig` literal (they should use `default()`).
- [ ] **Step 7: Property lists and `Lift`.** Record the current `PYTHON_REFUSED` (`scripts/mod.rs:213-221`, seven keys), `ScriptKind::{implemented,refused}_properties` (:146-163), `is_python` (:139), `ScriptTask` (:343-) and its literal in `parse` (~:355-370), the `parse` loop order (null-skip → `HANDLED_BY_TASK_MODEL` → `image` alias → `refused.contains` → `!implemented.contains` → `match key`), the refusal wording (:507-522: `property '{key}' is accepted by Kestra on {fqcn} but is not implemented by egret ({lift_of(..).short()}); remove it`), `keys::lift_of` script-only arm (`spec/keys.rs:148-165`, all seven → `Package(17)`), `Lift` (`keys.rs:59-93`: `Package`/`Enterprise`/`KeptDesign` ("`{why} (roadmap §3.2)`")/`Inert`). There is **no §3.1 variant**: Task 2 adds `Lift::Security`. `grep -rn 'Lift::' crates` and record every `match` over `Lift` (exhaustiveness) so adding a variant is complete. `grep -rn 'ScriptTask {' crates` to find every struct literal that needs the new field.
- [ ] **Step 8: Grep-all-tests sweep (the #17c-lesson reliable defence).** Before lifting, `grep -rnE 'dependencies|dependencyCacheEnabled|packageManager|pythonVersion|uvAutoInstallEnabled|uvInstaller|roadmap package #17' crates/egret-workflow/tests crates/egret-workflow/src crates/egret-server crates/egret-config` (use `-r` with `--include='*.rs'` quoted for zsh) and record every hit's **test binary**. Known from planning: `src/scripts/mod.rs:1186` (`a_refused_script_property_names_the_package_that_lifts_it`, `pythonVersion` → `roadmap package #17`), `src/spec/keys.rs:1328-1329` (`lift_of_script_and_plugin_rows`), `tests/scripts_gate.rs` (partition :99, refused-by-name :139) which read `oracle-exec/w5a-scripts.json` (`refused_in_w5a` lists the seven Python keys on both python types; the fixture is NOT edited). Hits in `tests/flow_trigger_windows.rs`, `namespaces_routes.rs`, `executor.rs`, `plugins_gate.rs` for `dependencies` are expected to be unrelated flow-dependency meanings — **verify each**, do not assume. Report any binary beyond `scripts_gate` + `publish`.
- [ ] **Step 9: Census baseline.** From `spec/schema/README.md` (rows at :276-277: `io.kestra.plugin.scripts.python.Commands` / `.Script`, 23 properties each, the "refused" column listing `dependencies, dependencyCacheEnabled, packageManager, pythonVersion, uvAutoInstallEnabled, uvInstallerSha256, uvInstallerVersion` — plus `runner`/`targetOS` if #17e's census reconcile has not merged) record: the Result line, the two python rows' honoured/refused counts, and the exact command that regenerates `property-treatment.json` (grep `property-treatment` in `measure.rs` and the README; it is the bless/update path). Expected delta from this package, relative to BASE-after-#17e: **+2 honoured / −2 refused** (`dependencies` on the two python rows only). The six kept refusals stay refused (message-only).
- [ ] **Step 10: Migration verdict + BASE.** Confirm migration-free (`ls crates/*/migrations | tail`; no table touched). `git rev-parse HEAD` after branching off fresh `main`; record whether `main` contains #17e (`grep -n '"runner"' crates/egret-workflow/src/scripts/mod.rs` inside `COMMON_IMPLEMENTED`).

---

## Task 1: Honour `dependencies` — pip install step, `PYTHONPATH`, `workflow.python_index_url`

**Files:**
- Create: `crates/egret-workflow/src/scripts/pydeps.rs`
- Modify: `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/src/spec/keys.rs`, `crates/egret-workflow/src/worker/handlers/script.rs`, `crates/egret-workflow/src/worker/handlers/python.rs`, `crates/egret-workflow/src/runtime.rs`, `crates/egret-config/src/lib.rs`, `.env.example`, `crates/egret-workflow/tests/scripts_gate.rs`
- Test: `scripts/pydeps.rs`, `scripts/mod.rs`, `spec/keys.rs`, `worker/handlers/script.rs` (`#[cfg(test)]`), `egret-config` tests, `tests/scripts_gate.rs`

**Interfaces:**
- Produces: `dependencies` accepted on `python.Commands`/`python.Script` only; `ScriptTask.dependencies: Vec<String>`; `scripts::pydeps::{check_spec, posix_quote, pydeps_dir, install_step, MAX_SPECS, MAX_SPEC_LEN}`; `ScriptRuntime.python_index_url: String`; `egret_config::{WorkflowConfig::python_index_url, DEFAULT_PYTHON_INDEX_URL}`.

### 1a — pure helpers (`pydeps.rs`)

- [ ] **Step 1: Failing tests.** Create `crates/egret-workflow/src/scripts/pydeps.rs` containing ONLY the tests below plus `use super::*;` (the module declared in `scripts/mod.rs` with `pub(crate) mod pydeps;` — add that line now so it compiles; the fns do not exist yet, so the tests fail to compile = failing):

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_requirement_is_accepted() {
        for s in [
            "requests",
            "pandas==2.0.0",
            "requests>=2.28,<3",
            "numpy[extra]~=1.26",
            "tomli; python_version < '3.11'", // environment marker (spaces, quote, `;`)
        ] {
            assert_eq!(check_spec(s), Ok(()), "{s}");
        }
    }

    #[test]
    fn an_option_a_path_a_url_or_a_control_character_is_refused() {
        for (s, why) in [
            ("", "empty"),
            ("   ", "empty"),
            ("-r requirements.txt", "option"),
            ("--index-url=http://evil/simple", "option"),
            ("-e .", "option"),
            ("pkg @ https://evil/x.whl", "direct reference"),
            ("https://evil/x.whl", "url"),
            ("git+https://github.com/a/b", "url"),
            ("./local", "path"),
            ("/abs/path", "path"),
            ("~/x", "path"),
            ("a\nb", "control"),
            ("a\0b", "control"),
        ] {
            let err = check_spec(s).expect_err(s);
            assert!(err.to_lowercase().contains(why), "{s:?}: {err}");
        }
        assert!(check_spec(&"a".repeat(MAX_SPEC_LEN + 1)).is_err());
    }

    #[test]
    fn posix_quote_round_trips_through_a_real_shell() {
        // The instrument: ask /bin/sh to echo the quoted word back; it must
        // be byte-identical, whatever the metacharacters.
        for s in [
            "plain",
            "with space",
            "it's",
            "a; touch /tmp/pwned",
            "$(id)",
            "`id`",
            "a\"b",
            "a\\b",
            "x && y | z > w",
            "star*glob?[x]",
        ] {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {}", posix_quote(s)))
                .output()
                .expect("sh runs");
            assert!(out.status.success());
            assert_eq!(String::from_utf8(out.stdout).unwrap(), s, "{s:?}");
        }
    }

    #[test]
    fn the_install_step_has_the_documented_shape() {
        let step = install_step(
            "https://pypi.org/simple",
            &["requests".to_string(), "pandas==2.0.0".to_string()],
        )
        .expect("valid");
        assert_eq!(
            step,
            "pip install --index-url 'https://pypi.org/simple' \
             --target \"$WORKING_DIR/.pydeps\" -- 'requests' 'pandas==2.0.0'"
        );
    }

    #[test]
    fn every_spec_is_its_own_quoted_word_after_the_end_of_options_marker() {
        let step = install_step("https://i/simple", &["a b".to_string(), "it's".to_string()])
            .expect("valid");
        assert!(step.ends_with(" -- 'a b' 'it'\\''s'"), "{step}");
        // a hostile-but-syntactically-plain spec stays inside its quotes
        let step = install_step("https://i/simple", &["x; rm -rf /".to_string()]).expect("valid");
        assert!(step.ends_with(" -- 'x; rm -rf /'"), "{step}");
    }

    #[test]
    fn an_invalid_spec_or_too_many_specs_fail_with_the_property_named() {
        let err = install_step("https://i/simple", &["--no-deps".to_string()]).expect_err("opt");
        assert!(err.contains("dependencies[0]"), "{err}");
        let many: Vec<String> = (0..=MAX_SPECS).map(|i| format!("p{i}")).collect();
        assert!(install_step("https://i/simple", &many).is_err());
    }

    #[test]
    fn an_empty_list_has_no_step() {
        assert_eq!(install_step("https://i/simple", &[]), Ok(String::new()));
    }

    #[test]
    fn pydeps_dir_is_under_the_working_directory() {
        assert_eq!(pydeps_dir(), format!("{}/.pydeps", crate::worker::commands::WORKING_DIR));
    }
}
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts::pydeps` → compile error (`check_spec`, `posix_quote`, `install_step`, `pydeps_dir`, `MAX_SPECS`, `MAX_SPEC_LEN` not found).

- [ ] **Step 3: Implement.** Above the test module in `pydeps.rs`:

```rust
//! The pip install step for a `python.*` task's `dependencies` (package #17d).
//!
//! Pure functions: validate a rendered requirement spec, quote it as one shell
//! word, and build the single `pip install …` line that
//! [`worker::handlers::script`](crate::worker::handlers::script) puts at the
//! front of `beforeCommands`.
//!
//! **Why quoting stands in for "separate argv items".** The container is run as
//! `sh -c <before ++ commands joined by "\n">` (`TaskCommands::argv`), so there
//! is no argv to hand a spec through. Each spec is therefore (1) validated and
//! (2) emitted as its own POSIX single-quoted word after `--`: pip cannot read
//! it as an option and the shell cannot read it as syntax.

use crate::worker::commands::WORKING_DIR;

/// The most requirement specs one task may install.
pub const MAX_SPECS: usize = 64;
/// The longest single spec, in bytes.
pub const MAX_SPEC_LEN: usize = 512;

/// `<WORKING_DIR>/.pydeps`: where `--target` installs, and what `PYTHONPATH`
/// names. A literal path (an env value is not shell-expanded).
pub fn pydeps_dir() -> String {
    format!("{WORKING_DIR}/.pydeps")
}

/// Judge one rendered requirement spec. `Err` is a sentence without the
/// property name; the caller prefixes `dependencies[i]`.
///
/// Refused: empty, over [`MAX_SPEC_LEN`], a control character (newline, NUL…),
/// a leading `-` (an option: `-r`, `-e`, `--index-url=…`), a URL or a direct
/// reference (`://`, `@`), and a filesystem path (`.`, `/`, `~` first). A direct
/// reference or path would bypass the operator's `workflow.python_index_url`,
/// which is the one egress control #17d offers.
pub fn check_spec(spec: &str) -> Result<(), String> {
    if spec.trim().is_empty() {
        return Err("is empty".to_string());
    }
    if spec.len() > MAX_SPEC_LEN {
        return Err(format!("is longer than {MAX_SPEC_LEN} bytes"));
    }
    if spec.chars().any(char::is_control) {
        return Err("contains a control character".to_string());
    }
    if spec.starts_with('-') {
        return Err(format!(
            "{spec:?} looks like a pip option; `dependencies` takes requirement specifiers only"
        ));
    }
    if spec.contains("://") || spec.contains('@') {
        return Err(format!(
            "{spec:?} is a URL or direct reference; egret installs from `workflow.python_index_url` only"
        ));
    }
    if spec.starts_with(['.', '/', '~']) {
        return Err(format!(
            "{spec:?} is a filesystem path; egret installs from `workflow.python_index_url` only"
        ));
    }
    Ok(())
}

/// `s` as one POSIX shell word: wrapped in single quotes, each embedded `'`
/// written `'\''`. Nothing inside single quotes is interpreted by `sh`.
pub fn posix_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The `pip install` line for `specs` against `index_url`, or `""` for an empty
/// list. `Err` names the offending `dependencies[i]`.
///
/// `"$WORKING_DIR/.pydeps"` is left to the shell on purpose (egret exports
/// `WORKING_DIR` on both runners); the index URL and every spec are quoted.
pub fn install_step(index_url: &str, specs: &[String]) -> Result<String, String> {
    if specs.is_empty() {
        return Ok(String::new());
    }
    if specs.len() > MAX_SPECS {
        return Err(format!(
            "dependencies has {} entries; at most {MAX_SPECS} are allowed",
            specs.len()
        ));
    }
    let mut words = Vec::with_capacity(specs.len());
    for (i, s) in specs.iter().enumerate() {
        check_spec(s).map_err(|why| format!("dependencies[{i}] {why}"))?;
        words.push(posix_quote(s));
    }
    Ok(format!(
        "pip install --index-url {} --target \"$WORKING_DIR/.pydeps\" -- {}",
        posix_quote(index_url),
        words.join(" ")
    ))
}
```

- [ ] **Step 4: Run — passes.** `cargo test -p egret-workflow --lib scripts::pydeps` → all PASS (the round-trip test runs real `/bin/sh`).

### 1b — config key

- [ ] **Step 5: Failing tests (egret-config).** In the `#[cfg(test)]` module of `crates/egret-config/src/lib.rs` (next to the `workflow.http` validation tests near :3324-3349; reuse the neighbouring helper that builds a valid `Config`):

```rust
#[test]
fn workflow_python_index_url_defaults_to_pypi() {
    assert_eq!(
        default_workflow().python_index_url,
        "https://pypi.org/simple"
    );
    assert_eq!(DEFAULT_PYTHON_INDEX_URL, "https://pypi.org/simple");
}

#[test]
fn workflow_python_index_url_must_be_a_plain_http_or_https_url() {
    for bad in [
        "",
        "pypi.org/simple",                    // no scheme
        "ftp://mirror/simple",                // wrong scheme
        "https://user:pw@mirror/simple",      // credentials would be logged
        "https://mirror/simple with space",
        "https://mirror/simple\n--extra",
        "-https://mirror",
    ] {
        let mut w = default_workflow();
        w.python_index_url = bad.to_string();
        let err = w.validate_python_index_url().expect_err(bad);
        assert!(err.contains("workflow.python_index_url"), "{bad}: {err}");
    }
    for ok in ["https://pypi.org/simple", "http://nexus.internal:8081/repository/pypi/simple"] {
        let mut w = default_workflow();
        w.python_index_url = ok.to_string();
        assert_eq!(w.validate_python_index_url(), Ok(()), "{ok}");
    }
}
```

- [ ] **Step 6: Run — fails.** `cargo test -p egret-config python_index_url` → FAIL (field/const/fn missing).

- [ ] **Step 7: Implement.** In `crates/egret-config/src/lib.rs`:
  - Add the const and field. Beside `pub http: WorkflowHttpConfig` (:1301) add:

```rust
    /// **The package index `pip install` uses for a `python.*` task's
    /// `dependencies:`** (package #17d). Always passed as `--index-url`, so an
    /// operator points it at an internal mirror to keep task egress
    /// controllable. Plain `http(s)://host[:port]/path`; no credentials (they
    /// would be echoed in the task log) and no whitespace. Not author-settable.
    /// The task's network must reach this index (on Kubernetes the task
    /// namespace's NetworkPolicy must allow it; egret neither opens nor
    /// enforces that). Default `https://pypi.org/simple`.
    /// `EGRET_WORKFLOW__PYTHON_INDEX_URL=https://nexus.internal/repository/pypi/simple`.
    #[serde(default = "default_python_index_url")]
    pub python_index_url: String,
```

  - Near `default_http_max_download_bytes` (:1399) add:

```rust
/// The public PyPI simple index -- see [`WorkflowConfig::python_index_url`].
pub const DEFAULT_PYTHON_INDEX_URL: &str = "https://pypi.org/simple";

fn default_python_index_url() -> String {
    DEFAULT_PYTHON_INDEX_URL.to_string()
}
```

  - In `default_workflow()` (:2058-2082) add `python_index_url: default_python_index_url(),` after `http: …`.
  - In `impl WorkflowConfig` (:1842) add:

```rust
    /// **The boot check on [`WorkflowConfig::python_index_url`]**: an `http` or
    /// `https` URL with a host, no userinfo (`user:pw@` would be echoed in the
    /// task log), no whitespace or control character, no leading `-`. The value
    /// is passed to `pip install --index-url` as one quoted word, so this is
    /// about a clear boot error, not shell safety.
    pub fn validate_python_index_url(&self) -> Result<(), String> {
        let url = &self.python_index_url;
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"));
        let host_part = rest.and_then(|r| r.split(['/', '?', '#']).next());
        let ok = host_part.is_some_and(|h| !h.is_empty() && !h.contains('@'))
            && !url.chars().any(|c| c.is_whitespace() || c.is_control());
        if ok {
            Ok(())
        } else {
            Err(format!(
                "workflow.python_index_url {url:?} must be an http:// or https:// URL with a host, \
                 no credentials and no spaces (EGRET_WORKFLOW__PYTHON_INDEX_URL)"
            ))
        }
    }
```

  - In `Config::validate`, directly after `self.workflow.http.validate()?;` (:2396) add `self.workflow.validate_python_index_url()?;`.
  - `.env.example`, after the `…HTTP__CONNECT_TIMEOUT_SECS` line (:57) add:

```text
# Package index `pip install` uses for a python task's `dependencies:` (always --index-url). Default https://pypi.org/simple.
# The task's network must reach it (on Kubernetes: the task namespace's NetworkPolicy).
# EGRET_WORKFLOW__PYTHON_INDEX_URL=https://pypi.org/simple
```

  - Apply Task 0 Step 6's list of other mirror sites for the key (e.g. a Helm `workflow:` block, if present).

- [ ] **Step 8: Run — passes.** `cargo test -p egret-config` → PASS (real `test result:` line).

### 1c — parse: `dependencies` implemented on python kinds

- [ ] **Step 9: Failing tests.** In `crates/egret-workflow/src/scripts/mod.rs` tests (same helper style as the neighbouring `parse(ty, &json!({...}))` tests):

```rust
    #[test]
    fn dependencies_is_implemented_on_the_python_types_only() {
        for k in [ScriptKind::PythonCommands, ScriptKind::PythonScript] {
            assert!(k.implemented_properties().contains(&"dependencies"));
            assert!(!k.refused_properties().contains(&"dependencies"));
        }
        for k in [ScriptKind::ShellCommands, ScriptKind::ShellScript] {
            assert!(!k.implemented_properties().contains(&"dependencies"));
        }
    }

    #[test]
    fn dependencies_parses_to_a_list_on_both_python_types() {
        let t = parse(
            PYTHON_SCRIPT,
            &json!({"script": "print(1)", "dependencies": ["requests", "pandas==2.0.0"]}),
        )
        .expect("ok");
        assert_eq!(t.dependencies, vec!["requests", "pandas==2.0.0"]);
        let t = parse(
            PYTHON_COMMANDS,
            &json!({"commands": ["python x.py"], "dependencies": ["requests"]}),
        )
        .expect("ok");
        assert_eq!(t.dependencies, vec!["requests"]);
    }

    #[test]
    fn dependencies_empty_list_and_null_mean_no_install() {
        let t = parse(PYTHON_SCRIPT, &json!({"script": "x", "dependencies": []})).expect("ok");
        assert!(t.dependencies.is_empty());
        let t = parse(PYTHON_SCRIPT, &json!({"script": "x", "dependencies": null})).expect("ok");
        assert!(t.dependencies.is_empty());
        let t = parse(PYTHON_SCRIPT, &json!({"script": "x"})).expect("ok");
        assert!(t.dependencies.is_empty());
    }

    #[test]
    fn dependencies_must_be_a_list_of_strings() {
        let errs = parse(PYTHON_SCRIPT, &json!({"script": "x", "dependencies": "requests"}))
            .expect_err("a bare string is not a list");
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, CODE_INVALID);
        assert_eq!(errs[0].path, "dependencies");
    }

    #[test]
    fn dependencies_on_a_shell_type_is_unknown() {
        let errs = parse(SHELL_COMMANDS, &json!({"commands": ["x"], "dependencies": ["a"]}))
            .expect_err("shell has no dependencies");
        assert_eq!(errs[0].code, CODE_UNKNOWN);
    }
```

  (Task 0 Step 7 confirms the `parse` helper name/signature, `CODE_INVALID`, `CODE_UNKNOWN`; adjust only to match them.)

- [ ] **Step 10: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → the five FAIL (`dependencies` is still refused; `ScriptTask.dependencies` missing).

- [ ] **Step 11: Implement.** In `scripts/mod.rs`:
  - Add, next to `PYTHON_REFUSED`:

```rust
/// Implemented on the two `python.*` types only (package #17d).
const PYTHON_IMPLEMENTED: &[&str] = &["dependencies"];
```

  - Remove `"dependencies"` from `PYTHON_REFUSED` (leaves six). Update its doc: "Refused on the two `python.*` types only; `dependencies` left in #17d."
  - `implemented_properties` (:146):

```rust
    pub fn implemented_properties(self) -> Vec<&'static str> {
        let mut v = COMMON_IMPLEMENTED.to_vec();
        v.push(self.body_property());
        if self.is_python() {
            v.extend_from_slice(PYTHON_IMPLEMENTED);
        }
        v.sort_unstable();
        v
    }
```

  - `ScriptTask` (:343): add `/// `dependencies` (python types; package #17d): pip requirement specs, unrendered. Empty: no install step.` `pub dependencies: Vec<String>,` and `dependencies: Vec::new(),` in the literal built in `parse`, and in every other `ScriptTask { … }` literal Task 0 Step 7 found.
  - Match arm in `parse` (beside `"outputFiles"`): `"dependencies" => out.dependencies = string_list(value, key, &mut errs),`
  - In `keys::lift_of` (`spec/keys.rs:148-165`) remove `"dependencies"` from the `|` pattern (it is honoured; the other six stay `Package(17)` until Task 2).
  - Update the two now-stale refusal tests that list `dependencies`: none in `scripts/mod.rs` (the `pythonVersion` case at :1186 is untouched until Task 2); confirm by `grep -n dependencies` in the files.
  - `tests/scripts_gate.rs`, **forced by the refused→implemented move (fixture NOT edited):**
    - Partition test (:99-103): after the existing `for moved in [...]` loop add (the loop applies to all four types; `dependencies` exists on the python types only):

```rust
        if matches!(kind, ScriptKind::PythonCommands | ScriptKind::PythonScript) {
            // Package #17d moved `dependencies` from refused to implemented on
            // the python types; the fixture records W5a's partition.
            implemented_now.insert("dependencies".to_string());
            assert!(refused_now.remove("dependencies"), "{fqcn}: W5a refused dependencies");
        }
```

    - `every_refused_property_is_refused_by_name` (:139-170): add `|| prop == "dependencies"` to a new skip guard (`// honoured since package #17d (python types)`), and change `assert_eq!(checked, 30, …)` to `28` (two python types × `dependencies`). Update the count comment ("…, `runner`, `targetOS` and `dependencies` (28 in all)"). **Recompute against the real count** after the lift if #17e's lines differ on BASE (Task 0): `checked` = W5a's 11+11+18+18 minus every skipped property per type.

- [ ] **Step 12: Run — passes.** `cargo test -p egret-workflow --lib scripts:: keys::` → PASS (not `spec::schema`).

### 1d — handler: build the step, `PYTHONPATH`, runtime field

- [ ] **Step 13: Failing tests.** In `worker/handlers/script.rs` tests, reuse `Spy`, `script(type, spy, feature, images)`, `input(type, json)`, `spy.only()` (see `python_script_is_written_to_a_file_and_run_by_python` :1275). First make the helper constructors carry the new field (so the file compiles): in each `ScriptRuntime { … }` literal (:919, :1068, :1347, :1800, :1870, :2264, :3038) add `python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),` (and `runtime.rs:970` in Step 15). Then add:

```rust
    const STEP: &str = "pip install --index-url 'https://pypi.org/simple' \
                        --target \"$WORKING_DIR/.pydeps\" -- ";

    /// `python.Script` + `dependencies`: ONE install line, first of the
    /// author's before-commands, bracketed and under `set -e`; `PYTHONPATH`
    /// names the target; the script still runs as `python main.py`.
    #[tokio::test]
    async fn python_script_dependencies_prepend_a_pip_install_step() {
        let spy = Spy::ok(CommandsResult::default());
        let h = script(scripts::PYTHON_SCRIPT, spy.clone(), true, &["python:*"]);
        let out = h
            .run(&input(
                scripts::PYTHON_SCRIPT,
                serde_json::json!({
                    "script": "import requests",
                    "dependencies": ["requests", "pandas==2.0.0"],
                    "beforeCommands": ["echo mine"],
                }),
            ))
            .await
            .expect("no worker error");
        assert_eq!(out.state, RunState::Success, "{:?}", out.message);
        let cmds = spy.only();
        let install = format!("{STEP}'requests' 'pandas==2.0.0'");
        let pos = |needle: &str| cmds.before_commands.iter().position(|l| l == needle);
        assert!(pos(&install).is_some(), "{:?}", cmds.before_commands);
        assert!(
            pos(&install) < pos("echo mine"),
            "the install runs before the author's own beforeCommands: {:?}",
            cmds.before_commands
        );
        assert_eq!(cmds.commands, vec!["python main.py"]);
        assert_eq!(
            cmds.env.get("PYTHONPATH").map(String::as_str),
            Some("/egret/working-dir/.pydeps")
        );
        assert!(cmds.argv().last().unwrap().contains("set -e\n"), "fail-fast covers the install");
    }

    /// `python.Commands` gets the same step; its commands are untouched.
    #[tokio::test]
    async fn python_commands_dependencies_prepend_the_same_step() {
        let spy = Spy::ok(CommandsResult::default());
        let h = script(scripts::PYTHON_COMMANDS, spy.clone(), true, &["python:*"]);
        let out = h
            .run(&input(
                scripts::PYTHON_COMMANDS,
                serde_json::json!({
                    "commands": ["python a.py", "python b.py"],
                    "dependencies": ["requests"],
                }),
            ))
            .await
            .expect("no worker error");
        assert_eq!(out.state, RunState::Success, "{:?}", out.message);
        let cmds = spy.only();
        assert_eq!(cmds.before_commands.iter().filter(|l| l.starts_with("pip install ")).count(), 1);
        assert!(cmds.before_commands.contains(&format!("{STEP}'requests'")));
        assert_eq!(cmds.commands, vec!["python a.py", "python b.py"]);
    }

    /// The configured index is what `--index-url` carries.
    #[tokio::test]
    async fn the_install_step_uses_the_configured_index() {
        let spy = Spy::ok(CommandsResult::default());
        let kind = scripts::kind_of(scripts::PYTHON_SCRIPT).unwrap();
        let h = Script::new(
            kind,
            Arc::new(ScriptRuntime {
                runner_kind: RunnerKind::Docker,
                runner: spy.clone(),
                plugin_configurations: allow(RunnerKind::Docker, &["python:*"]),
                features: Arc::new(FixedFeatureState(true)),
                files: None,
                pool: None,
                python_index_url: "https://nexus.internal/repository/pypi/simple".to_string(),
            }),
        );
        h.run(&input(
            scripts::PYTHON_SCRIPT,
            serde_json::json!({"script": "x", "dependencies": ["requests"]}),
        ))
        .await
        .expect("no worker error");
        assert!(spy.only().before_commands.iter().any(|l| l.starts_with(
            "pip install --index-url 'https://nexus.internal/repository/pypi/simple' "
        )));
    }

    /// Absent, `null` and `[]` install nothing and leave the environment as
    /// it was (no `PYTHONPATH`, no bracketed empty before-block).
    #[tokio::test]
    async fn no_dependencies_means_no_install_step_and_no_pythonpath() {
        for deps in [None, Some(serde_json::Value::Null), Some(serde_json::json!([]))] {
            let spy = Spy::ok(CommandsResult::default());
            let h = script(scripts::PYTHON_SCRIPT, spy.clone(), true, &["python:*"]);
            let mut spec = serde_json::json!({"script": "print(1)"});
            if let Some(d) = deps {
                spec["dependencies"] = d;
            }
            h.run(&input(scripts::PYTHON_SCRIPT, spec)).await.expect("no worker error");
            let cmds = spy.only();
            assert!(cmds.before_commands.iter().all(|l| !l.starts_with("pip ")), "{:?}", cmds.before_commands);
            assert!(!cmds.env.contains_key("PYTHONPATH"));
            assert_eq!(cmds.argv(), vec!["/bin/sh", "-c", "set -e\npython main.py"]);
        }
    }

    /// ARG-SAFETY: a spec that is an option, a URL, a path or carries a
    /// newline fails the task before any runner is called, naming the entry;
    /// a spec full of shell metacharacters stays inside its own quoted word.
    #[tokio::test]
    async fn dependencies_are_argument_safe() {
        for bad in ["--index-url=http://evil/simple", "-r reqs.txt", "pkg @ https://evil/x", "./pkg", "a\nrm -rf /"] {
            let spy = Spy::ok(CommandsResult::default());
            let h = script(scripts::PYTHON_SCRIPT, spy.clone(), true, &["python:*"]);
            let out = h
                .run(&input(
                    scripts::PYTHON_SCRIPT,
                    serde_json::json!({"script": "x", "dependencies": [bad]}),
                ))
                .await
                .expect("no worker error");
            assert_eq!(out.state, RunState::Failed, "{bad:?}");
            assert!(out.message.as_deref().unwrap_or_default().contains("dependencies[0]"), "{bad:?}: {:?}", out.message);
            assert!(spy.calls().is_empty(), "no runner call for {bad:?}");
        }
        let spy = Spy::ok(CommandsResult::default());
        let h = script(scripts::PYTHON_SCRIPT, spy.clone(), true, &["python:*"]);
        h.run(&input(
            scripts::PYTHON_SCRIPT,
            serde_json::json!({"script": "x", "dependencies": ["a; touch /tmp/pwned", "it's $(id)"]}),
        ))
        .await
        .expect("no worker error");
        let line = spy
            .only()
            .before_commands
            .into_iter()
            .find(|l| l.starts_with("pip install "))
            .expect("install step");
        assert!(line.ends_with(" -- 'a; touch /tmp/pwned' 'it'\\''s $(id)'"), "{line}");
    }

    /// An author `PYTHONPATH` is kept, behind the install target.
    #[tokio::test]
    async fn an_author_pythonpath_is_joined_not_replaced() {
        let spy = Spy::ok(CommandsResult::default());
        let h = script(scripts::PYTHON_SCRIPT, spy.clone(), true, &["python:*"]);
        h.run(&input(
            scripts::PYTHON_SCRIPT,
            serde_json::json!({
                "script": "x",
                "dependencies": ["requests"],
                "env": {"PYTHONPATH": "/opt/lib"},
            }),
        ))
        .await
        .expect("no worker error");
        assert_eq!(
            spy.only().env.get("PYTHONPATH").map(String::as_str),
            Some("/egret/working-dir/.pydeps:/opt/lib")
        );
    }

    /// The install step is a python-only thing: a shell task never gets one.
    #[tokio::test]
    async fn a_shell_task_never_gets_an_install_step() {
        let spy = Spy::ok(CommandsResult::default());
        let h = script(scripts::SHELL_COMMANDS, spy.clone(), true, &["ubuntu:*"]);
        h.run(&input(scripts::SHELL_COMMANDS, serde_json::json!({"commands": ["true"]})))
            .await
            .expect("no worker error");
        assert!(spy.only().before_commands.iter().all(|l| !l.starts_with("pip ")));
    }
```

  (Adjust helper names only to the real ones Task 0/this file uses — `Spy::calls()` is whatever accessor lists runner invocations, e.g. the `specs` mutex at :1062; `allow`, `FixedFeatureState`, `input`, `script` are the file's own helpers. A `{{ }}`-rendered dependency is covered by the existing render path; add one case `"dependencies": ["requests=={{ inputs.v }}"]` only if the file's `input` helper binds render inputs cheaply.)

- [ ] **Step 14: Run — fails.** `cargo test -p egret-workflow --lib worker::handlers::script` → compile error (`python_index_url` field missing), then the new tests FAIL.

- [ ] **Step 15: Implement.**
  - `ScriptRuntime` (`script.rs:196`): add

```rust
    /// `workflow.python_index_url` (package #17d): the `--index-url` of the
    /// `pip install` a `python.*` task's `dependencies:` become.
    pub python_index_url: String,
```

  - `runtime.rs:970` `register_runner_tasks`: add `python_index_url: cfg.python_index_url.clone(),` to the `ScriptRuntime { … }` literal.
  - `render` (`script.rs`), right after `let before = render_all(type_id, "beforeCommands", &p.before_commands, &cx)?;` (:270) change `before` to `mut before` and add:

```rust
        // Package #17d: `dependencies` become one pip install step ahead of the
        // author's own beforeCommands. Rendered like every other string, then
        // judged: a bad spec is this task's failure, before the gate and any
        // runner. Python types only (`parse` refuses it elsewhere).
        let dependencies = render_all(type_id, "dependencies", &p.dependencies, &cx)?;
        let install = crate::scripts::pydeps::install_step(&self.rt.python_index_url, &dependencies)
            .map_err(|why| format!("{type_id}: {why}"))?;
        if !install.is_empty() {
            before.insert(0, install);
        }
```

  - Further down, where `env` is built for python (:317-327), seed `PYTHONPATH` when there are dependencies:

```rust
        let mut env: BTreeMap<String, String> = if python { /* unchanged */ } else { BTreeMap::new() };
        if python && !dependencies.is_empty() {
            env.insert("PYTHONPATH".to_string(), crate::scripts::pydeps::pydeps_dir());
        }
```

  - `run` (:711-718): the author env is merged after render and would replace `PYTHONPATH`; join instead:

```rust
            Ok((plain, secret_env, masks)) => {
                // Package #17d: an author PYTHONPATH goes BEHIND the install
                // target rather than replacing it.
                let installed = cmds.env.get("PYTHONPATH").cloned();
                let author_pythonpath = plain.get("PYTHONPATH").cloned();
                cmds.env.extend(plain);
                if let (Some(ours), Some(theirs)) = (installed, author_pythonpath) {
                    cmds.env.insert("PYTHONPATH".to_string(), format!("{ours}:{theirs}"));
                }
```

    (keep the existing secret-wins loop and `cmds.secret_masks = masks;` below it unchanged.)
  - `worker/handlers/python.rs` module doc (:84-90): replace the bullet "**The dependency resolver.** …" with: "**Kestra's `uv` resolver.** Plugin 1.9.8's `PythonEnvironmentManager` installs `uv` (it holds a `uvInstallerVersion` and a `uvInstallerSha256`) and builds a virtualenv per run; egret does not download a binary into a task (roadmap §3.1). Package #17d honours `dependencies:` with pip only: one `pip install --index-url <workflow.python_index_url> --target $WORKING_DIR/.pydeps -- <specs>` ahead of `beforeCommands`, with `PYTHONPATH` naming the target (`scripts::pydeps`). `uv`, `pythonVersion` and the dependency cache stay refused (§3.1/§3.2)." Also update the `PYTHONPATH` clause in the "What it corresponds to" list ("…which egret sets only when `dependencies` installs into `$WORKING_DIR/.pydeps`").

- [ ] **Step 16: Run — passes.** `cargo test -p egret-workflow --lib worker::handlers::script scripts:: keys::` → PASS. If an existing test asserts an exact `before_commands`/env for a Python task with no dependencies, it must still pass unchanged (that is `no_dependencies_means_no_install_step_and_no_pythonpath`'s point).

- [ ] **Step 17: Scoped + fmt + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo test -p egret-config
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/pydeps.rs crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/src/spec/keys.rs crates/egret-workflow/src/worker/handlers/script.rs crates/egret-workflow/src/worker/handlers/python.rs crates/egret-workflow/src/runtime.rs crates/egret-workflow/tests/scripts_gate.rs crates/egret-config/src/lib.rs .env.example
git commit -m "feat(workflow): honour python dependencies via pip install (workflow.python_index_url)"
```

(Add any extra config-mirror file Task 0 Step 6 listed. Include `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>` in the message.)

---

## Task 2: Kept-design refusals — §3.1 supply-chain / §3.2 model

**Files:**
- Modify: `crates/egret-workflow/src/spec/keys.rs`, `crates/egret-workflow/src/scripts/mod.rs`, `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`, `docs/vi/plans/2026-10-18-workflow-kestra-parity-roadmap.md`
- Test: `spec/keys.rs`, `scripts/mod.rs` (`#[cfg(test)]`), `tests/scripts_gate.rs` (message-contract case, only if it asserts the `#17` wording — Task 0 Step 8 decides)

**Interfaces:**
- Produces: `Lift::Security(&'static str)` (renders `"{why} (roadmap §3.1)"`); the six Python keys carry kept-design wording instead of `roadmap package #17`.

Messages (the refusal reads `… is not implemented by egret ({short}); remove it`, `short()` appends the roadmap section):

| Property | Lift | `why` |
|---|---|---|
| `uvAutoInstallEnabled`, `uvInstallerVersion`, `uvInstallerSha256` | `Security` (§3.1) | `egret does not download a package-manager binary into a task; use \`dependencies\` (pip) instead` |
| `packageManager` | `KeptDesign` (§3.2) | `egret installs \`dependencies\` with pip only; \`uv\` is not available` |
| `pythonVersion` | `KeptDesign` (§3.2) | `egret pins Python via the task image (\`containerImage\`); selecting a version needs uv, which egret does not run` |
| `dependencyCacheEnabled` | `KeptDesign` (§3.2) | `egret runs one container per attempt; there is no persistent dependency cache to enable` |

- [ ] **Step 1: Failing tests.** In `scripts/mod.rs` tests, add (and update the `a_refused_script_property_names_the_package_that_lifts_it` cases, :1173-1200: change `(PYTHON_SCRIPT, "pythonVersion", "roadmap package #17")` so its expected text is the new §3.2 `Lift` short — the test derives `lift` text from `lift_of(...).short()`, so only the literal expectation string changes):

```rust
    #[test]
    fn the_uv_binary_properties_are_refused_as_a_supply_chain_decision() {
        for ty in [PYTHON_COMMANDS, PYTHON_SCRIPT] {
            let body = if ty == PYTHON_SCRIPT { "script" } else { "commands" };
            let body_val = if ty == PYTHON_SCRIPT { json!("x") } else { json!(["x"]) };
            for key in ["uvAutoInstallEnabled", "uvInstallerVersion", "uvInstallerSha256"] {
                let errs = parse(ty, &json!({ body: body_val.clone(), key: "x" })).expect_err(key);
                assert_eq!(errs.len(), 1, "{ty}.{key}");
                assert_eq!(errs[0].code, CODE_NOT_IMPLEMENTED);
                assert_eq!(errs[0].path, key);
                let m = &errs[0].message;
                assert!(m.contains("does not download a package-manager binary"), "{m}");
                assert!(m.contains("use `dependencies` (pip)"), "{m}");
                assert!(m.contains("roadmap \u{a7}3.1"), "{m}");
                assert!(!m.contains("roadmap package #17"), "{m}");
            }
        }
    }

    #[test]
    fn the_execution_model_properties_are_refused_as_kept_design() {
        let cases = [
            ("packageManager", "installs `dependencies` with pip only"),
            ("pythonVersion", "pins Python via the task image"),
            ("dependencyCacheEnabled", "one container per attempt"),
        ];
        for ty in [PYTHON_COMMANDS, PYTHON_SCRIPT] {
            let body = if ty == PYTHON_SCRIPT { "script" } else { "commands" };
            let body_val = if ty == PYTHON_SCRIPT { json!("x") } else { json!(["x"]) };
            for (key, needle) in cases {
                let errs = parse(ty, &json!({ body: body_val.clone(), key: "x" })).expect_err(key);
                assert_eq!(errs.len(), 1, "{ty}.{key}");
                assert_eq!(errs[0].code, CODE_NOT_IMPLEMENTED);
                let m = &errs[0].message;
                assert!(m.contains(needle), "{ty}.{key}: {m}");
                assert!(m.contains("roadmap \u{a7}3.2"), "{m}");
                assert!(!m.contains("roadmap package #17"), "{m}");
            }
        }
    }

    #[test]
    fn exactly_six_python_properties_are_still_refused() {
        for k in [ScriptKind::PythonCommands, ScriptKind::PythonScript] {
            let r = k.refused_properties();
            for key in [
                "dependencyCacheEnabled", "packageManager", "pythonVersion",
                "uvAutoInstallEnabled", "uvInstallerSha256", "uvInstallerVersion",
            ] {
                assert!(r.contains(&key), "{key}");
            }
            assert!(!r.contains(&"dependencies"));
        }
    }
```

  In `spec/keys.rs` tests, replace the `pythonVersion` → `Package(17)` assertion (:1328) and add:

```rust
        assert!(matches!(lift_of(Site::Task(py), "uvAutoInstallEnabled"), Some(Lift::Security(_))));
        assert!(matches!(lift_of(Site::Task(py), "uvInstallerVersion"), Some(Lift::Security(_))));
        assert!(matches!(lift_of(Site::Task(py), "uvInstallerSha256"), Some(Lift::Security(_))));
        for k in ["packageManager", "pythonVersion", "dependencyCacheEnabled"] {
            assert!(matches!(lift_of(Site::Task(py), k), Some(Lift::KeptDesign(_))), "{k}");
        }
        assert_eq!(lift_of(Site::Task(py), "dependencies"), None); // honoured since #17d
        assert_eq!(lift_of(Site::Task(sh), "pythonVersion"), None); // not a shell property (kept)
        assert!(Lift::Security("x").short().ends_with("(roadmap \u{a7}3.1)"));
        assert!(Lift::Security("x").sentence().ends_with("(roadmap \u{a7}3.1)"));
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts:: keys::` → compile error (`Lift::Security` missing), then FAILs on wording.

- [ ] **Step 3: Implement.**
  - `spec/keys.rs`: add to `enum Lift` (:59-):

```rust
    /// A security divergence kept on purpose (roadmap section 3.1); the text says what replaces the key.
    Security(&'static str),
```

    and in `short` and `sentence`: `Lift::Security(why) => format!("{why} (roadmap \u{a7}3.1)"),`. Add the arm to **every** other `match` over `Lift` that Task 0 Step 7 listed (exhaustiveness).
  - Replace the script-only arm (:148-165) with three arms (guarded to the python kinds exactly as today):

```rust
                    "uvAutoInstallEnabled" | "uvInstallerVersion" | "uvInstallerSha256"
                        if is_python_kind(t) =>
                    {
                        return Some(Lift::Security(UV_BINARY_REASON));
                    }
                    "packageManager" if is_python_kind(t) => {
                        return Some(Lift::KeptDesign(PIP_ONLY_REASON));
                    }
                    "pythonVersion" if is_python_kind(t) => {
                        return Some(Lift::KeptDesign(PYTHON_VERSION_REASON));
                    }
                    "dependencyCacheEnabled" if is_python_kind(t) => {
                        return Some(Lift::KeptDesign(DEPENDENCY_CACHE_REASON));
                    }
```

    with a small `fn is_python_kind(t: &str) -> bool { matches!(crate::scripts::kind_of(t), Some(crate::scripts::ScriptKind::PythonCommands | crate::scripts::ScriptKind::PythonScript)) }` and the four `const …_REASON: &str` next to `DRAFT_REASON`/`DELETED_REASON`, holding exactly the `why` strings from the table above. (If the surrounding code returns `Some(Lift::…)` differently from `return`, mirror its existing style; the structure — guard on python kinds — is what matters.)
  - Confirm there is no remaining `Package(17)` produced for a Python key (`grep -n 'Package(17)' crates/egret-workflow/src/spec/keys.rs`).

- [ ] **Step 4: Roadmap §3 (EN).** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`:
  - §3.1 (after the **Runners** bullet, :198) add:

```markdown
- **Python `uv` binary download (#17d):** `uvAutoInstallEnabled`, `uvInstallerVersion` and `uvInstallerSha256` stay refused. They make a task download and run a package-manager installer binary, which is a supply-chain decision egret does not take inside a task. `dependencies:` is honoured with pip only (`pip install --index-url <workflow.python_index_url> --target $WORKING_DIR/.pydeps`), so egress is one operator-controlled index; direct references, URLs and paths in a spec are refused because they would bypass it.
```

  - §3.2 (after the **Publish freezing references** bullet, :215) add:

```markdown
- **Python `packageManager`, `pythonVersion`, `dependencyCacheEnabled` (#17d).** `packageManager` (PIP|UV) and `pythonVersion` select the `uv` toolchain egret does not run: dependencies are installed with pip only and Python is pinned by the task image (`containerImage`). `dependencyCacheEnabled` has nothing to key: egret runs one container or pod per attempt, so there is no persistent cache location. No Kestra behaviour is lost that pip + the image do not already give.
```

  - Row #17 (:90) and the sentences at :456 and :666: append "(#17d: `dependencies` honoured with pip, 2026-12-01; the uv/`packageManager`/`pythonVersion`/cache properties are kept refused, §3.1/§3.2)". Keep the edit to those cells.

- [ ] **Step 5: Roadmap §3 (VI).** Mirror the same three additions in `docs/vi/plans/2026-10-18-workflow-kestra-parity-roadmap.md` under `### 3.1 Khác biệt vì bảo mật (giữ lại)` (:192) and `### 3.2 Thiết kế riêng của egret được giữ…` (:208), in Vietnamese, same structure and identifiers (code/identifiers stay English; project docs bilingual convention).

- [ ] **Step 6: Run — passes.** `cargo test -p egret-workflow --lib scripts:: keys::` → PASS (not `spec::schema`).

- [ ] **Step 7: Scoped + fmt + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
git add crates/egret-workflow/src/spec/keys.rs crates/egret-workflow/src/scripts/mod.rs docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md docs/vi/plans/2026-10-18-workflow-kestra-parity-roadmap.md
git commit -m "feat(workflow): refuse python uv/packageManager/pythonVersion/cache as kept design (§3.1/§3.2)"
```

(If `scripts_gate`/`publish` go red on an old `#17` Python message assertion, fix that test in this commit and add its path to `git add` — the reason Task 0 Step 8 names every hit.)

---

## Task 3: Census reconcile

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/property-treatment.json`, `crates/egret-workflow/src/spec/schema/README.md`, and `crates/egret-workflow/src/spec/schema/measure.rs` (only if it names `dependencies` or the Python resolver properties)

- [ ] **Step 1: Regenerate the census golden.** Run the regeneration command Task 0 Step 9 recorded (the bless/update path). `dependencies` moves refused→honoured on the two rows `io.kestra.plugin.scripts.python.Commands` and `io.kestra.plugin.scripts.python.Script`; the six kept properties stay refused (the refusal text is not part of the census).
- [ ] **Step 2: Update any `measure.rs` note** that lists the Python resolver properties as refused (`grep -n 'dependencies\|pythonVersion\|uvInstaller' crates/egret-workflow/src/spec/schema/measure.rs`).
- [ ] **Step 3: Recount the README.** Update `spec/schema/README.md`'s Result line and the two python per-row lines (:276-277: remove `dependencies` from the refused column, +1 to honoured on each) **from the regenerated JSON** — recount, do not hand-adjust (the #13/#14a/#16 lesson). Verify honoured+warned+ignored+refused = total per row and overall (23 per python row); confirm exactly **2** cells moved refused→honoured against the BASE-after-#17e baseline.
- [ ] **Step 4: Run the census goldens.**

```bash
cargo test -p egret-workflow --lib spec::schema
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow measure
```

Expected: PASS (the regenerated JSON matches `measure.rs`'s computed treatment).

- [ ] **Step 5: Full gates (a census move can break integration gates — #16 lesson).**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-config
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
```

Read each real `test result:` line.

- [ ] **Step 6: Commit.**

```bash
git add crates/egret-workflow/src/spec/schema/property-treatment.json crates/egret-workflow/src/spec/schema/README.md crates/egret-workflow/src/spec/schema/measure.rs
git commit -m "chore(workflow): census — python dependencies refused to honoured (#17d)"
```

(Drop `measure.rs` from `git add` if Step 2 changed nothing.)

---

## Self-Review

**Spec coverage:** §2.1 jar re-measure (`dependencies` shape, pip faithful) → Task 0 Steps 1-4 (with the jar-unavailable fallback stated); §2.2 seam + `--target`/`PYTHONPATH` for both types → Task 0 Steps 3, 5 and Task 1d tests (`python_script_…`, `python_commands_…`); §3.1 install step, argv-safe specs → Task 1a (`pydeps.rs`: validation + quoting + real-`sh` round trip) and 1d `dependencies_are_argument_safe`; §3.2 `workflow.python_index_url` default PyPI, `--index-url` always → Task 1b (config, validation, `.env.example`) and 1d `the_install_step_uses_the_configured_index`; §3.3 kept refusals reworded (§3.1 supply-chain ×3, §3.2 model ×3) + roadmap §3 → Task 2 (tests per class, EN + VI roadmap); §3.4 census +2/−2 recounted from the file → Task 3; §6 outline T0-T3 → Tasks 0-3; empty/`null` list → 1c + 1d `no_dependencies_…`; `grep tests/` for the old `#17` Python messages + `--test scripts_gate --test publish` → Global Constraints, Task 0 Step 8, every scoped run. No gaps.

**Placeholder scan:** no TBD/TODO. Code steps carry real code. The two places that say "adjust to the file's real helper name" (`Spy` accessor, the `lift_of` return style) are bound to Task 0 Step 7/the file itself and name the exact thing to confirm; the regeneration command is a real recorded command (Task 0 Step 9), not a placeholder.

**Type consistency:** `ScriptTask.dependencies: Vec<String>` (1c) ← read as `p.dependencies` in `render` (1d); `pydeps::{check_spec, posix_quote, pydeps_dir, install_step, MAX_SPECS, MAX_SPEC_LEN}` defined in 1a, used in 1d (`install_step`, `pydeps_dir`); `ScriptRuntime.python_index_url: String` added in 1d Step 15 and in every literal (script.rs ×7 tests, `runtime.rs:970`); `egret_config::DEFAULT_PYTHON_INDEX_URL` / `WorkflowConfig::python_index_url` / `validate_python_index_url` defined in 1b, used in 1d; `Lift::Security(&'static str)` defined and matched in Task 2; the install-line string in 1a's `the_install_step_has_the_documented_shape` equals 1d's `STEP` constant (`--index-url 'https://pypi.org/simple' --target "$WORKING_DIR/.pydeps" -- `); `PYTHONPATH` value `/egret/working-dir/.pydeps` = `pydeps_dir()` = `WORKING_DIR` (`/egret/working-dir`) + `/.pydeps`. Task 1's scripts_gate count (`30 → 28`) is stated relative to BASE and flagged to recompute against Task 0's real BASE.

**Known limits stated in the plan (not hidden):** `--target` does not put console scripts on `PATH`; `failFast: false` lets a failed install fall through to the commands (the failure is in the DEBUG-bracketed log); a secret-env `PYTHONPATH` shadows the install target (secret wins, existing rule); the `workflow.python_index_url` egress is the operator's NetworkPolicy concern, not enforced here; `packageManager: PIP` is refused too (spec decision: egret is pip-only, the property is not needed).
