# Workflow `outputFiles` advanced globbing — package #17c design

**Status:** approved 2026-12-01. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#17** ("runners / languages"), **sub-package
#17c** — the first slice (user-approved decomposition 2026-12-01: 17a Docker runner props, 17b
Kubernetes runner props, **17c outputFiles globbing (this)**, 17d Python language resolver, 17e
deprecated `runner`/`targetOS`; the PROCESS runner stays refused as a §3 security difference).
**Base:** branches off fresh `main`. The PR targets `main`. (At design time main is `097da0012`;
rebase onto whatever `main` is when implementation starts — the FE-flake fix #930 and SLA #16 land
first.)

## 1. Goal

Honour three `outputFiles` glob features egret refuses today with `(roadmap package #17)`:

- `**` — a recursive wildcard that crosses directory boundaries.
- `[...]` — a character class (ranges `[a-z]`, negation `[!...]`).
- a wildcard in a **directory** segment (`logs/*/out.txt`), not only the file name.

`{a,b}` brace alternation (also part of Java glob, today treated **literally** by egret — a silent
divergence) is **refused by name** here, citing roadmap **#20**, so it is no longer a silent drop.

egret already honours `*` and `?` **within the final segment** of an `outputFiles` entry. This
package deepens that one already-honoured property to full single-pattern Java-glob parity (minus
`{...}`), applied **tree-wide** with working-directory-relative keys. It touches no other runner or
language feature.

## 2. Measurement (Kestra `96893b589`)

### 2.1 Kestra matches `outputFiles` with Java `PathMatcher("glob:")`, tree-wide

- `FilesService.outputFiles(RunContext, List<String> outputs)`
  (`core/src/main/java/io/kestra/core/runners/FilesService.java:74`):
  ```java
  List<String> renderedOutputs = outputs != null ? runContext.render(outputs) : null;
  List<Path> allFilesMatching = runContext.workingDir().findAllFilesMatching(renderedOutputs);
  // key = workingDir.relativize(path).toString(); value = storage.putFile(path, uniqueName)
  ```
  So every file under the working directory is tested against the patterns and the **relative
  path** (possibly nested, e.g. `sub/c.csv`) is the outputs-map key.
- `PathMatcherPredicate` (`core/.../utils/PathMatcherPredicate.java`) builds the matchers with
  `FileSystems.getDefault().getPathMatcher("glob:" + pattern)` (`SYNTAX_GLOB = "glob:"`).
- **Java `glob:` syntax** (the parity target): `*` (any run, does **not** cross `/`), `?` (one char,
  not `/`), `**` (crosses `/`), `[...]` (classes with ranges and leading-`!` negation; `^` is a
  literal inside the class in Java glob), `{a,b,c}` (alternation), `\` (escape). `17c` implements
  all **except** `{...}` (refused by name).

### 2.2 egret's current treatment

- Declared outputs are classified by `is_pattern` (a `*` or `?` anywhere)
  (`crates/egret-workflow/src/worker/commands.rs` ~3237) and screened by `output_problem`
  (~3242–3300). `output_problem` **refuses**:
  - `rel.contains('[') || rel.contains("**")` → `"`**` and `[...]` in `outputFiles` are not
    implemented by egret (roadmap package #17); `*` and `?` in the file name are"` (commands.rs:3258,
    mirrored ~4972).
  - `is_pattern(dir)` (a wildcard in a directory segment) → `"a wildcard in a directory of
    `outputFiles` is not implemented by egret (roadmap package #17); only the file name may be a
    pattern"` (commands.rs:3272, mirrored ~4977).
  - `{` / `}` are **not** screened — a `{a,b}.csv` entry is treated as a literal name (silent).
- The matcher is `glob_match` / `glob_match_within(pattern, text, &mut budget)`
  (`crates/egret-workflow/src/scripts/gate.rs:269`, `:285`): supports `*` and `?`, neither crossing
  `/`; **no `**`, no `[...]`** (reference test at gate.rs:390, `glob_basics` at :409 asserts
  `!glob_match("reg.io/**", …)`). **This same `glob_match` is the image-gate matcher** (gate.rs:146)
  — it must keep its current semantics; 17c must not add path-glob features to it.
- Collection is **per-named-directory**: patterns resolve against the entries listed directly inside
  each directory a pattern names (`listed[dir]`, `""` = working dir). The listing source is
  `docker diff` (Docker runner) / `ls -A1p <dir>` (Kubernetes runner).
- Save-time screening: `scripts::parse` → `outputFiles` branch (`crates/egret-workflow/src/scripts/
  mod.rs:575`) calls `output_list_problem(..)` (list caps) then `output_problem(rel)` per entry
  (mod.rs:583, :599). The run path re-screens for a draft. Both must stay symmetric.
- **Census:** `property-treatment.json` marks `outputFiles` **honoured** for all four script types
  already (built by `spec/schema/measure.rs`). 17c changes no treatment, so **no golden moves**.
- **Oracle:** 0 of 351 corpus flows declare a script/container task
  (`worker/handlers/container.rs:19-26`), so the execution ratchet gives no coverage; 17c is proven
  by unit tests + the live Docker/Kubernetes suites.

### 2.3 egret infrastructure this reuses (verified `path:line`)

- DoS caps, all in `worker/commands.rs:147-193`, **all kept**: `MAX_LISTING_BYTES` (1 MiB),
  `MAX_DIFF_BYTES` (64 MiB) / `DIFF_TIMEOUT` (60 s) for `docker diff`, `MAX_OUTPUT_NAMES` (1000),
  `MAX_OUTPUT_DIR_ENTRIES` (10 000), `MAX_OUTPUT_PATTERNS` (64), `MAX_PATTERN_BYTES` (255),
  `GLOB_STEP_BUDGET` (200 M steps, exhaustion → task fails by name).
- `relative_problem` / `staged_name_problem` (commands.rs:3180, :3205) — the name-safety rules
  (empty, absolute, control char, `..`, directory spellings). Reused unchanged for the probe.
- `output_list_problem` (commands.rs ~3300) — `MAX_OUTPUT_NAMES` + `MAX_OUTPUT_PATTERNS`. Kept.
- The roadmap-package test `the refusals name their roadmap package` (`scripts/mod.rs:997-1012`) —
  must gain the new `{...}` refusal (naming #20).

## 3. Architecture

### 3.1 A dedicated path-glob matcher

Add `path_glob_match_within(pattern: &str, rel_path: &str, budget: &mut u64) -> Option<bool>` (new
`crates/egret-workflow/src/scripts/glob.rs`, or alongside `glob_match` in `gate.rs`). It is
**segment-aware** over a `/`-separated relative path:

- `*` / `?` / `[...]` match **within one name component** (never consume `/`), per Java `glob:`.
- `**` is **character-level**: it matches zero or more characters **including** `/` (crosses
  directories), exactly as Java `glob:` (verified against Java 21 `getPathMatcher`, which is what
  Kestra uses). A `/` in the pattern is a literal that must be met, so `**/x` matches `a/b/x` but
  **not** root `x`, and `a/**/b` matches `a/x/b` / `a/x/y/b` but **not** `a/b` — a known Java-glob
  property that Kestra shares; egret matches it exactly rather than diverging to the more permissive
  "globstar" convention. A lone `**` matches everything. (Not segment-level — `**` is a plain
  wildcard that also eats `/`, and may sit adjacent to text.)
- `[...]`: ranges and leading-`!` negation, `^` literal, matched against one char (not `/`).
- Returns `None` when the shared `GLOB_STEP_BUDGET` is exhausted (caller fails the task by name,
  exactly as `glob_match_within` does today).

The existing `glob_match` / `glob_match_within` (image gate) are **left untouched**; a shared
low-level char-class helper may be factored out but the image matcher's accepted language does not
change. A backtracking implementation (the current style) is sufficient; no compiled regex.

### 3.2 Save-time screening (`output_problem`)

Rewrite `output_problem`:

- **Remove** the `[` / `**` refusal and the dir-segment-wildcard refusal.
- **Add** a `{` or `}` refusal: `"`{...}` brace alternation in `outputFiles` is not implemented by
  egret (roadmap package #20); write one pattern per alternative"`.
- **Add** a `\` refusal (verified: Java `glob:` treats `\` as an escape — `\*` is a literal `*`;
  egret implements no escaping, so refuse `\` by name → #20 rather than silently treat it as a
  literal).
- **Add** a malformed-class refusal: an unterminated `[` (no closing `]`) is refused by name at save
  (Java throws `PatternSyntaxException`; egret refuses rather than silently never-match).
- `MAX_PATTERN_BYTES` now applies to the **whole pattern** (dir wildcards span segments), not just
  the final segment.
- The name-safety probe (`relative_problem` on a de-globbed probe) still runs so absolute/`..`/
  control-char/directory entries are refused as before.

`output_list_problem` (list caps) and the run-time re-screen are unchanged in shape.

### 3.3 Collection: per-directory → whole-subtree walk

Collection moves to: **list every file under the working directory once, then test each
relative path against each pattern, union + dedup, deterministic order, capped by
`MAX_OUTPUT_NAMES` and `GLOB_STEP_BUDGET`, listing bounded by `MAX_LISTING_BYTES`.** A literal
(non-pattern) declared name keeps today's direct-stat/copy fast path; the full walk runs only when
at least one pattern is present.

- **Docker:** `docker diff` already yields the whole container's changed paths (bounded by
  `MAX_DIFF_BYTES` / `DIFF_TIMEOUT`); filter to the working-dir subtree (as today) to get the
  relative-path file list, then match.
- **Kubernetes:** replace per-directory `ls -A1p <dir>` with a **recursive** listing bounded by
  `MAX_LISTING_BYTES`. Preferred `find "<wd>" -type f` with the working-dir prefix stripped to
  relative paths. **Portability:** Alpine/BusyBox `find` lacks GNU `-printf`, so do **not** rely on
  `-printf %P`; use plain `find … -type f` (prints absolute paths) and strip the known working-dir
  prefix in egret, or `ls -1pAR` parsed in egret. Task 0 confirms the exact command against the
  image the live K8s test uses. Directories/symlinks are handled as today (files only; a matched
  directory is refused in collection).

### 3.4 Keys and outputs

The outputs map keys by working-dir-relative path, so recursive matches yield nested keys
(`sub/c.csv`) — the existing collection already produces relative paths; the walk just widens the
set. No change to the `{exitCode, vars, outputFiles, stdOut/ErrLineCount}` shape.

## 4. Decisions

1. **Glob scope = `**` + `[...]` + dir-wildcards; `{...}` refused by name (→ #20).** (user, 2026-12-01)
   No silent-literal brace handling.
2. **`[...]` negation = Java semantics** (leading `!`; `^` literal in class).
3. **Do not touch the image-gate `glob_match`.** New path matcher is separate.
4. **No census / golden move** — `outputFiles` is already `honoured`; the plan asserts
   `property-treatment.json` is byte-identical. Parity is measured by removed refusals + tests.
5. **Kubernetes recursive listing via `find -type f` (prefix-stripped in egret), BusyBox-safe**
   (user approved approach B, 2026-12-01). (K8s runner only; no new RBAC — `pods/exec` already granted.)
6. **All DoS caps unchanged.** `MAX_PATTERN_BYTES` re-scoped to the whole pattern.
7. **PROCESS runner stays refused** (unchanged; not in 17c's scope; §3 security difference).

## 5. Task 0 — load-bearing measurement

Before any code, confirm and record `path:line`:

- Exact span of `output_problem`, `is_pattern`, `relative_problem`, `staged_name_problem`,
  `output_list_problem` and **both** mirror sites (commands.rs ~3258/3272 and ~4972/4977) — fix all.
- The exact Docker collection site (`docker diff` parse → per-dir resolve) and the K8s collection
  site (`ls -A1p`), so both move to the subtree walk.
- The K8s live-test base image and whether its `find` supports `-type f` + prefix strip (choose the
  BusyBox-safe command).
- A reference oracle for the matcher unit test (a second, obviously-correct implementation to
  cross-check, mirroring `gate.rs:390`'s `reference`).
- Confirm `property-treatment.json` does **not** change (byte-identical after the work).
- The BASE commit (fresh `main` after #930 + #16 merge).

## 6. Testing

- **Matcher unit tests** (`scripts/glob.rs`): parity vs a reference implementation over `*`, `?`,
  `[...]` (ranges, `[!...]` negation, `^` literal), `**` (leading `**/`, trailing `/**`, mid-path
  `a/**/b`, zero-segment), dir-segment wildcards; `{` handling is N/A (refused upstream). Plus a
  step-budget-exhaustion case extending `the_glob_worst_case_is_bounded_by_the_step_budget`.
- **Save/run refusal tests** (`scripts/mod.rs`): `**`, `[...]`, `logs/*/x` now **accepted**;
  `{a,b}.csv` **refused** naming #20; unterminated `[` refused; whole-pattern `MAX_PATTERN_BYTES`.
  Extend `the refusals name their roadmap package` for `{...}`.
- **Collection unit tests** over the fake `Spy` (`worker/handlers/container.rs:303`): recursive
  matches yield nested keys; `MAX_OUTPUT_NAMES` / `GLOB_STEP_BUDGET` enforced; literal fast path
  unaffected.
- **Live** (`tests/container_docker_live.rs`, `tests/k8s_runner_live.rs`): a flow whose
  `outputFiles` uses `**/*.csv`, `[ab].txt`, `logs/*/out.log` collects the nested files from a real
  container / pod.
- Gate: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; scoped
  `--test worker --test routes --test execution_timestamps`; `property_treatment` / `measure`
  golden green (unchanged).

## 7. Divergences (to document in egret-data/docs)

- `outputFiles` now honours `**`, `[...]` (ranges + `!` negation), and directory-segment wildcards,
  matching Java `glob:` for a single pattern.
- `{a,b}` brace alternation is **refused by name** (roadmap #20), not silently literal.
- The PROCESS runner remains refused (security); container/pod runners only.
- Bilingual `egret-data/docs` update is owed as the combined follow-up docs PR with the other #17
  slices.
