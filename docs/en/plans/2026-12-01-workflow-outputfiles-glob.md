# Workflow `outputFiles` advanced globbing — package #17c Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour `**`, `[...]`, and directory-segment wildcards in a script task's `outputFiles`, matching Java `PathMatcher("glob:")` for a single pattern (applied tree-wide, working-dir-relative keys); refuse `{a,b}` brace alternation by name (→ roadmap #20) instead of treating it literally.

**Architecture:** Add a dedicated char-level path-glob matcher `path_glob_match_within` in `scripts/gate.rs` (the image-gate `glob_match` is left untouched). Rewrite `output_problem` (save + run screening) to accept the three features and refuse `{...}`/malformed classes by name. Move `outputFiles` collection from per-named-directory listing to a whole-subtree walk that tests every relative path against each pattern, under the existing DoS caps — Docker already lists the whole tree via `docker diff`; the Kubernetes runner moves from `ls -A1p <dir>` to a recursive, BusyBox-safe listing.

**Tech Stack:** Rust, tokio, the `docker`/`kubectl`-style CLIs the two runners already drive. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-runners-17c-outputfiles-glob`, off fresh `main`. At plan time main is `097da0012`; **rebase onto `main` once #930 (FE-flake fix) and #16 (SLA MAX_DURATION) have merged** — Task 0 records the real BASE. The PR targets `main`.
- **Migration-free** (no tables touched). Task 0 confirms.
- **NO census move.** `outputFiles` is already `honoured`; `spec/schema/property-treatment.json`, `spec/schema/README.md` counts, and `spec/schema/measure.rs` treatment stay byte-identical. A task asserts this (`git diff --exit-code` on the JSON). Parity is proven by removed refusals + new tests only.
- **Do NOT touch the image-gate matcher** `glob_match` / `glob_match_within` / `segment_match` in `scripts/gate.rs` (used at `gate.rs:146` for allowed-image patterns). The new path matcher is separate functions.
- **Keep ALL DoS caps** (`worker/commands.rs:147-193`): `MAX_LISTING_BYTES` (1 MiB), `MAX_DIFF_BYTES`/`DIFF_TIMEOUT`, `MAX_OUTPUT_NAMES` (1000), `MAX_OUTPUT_DIR_ENTRIES` (10 000), `MAX_OUTPUT_PATTERNS` (64), `MAX_PATTERN_BYTES` (255, now applied to the whole pattern), `GLOB_STEP_BUDGET` (200 M; exhaustion → `None` → task fails by name).
- `{...}` is refused citing **roadmap package #20**; the PROCESS runner stays refused (unchanged, out of scope).
- Conventional Commits; English code/comments/commits. **No `Closes #N`** in the PR body (no GitHub issue for the roadmap package — as #922/#923/#924 did).
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch.
- Before any push: `cargo fmt --all --check` **and** `cargo clippy --workspace --all-targets -- -D warnings` both clean (a `cargo check` alone does NOT run clippy).
- Scoped test runs include `--test worker --test routes --test execution_timestamps`; glob/gate work also runs the gate/scripts unit tests (`-p egret-workflow --lib scripts::gate`, `scripts::`).
- Read the real `test result:` line of each run — never a `| tail`'d exit code. Do NOT use `timeout` (not on macOS).
- Live Docker/Kubernetes tests (`tests/container_docker_live.rs`, `tests/k8s_runner_live.rs`) need a real daemon/cluster and are DB/-env-gated; run them where that exists, and note in the task report if the environment was unavailable (do not fake a pass).
- Any user-visible change updates `egret-data/docs` bilingually — handled as the combined follow-up docs PR with the other #17 slices (Task 5 writes the English source note; the VI mirror ships with that combined PR).

---

## File Structure

- `crates/egret-workflow/src/scripts/gate.rs` *(modify)* — add `path_glob_match` / `path_glob_match_within`, the `Tok` tokenizer, a class-match helper, the reference DP matcher (test-only), and exhaustive + budget tests. **Do not alter** `glob_match`/`glob_match_within`/`segment_match`.
- `crates/egret-workflow/src/worker/commands.rs` *(modify)* — rewrite `output_problem` (both the primary site ~3242 and the mirror ~4972/4977, pinned in Task 0); widen `is_pattern` to include `[`; add `deglob`/`unterminated_class` helpers; switch the collection `resolve` to use `path_glob_match_within` over a whole-subtree file list; keep `output_list_problem` and all caps.
- `crates/egret-workflow/src/worker/k8s/runner.rs` *(modify)* — the Kubernetes output listing: `ls -A1p <dir>` → a recursive, BusyBox-safe listing (Task 4; exact site in Task 0).
- `crates/egret-workflow/src/scripts/mod.rs` *(modify)* — the `outputFiles` save branch (`:575`) already calls `output_problem`; add/extend the refusal test(s) (`the refusals name their roadmap package`, `:997`).
- `crates/egret-workflow/tests/worker.rs` *(modify)* — collection unit tests over the fake `Spy` (nested keys, caps).
- `crates/egret-workflow/tests/container_docker_live.rs`, `tests/k8s_runner_live.rs` *(modify)* — recursive-glob live cases.
- `crates/egret-workflow/src/spec/schema/README.md` *(read-only check)* — must NOT change.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record findings in the task report.

- [ ] **Matcher site.** Confirm `glob_match`/`glob_match_within`/`segment_match` live in `scripts/gate.rs` (~269-345) and the exhaustive reference test pattern `the_greedy_matcher_agrees_with_the_reference_exhaustively` (~360-395). The new functions go in the same file, separate from these.
- [ ] **Refusal sites.** Pin the exact line spans of `output_problem`, `is_pattern`, `relative_problem`, `staged_name_problem`, `output_list_problem` in `worker/commands.rs`, **and both mirror copies** of the `**`/`[`/dir-wildcard refusal (the primary ~3258/3272 and the mirror ~4972/4977). All copies must be rewritten identically — grep `roadmap package #17` in `commands.rs` to be sure none is missed.
- [ ] **Collection sites.** Pin the `resolve` function (the one whose doc says "entries directly inside each directory a pattern names (`listed[dir]`)", ~3320+) and both runners' listing builders: the Docker `docker diff` parse (produces the changed-path set) and the Kubernetes `ls -A1p <dir>` call in `worker/k8s/runner.rs`. Record how `listed` is keyed today (per-dir) and where a whole-subtree file list would be assembled instead.
- [ ] **K8s listing command.** Record the base image the K8s live test uses and confirm a BusyBox-safe recursive file listing: prefer `find "<wd>" -type f` (absolute paths, strip the known `<wd>/` prefix in egret) — verify BusyBox `find` supports `-type f` (it does) and that GNU-only `-printf` is **not** used. Note the byte-bounding (read ≤ `MAX_LISTING_BYTES`, then fail by name).
- [ ] **Census no-move.** Confirm `outputFiles` is `honoured` for all four script types in `spec/schema/property-treatment.json` today, so this package changes none of it. Record the exact README Result line so Task 5 can assert it is unchanged.
- [ ] **Java `**` semantics.** Re-confirm from `core/.../utils/PathMatcherPredicate.java` + Java `getPathMatcher("glob:")` docs that `**` is character-level (matches any chars **including** `/`), `*`/`?`/`[...]` match within a name component (not `/`), `[!...]` negates, `^` is literal in a class. This is the behaviour the reference matcher must encode.
- [ ] **BASE.** `git rev-parse HEAD` after rebasing onto fresh `main` (post #930 + #16). Record it.

---

## Task 1: `path_glob_match_within` — the char-level Java-glob matcher

**Files:**
- Modify: `crates/egret-workflow/src/scripts/gate.rs`
- Test: same file (`#[cfg(test)] mod tests`)

**Interfaces:**
- Produces: `pub fn path_glob_match(pattern: &str, path: &str) -> bool` and `pub fn path_glob_match_within(pattern: &str, path: &str, budget: &mut u64) -> Option<bool>` — used by `worker/commands.rs` collection (Task 3/4). Semantics: `*`/`?`/`[...]` match within a name component (never `/`); `**` matches any chars including `/`; `None` when `budget` is spent.

- [ ] **Step 1: Write the reference matcher (the correctness oracle) + its first failing test.** In `gate.rs` tests, add a tokenizing DP reference and a test that `path_glob_match` agrees with it on a handful of explicit cases:

```rust
// test-only reference: tokenize then DP. Obviously correct; the production
// matcher must agree with it exhaustively (Step 4).
#[derive(Clone)]
enum RTok { StarAny, StarSeg, One, Class { neg: bool, items: Vec<(char, char)> }, Lit(char) }

fn rtokenize(p: &str) -> Vec<RTok> {
    let c: Vec<char> = p.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '*' if i + 1 < c.len() && c[i + 1] == '*' => { out.push(RTok::StarAny); i += 2; }
            '*' => { out.push(RTok::StarSeg); i += 1; }
            '?' => { out.push(RTok::One); i += 1; }
            '[' => {
                let mut j = i + 1;
                let neg = j < c.len() && c[j] == '!';
                if neg { j += 1; }
                let mut items = Vec::new();
                while j < c.len() && c[j] != ']' {
                    if j + 2 < c.len() && c[j + 1] == '-' && c[j + 2] != ']' {
                        items.push((c[j], c[j + 2])); j += 3;
                    } else { items.push((c[j], c[j])); j += 1; }
                }
                // well-formed by construction in the exhaustive test; a lone '[' -> Lit
                if j < c.len() { out.push(RTok::Class { neg, items }); i = j + 1; }
                else { out.push(RTok::Lit('[')); i += 1; }
            }
            ch => { out.push(RTok::Lit(ch)); i += 1; }
        }
    }
    out
}

fn class_hit(neg: bool, items: &[(char, char)], ch: char) -> bool {
    let hit = items.iter().any(|&(a, b)| a <= ch && ch <= b);
    hit != neg
}

fn reference_path(pattern: &str, path: &str) -> bool {
    let p = rtokenize(pattern);
    let t: Vec<char> = path.chars().collect();
    let mut memo = vec![vec![false; t.len() + 1]; p.len() + 1];
    memo[p.len()][t.len()] = true;
    for pi in (0..p.len()).rev() {
        for ti in (0..=t.len()).rev() {
            let here = &p[pi];
            memo[pi][ti] = match here {
                RTok::StarAny => memo[pi + 1][ti] || (ti < t.len() && memo[pi][ti + 1]),
                RTok::StarSeg => memo[pi + 1][ti] || (ti < t.len() && t[ti] != '/' && memo[pi][ti + 1]),
                RTok::One => ti < t.len() && t[ti] != '/' && memo[pi + 1][ti + 1],
                RTok::Class { neg, items } =>
                    ti < t.len() && t[ti] != '/' && class_hit(*neg, items, t[ti]) && memo[pi + 1][ti + 1],
                RTok::Lit(c) => ti < t.len() && t[ti] == *c && memo[pi + 1][ti + 1],
            };
        }
    }
    memo[0][0]
}

#[test]
fn path_glob_matches_the_java_glob_cases() {
    // Values are Java-21 `getPathMatcher("glob:")` ground truth (= Kestra). `**` is a plain
    // char-level wildcard that also eats `/`; there is NO special `**/`=globstar-dir token.
    for (p, t, want) in [
        ("**/*.csv", "a.csv", false),            // `**/` needs a real `/`; root file NOT matched
        ("**/*.csv", "sub/a.csv", true), ("**/*.csv", "sub/deep/a.csv", true),
        ("**", "a/b/c", true), ("**", "a.csv", true),
        ("*", "a/b", false), ("*.csv", "a.csv", true),
        ("a/*/b", "a/x/b", true), ("a/*/b", "a/x/y/b", false),
        ("logs/*/out.log", "logs/1/out.log", true),
        ("[ab].txt", "a.txt", true), ("[ab].txt", "c.txt", false),
        ("[!ab].txt", "c.txt", true), ("[a-c]x", "bx", true), ("[a-c]x", "dx", false),
        ("a/**/b", "a/b", false),                // `**` is char-level; `a/b` lacks the middle `/`
        ("a/**/b", "a/x/b", true), ("a/**/b", "a/x/y/b", true),
        ("data?.json", "data1.json", true), ("data?.json", "data/.json", false),
    ] {
        assert_eq!(path_glob_match(p, t), want, "{p:?} vs {t:?}");
    }
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --lib scripts::gate::tests::path_glob_matches_the_java_glob_cases` → FAIL (`path_glob_match` undefined).

- [ ] **Step 3: Implement the production matcher.** Add to `gate.rs` (NOT touching the image matcher):

```rust
/// A token of an `outputFiles` glob (Java `glob:` minus `{...}`, which
/// `output_problem` refuses). `StarAny` is `**` (matches any chars, incl `/`);
/// `StarSeg` is `*` (any chars except `/`); `One` is `?`; `Class` is `[...]`.
enum Tok {
    StarAny,
    StarSeg,
    One,
    Class { neg: bool, items: Vec<(char, char)> },
    Lit(char),
}

fn tokenize(pattern: &str) -> Vec<Tok> {
    // Same cases as `rtokenize` (Step 1): `**` before `*`; `[...]` with leading
    // `!` negation, `^` literal, `a-z` ranges; an unterminated `[` -> Lit('[')
    // (output_problem already refuses it at save, this is defensive).
    // (mirror rtokenize exactly, producing Tok values)
    unimplemented!("mirror rtokenize, producing Tok")
}

/// `outputFiles` glob match, budget-bounded (`None` once spent). `*`/`?`/`[...]`
/// never cross `/`; `**` does. Separate from the image-gate `glob_match`.
pub fn path_glob_match_within(pattern: &str, path: &str, budget: &mut u64) -> Option<bool> {
    let toks = tokenize(pattern);
    let t: Vec<char> = path.chars().collect();
    // Greedy two-pointer with one remembered star (type + text mark). When the
    // remembered star is StarSeg, extending it over a '/' is illegal (fail);
    // StarAny may extend over '/'.
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, bool /*is_any*/)> = None;
    let mut mark = 0usize;
    loop {
        *budget = budget.checked_sub(1)?;
        if ti < t.len() {
            match toks.get(pi) {
                Some(Tok::One) if t[ti] != '/' => { pi += 1; ti += 1; continue; }
                Some(Tok::Lit(c)) if t[ti] == *c => { pi += 1; ti += 1; continue; }
                Some(Tok::Class { neg, items }) if t[ti] != '/'
                    && (items.iter().any(|&(a, b)| a <= t[ti] && t[ti] <= b) != *neg) => {
                    pi += 1; ti += 1; continue;
                }
                Some(Tok::StarAny) => { star = Some((pi, true)); mark = ti; pi += 1; continue; }
                Some(Tok::StarSeg) => { star = Some((pi, false)); mark = ti; pi += 1; continue; }
                _ => {}
            }
            // mismatch: backtrack to the last star and extend it by one char
            if let Some((sp, is_any)) = star {
                if !is_any && t[mark] == '/' { return Some(false); }
                pi = sp + 1; mark += 1; ti = mark; continue;
            }
            return Some(false);
        } else {
            // text consumed: remaining pattern must be only stars
            while matches!(toks.get(pi), Some(Tok::StarAny) | Some(Tok::StarSeg)) { pi += 1; }
            return Some(pi == toks.len());
        }
    }
}

pub fn path_glob_match(pattern: &str, path: &str) -> bool {
    let mut unbounded = u64::MAX;
    path_glob_match_within(pattern, path, &mut unbounded).unwrap_or(false)
}
```

Implement `tokenize` by mirroring `rtokenize`. **Correctness rule:** the production matcher MUST agree with `reference_path` on the Step-4 exhaustive test. If the greedy two-pointer disagrees on any case (mixed-star edge cases are subtle), replace its body with a memoized recursive matcher mirroring `reference_path` (budget = one unit per memo cell filled) — correctness over micro-optimization. Keep the public signatures.

- [ ] **Step 4: Exhaustive cross-check test (the real gate).** Mirror `the_greedy_matcher_agrees_with_the_reference_exhaustively`, but the pattern alphabet uses whole well-formed tokens so every enumerated pattern is valid:

```rust
#[test]
fn path_glob_agrees_with_the_reference_exhaustively() {
    fn all(alphabet: &[&str], max: usize) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut frontier = vec![String::new()];
        for _ in 0..max {
            let mut next = Vec::new();
            for s in &frontier { for a in alphabet { next.push(format!("{s}{a}")); } }
            out.extend(next.iter().cloned());
            frontier = next;
        }
        out
    }
    // pattern tokens include `**` but NO `**/` (there is no globstar-dir token); length 4 so the
    // >300k assertion is reachable (length 3 yields only ~99k pairs).
    let pats = all(&["a", "b", "/", "*", "**", "?", "[ab]", "[!a]", "[a-b]"], 4);
    let texts = all(&["a", "b", "/"], 4);
    let mut checked = 0u64;
    for p in &pats {
        for t in &texts {
            assert_eq!(path_glob_match(p, t), reference_path(p, t), "{p:?} vs {t:?}");
            checked += 1;
        }
    }
    assert!(checked > 300_000, "{checked}");
}
```

- [ ] **Step 5: Budget-bound test.** Mirror the image matcher's budget test:

```rust
#[test]
fn path_glob_budget_is_a_hard_bound() {
    let mut b = 5u64;
    assert_eq!(path_glob_match_within("**x", &"a".repeat(1000), &mut b), None);
}
```

- [ ] **Step 6: Run all three — pass.** `cargo test -p egret-workflow --lib scripts::gate` → the three new tests PASS and every pre-existing `gate` test still PASSES (the image matcher is untouched).

- [ ] **Step 7: Clippy + commit.**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/gate.rs
git commit -m "feat(workflow): path-glob matcher for outputFiles (**, [...], dir wildcards)"
```

---

## Task 2: Accept the three features at save/run; refuse `{...}` and malformed classes by name

**Files:**
- Modify: `crates/egret-workflow/src/worker/commands.rs` (`output_problem` + both mirrors, `is_pattern`, new `deglob`/`unterminated_class`)
- Modify: `crates/egret-workflow/src/scripts/mod.rs` (refusal test)
- Test: `crates/egret-workflow/src/worker/commands.rs` unit tests + `scripts/mod.rs` tests

**Interfaces:**
- Consumes: nothing from Task 1 yet (screening is textual).
- Produces: an `output_problem` that accepts `**`/`[...]`/dir-wildcards and refuses `{...}`/malformed `[`. `is_pattern` now also treats `[` as a pattern.

- [ ] **Step 1: Failing tests — new acceptance + refusals.** In `commands.rs` tests (next to the existing `output_problem` tests — Task 0 pins them):

```rust
#[test]
fn output_problem_accepts_advanced_globs() {
    for ok in ["**/*.csv", "logs/*/out.log", "[ab].txt", "[!x]*.json", "a/**/b.txt"] {
        assert_eq!(output_problem(ok), None, "{ok:?} should be accepted now");
    }
}

#[test]
fn output_problem_refuses_brace_alternation_naming_20() {
    let p = output_problem("report.{csv,tsv}").expect("refused");
    assert!(p.contains("roadmap package #20"), "{p}");
    assert!(p.contains("brace"), "{p}");
}

#[test]
fn output_problem_refuses_unterminated_class() {
    assert!(output_problem("a[bc.txt").is_some());
}

#[test]
fn output_problem_refuses_backslash_escape_naming_20() {
    let p = output_problem("a\\*b").expect("refused");
    assert!(p.contains("roadmap package #20"), "{p}");
}

#[test]
fn output_problem_whole_pattern_length_cap() {
    let long = format!("{}/*.csv", "d".repeat(MAX_PATTERN_BYTES));
    assert!(output_problem(&long).is_some());
}

#[test]
fn output_problem_still_refuses_unsafe_names() {
    assert!(output_problem("../x*.csv").is_some());   // climbs out
    assert!(output_problem("/abs/*.csv").is_some());  // absolute
}
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib worker::commands` (the new tests) → FAIL (`**`/`[` still refused; `{...}`/unterminated not yet handled).

- [ ] **Step 3: Rewrite `output_problem` (and both mirrors identically).**

```rust
/// Is a declared output a glob rather than a literal name. (`{` cannot appear —
/// `output_problem` refuses it.)
pub(crate) fn is_pattern(rel: &str) -> bool {
    rel.contains(['*', '?', '['])
}

/// Replace glob metacharacters with a literal placeholder so the name-safety
/// rules can judge the shape (`*`/`**`/`?` -> `x`; each `[...]` -> `x`).
fn deglob(rel: &str) -> String {
    let c: Vec<char> = rel.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '*' | '?' => { out.push('x'); i += 1; while i < c.len() && c[i] == '*' { i += 1; } }
            '[' => {
                out.push('x');
                i += 1;
                if i < c.len() && c[i] == '!' { i += 1; }
                while i < c.len() && c[i] != ']' { i += 1; }
                if i < c.len() { i += 1; } // skip ']'
            }
            ch => { out.push(ch); i += 1; }
        }
    }
    out
}

/// `Some(reason)` if a `[...]` class is opened and never closed.
fn unterminated_class(rel: &str) -> bool {
    let c: Vec<char> = rel.chars().collect();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '[' {
            i += 1;
            if i < c.len() && c[i] == '!' { i += 1; }
            let mut closed = false;
            while i < c.len() { if c[i] == ']' { closed = true; i += 1; break; } i += 1; }
            if !closed { return true; }
        } else { i += 1; }
    }
    false
}

/// A declared output is a Java `glob:` pattern minus `{...}`: `*`/`?`/`[...]`
/// within a name component, `**` across directories (W#17c). Refused by name,
/// never silently: brace alternation (roadmap #20), a malformed class, an
/// over-long pattern, and the unsafe-name rules of `relative_problem`.
pub(crate) fn output_problem(rel: &str) -> Option<String> {
    if rel.contains('{') || rel.contains('}') {
        return Some(format!(
            "{rel:?}: `{{...}}` brace alternation in `outputFiles` is not implemented by egret \
             (roadmap package #20); write one pattern per alternative"
        ));
    }
    // Java `glob:` treats `\` as an escape (`\*` is a literal `*`); egret does not implement
    // escaping, so refuse it by name rather than silently treat `\` as a literal (no silent drop).
    if rel.contains('\\') {
        return Some(format!(
            "{rel:?}: a `\\` escape in `outputFiles` is not implemented by egret \
             (roadmap package #20); egret has no backslash-escaping"
        ));
    }
    if unterminated_class(rel) {
        return Some(format!(
            "{rel:?}: a `[` in `outputFiles` opens a character class that is never closed with `]`"
        ));
    }
    if is_pattern(rel) && rel.len() > MAX_PATTERN_BYTES {
        return Some(format!(
            "an `outputFiles` pattern is {} bytes, over the {MAX_PATTERN_BYTES} a file name can have",
            rel.len()
        ));
    }
    let probe = deglob(rel);
    relative_problem(&probe).map(|p| p.replace(&format!("{probe:?}"), &format!("{rel:?}")))
}
```

Apply the **same** rewrite to the mirror copy (Task 0's second site). Grep `roadmap package #17` in `commands.rs` afterwards → **zero** hits remain for `outputFiles` (the two mirror messages are gone; only Docker/K8s runner-property refusals for 17a/17b keep the `#17` tag — leave those).

- [ ] **Step 4: Run — passes.** The Step-1 tests PASS; the old `output_problem` tests that asserted `**`/`[...]`/dir-wildcard were refused must be **updated** (they now assert acceptance) — find and fix them (grep the test module for `**`/`roadmap package #17`).

- [ ] **Step 5: Save/run symmetry + roadmap-package test.** In `scripts/mod.rs`: the `outputFiles` save branch (`:575`) already calls `output_problem`, so save-time is covered. Add a focused test that a saved flow with `outputFiles: ["x.{a,b}"]` is refused at parse naming #20, and one that `["**/*.csv"]` parses clean:

```rust
#[test]
fn outputfiles_brace_alternation_is_refused_at_save_naming_20() {
    let errs = parse_outputfiles_errors(&["report.{csv,tsv}"]); // helper: parse a shell.Commands flow
    assert!(errs.iter().any(|e| e.message.contains("roadmap package #20")), "{errs:?}");
}

#[test]
fn outputfiles_recursive_glob_parses_clean() {
    assert!(parse_outputfiles_errors(&["**/*.csv", "[ab].txt", "logs/*/o.log"]).is_empty());
}
```

If the existing `the refusals name their roadmap package` test (`scripts/mod.rs:997`) enumerates value-level refusals, extend it with the `{...}` case; otherwise the two tests above suffice. (Reuse whatever flow-parse helper the neighbouring `outputFiles` tests use — grep for `output_files` in the test module.)

- [ ] **Step 6: Run the save tests.** `cargo test -p egret-workflow --lib scripts::` → PASS.

- [ ] **Step 7: Clippy + commit.**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/commands.rs crates/egret-workflow/src/scripts/mod.rs
git commit -m "feat(workflow): accept outputFiles **/[...]/dir globs; refuse {...} (-> #20)"
```

---

## Task 3: Docker collection — whole-subtree walk + matcher

**Files:**
- Modify: `crates/egret-workflow/src/worker/commands.rs` (the `resolve` function + the Docker `docker diff` listing assembly — Task 0 sites)
- Test: `crates/egret-workflow/tests/worker.rs` (fake `Spy`), `crates/egret-workflow/tests/container_docker_live.rs`

**Interfaces:**
- Consumes: `path_glob_match_within` (Task 1); the caps constants (`commands.rs:147-193`).
- Produces: `resolve` returns the working-dir-relative paths of **all** files under the working dir that match any pattern (plus literal declared names kept as today), deduped, deterministic order, ≤ `MAX_OUTPUT_NAMES`, matcher work ≤ `GLOB_STEP_BUDGET`.

- [ ] **Step 1: Failing unit test over the `Spy`.** In `tests/worker.rs`, drive a script task through the fake `Spy` runner (reuse the existing container/Spy test harness — grep `Spy` in the file) whose working dir contains `a.csv`, `sub/b.csv`, `sub/deep/c.csv`, `logs/1/out.log`. Declare `outputFiles: ["**/*.csv", "logs/*/out.log"]`. Assert the outputs map keys are exactly `{a.csv, sub/b.csv, sub/deep/c.csv, logs/1/out.log}` (nested keys), and that a literal-only declaration still uses the fast path (no full walk needed). If the harness cannot populate a fake filesystem tree, add the test in `tests/container_docker_live.rs` instead and mark Step 1/4 as live-gated.

- [ ] **Step 2: Run — fails.** The recursive keys are missing (today's per-dir resolve only lists the named directory).

- [ ] **Step 3: Rewrite `resolve` to a whole-subtree match.** Change the resolver so that, when at least one declared entry `is_pattern`, it:
  1. takes the **whole-subtree** relative file list (Docker: the `docker diff` changed-path set filtered to the working-dir subtree — already assembled; pass it in full rather than bucketed per directory),
  2. for each pattern, tests every relative path with `path_glob_match_within(pattern, rel, &mut budget)` (shared `budget` seeded at `GLOB_STEP_BUDGET`; on `None` fail the task by name — reuse the existing "glob budget exhausted" failure),
  3. unions matches with the literal names (kept in declared order, existing/or-not), dedups preserving first-seen order, and caps at `MAX_OUTPUT_NAMES` (fail by name past it).
  Literal-only declarations keep the current direct path (no walk). Keep `MAX_LISTING_BYTES`/`MAX_DIFF_BYTES`/`DIFF_TIMEOUT` guards on the diff read unchanged.

- [ ] **Step 4: Run — passes.** The `Spy`/live test from Step 1 PASSES.

- [ ] **Step 5: Cap tests.** Add unit tests: (a) a pattern that would match > `MAX_OUTPUT_NAMES` files fails by name; (b) a tiny injected budget makes a big tree fail by name (not hang, not wrong answer). Reuse the caps constants.

- [ ] **Step 6: Live (gated).** In `tests/container_docker_live.rs`, add a case: a real container writes `out/a.csv`, `out/deep/b.csv`; `outputFiles: ["out/**/*.csv"]`; assert both come back as `kestra://` URIs with nested keys. Run against a real daemon; if unavailable, report it (do not fake).

- [ ] **Step 7: Clippy + commit.**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
cargo test -p egret-workflow --test worker
git add crates/egret-workflow/src/worker/commands.rs crates/egret-workflow/tests/worker.rs crates/egret-workflow/tests/container_docker_live.rs
git commit -m "feat(workflow): Docker outputFiles collects recursively via path-glob"
```

---

## Task 4: Kubernetes collection — recursive listing + matcher

**Files:**
- Modify: `crates/egret-workflow/src/worker/k8s/runner.rs` (the `ls -A1p <dir>` listing — Task 0 site)
- Test: `crates/egret-workflow/tests/k8s_runner_live.rs` (+ a unit test for the listing parser if one is feasible)

**Interfaces:**
- Consumes: the `resolve` from Task 3 (now whole-subtree) and `path_glob_match_within`.
- Produces: the K8s runner hands `resolve` a whole-subtree relative file list, same contract as Docker.

- [ ] **Step 1: Failing test.** In `tests/k8s_runner_live.rs` (live-gated), a pod writes `out/a.csv` and `out/deep/b.csv`; `outputFiles: ["out/**/*.csv"]`; assert both return. (Today's per-dir `ls -A1p` misses `out/deep/b.csv`.) If a cluster is unavailable, add a unit test for the listing parser (Step 3) and mark the live case gated.

- [ ] **Step 2: Run — fails** (or is gated-skipped with a recorded reason).

- [ ] **Step 3: Replace the listing with a recursive, BusyBox-safe one.** In `k8s/runner.rs`, change the output listing from `ls -A1p <wd>` to the Task 0 command — `find "<wd>" -type f` (absolute paths), reading ≤ `MAX_LISTING_BYTES` (fail by name past it, as the diff guard does on Docker), then strip the known `<wd>/` prefix in egret to produce working-dir-relative paths. Do **not** use GNU `-printf`. Feed that relative list into the Task-3 `resolve`. Keep `pods/exec` usage as-is (no new RBAC). Factor the prefix-strip + byte-bound into a small helper so it can be unit-tested without a cluster.

- [ ] **Step 4: Run — passes** (live where available; the parser unit test always).

- [ ] **Step 5: Parser unit test.** Unit-test the listing helper: given `find` output lines under `<wd>`, it yields the correct relative paths, drops anything outside `<wd>`, and fails by name past `MAX_LISTING_BYTES`.

- [ ] **Step 6: Clippy + commit.**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
git add crates/egret-workflow/src/worker/k8s/runner.rs crates/egret-workflow/tests/k8s_runner_live.rs
git commit -m "feat(workflow): Kubernetes outputFiles lists recursively (BusyBox-safe find)"
```

---

## Task 5: Census no-move assertion, docs note, final gates

**Files:**
- Read-only check: `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md`
- Modify: `docs/en/` note (English source for the combined follow-up docs PR)

- [ ] **Step 1: Assert NO census move.** From the branch tip:

```bash
git diff --exit-code -- crates/egret-workflow/src/spec/schema/property-treatment.json
git diff --exit-code -- crates/egret-workflow/src/spec/schema/README.md
```

Both must show no change. Run the census/measure goldens to be sure they still pass unchanged:

```bash
cargo test -p egret-workflow --lib spec::schema
cargo test -p egret-workflow property_treatment measure
```

- [ ] **Step 2: Docs note (English source).** Add a short note to the workflow docs source (the `outputFiles` section) stating that `**`, `[...]` (ranges, `[!...]` negation), and directory-segment wildcards are honoured (Java `glob:` for a single pattern), and that `{a,b}` brace alternation is refused (roadmap #20). Mark that the VI mirror + `egret-data/docs` update ship in the combined #17 docs PR.

- [ ] **Step 3: Full gates.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --lib scripts::gate scripts:: worker::commands
```

Read each `test result:` line. Live Docker/K8s suites run where a daemon/cluster exists; otherwise record their gated status in the final report.

- [ ] **Step 4: Commit.**

```bash
git add docs/en/
git commit -m "docs(workflow): note outputFiles advanced globbing (#17c)"
```

- [ ] **Step 5: Open the PR** (only now that code exists), base `main`, no `Closes #N`, body ends with the Claude Code trailer.

---

## Self-Review

**Spec coverage:** §1 goal → Tasks 1-4; §2.1 Java-glob target → Task 1 reference matcher + Task 0 re-confirm; §3.1 matcher → Task 1; §3.2 refusals (`{...}`→#20, malformed class, whole-pattern length) → Task 2; §3.3 collection walk (Docker + K8s) → Tasks 3-4; §3.4 nested keys → Task 3 Step 1; §4 decisions → honoured across tasks (image matcher untouched = Task 1; no census move = Task 5 Step 1; `find` BusyBox-safe = Task 4; caps kept = Tasks 3-4); §6 testing → the test steps; §7 divergences → Task 5 Step 2. No gaps.

**Placeholder scan:** one deliberate `unimplemented!("mirror rtokenize, producing Tok")` in Task 1 Step 3 — the reference `rtokenize` right above it is the complete algorithm to mirror; this is transcription, not a gap. No other TBD/TODO.

**Type consistency:** `path_glob_match_within(&str, &str, &mut u64) -> Option<bool>` and `path_glob_match(&str, &str) -> bool` are used identically in Tasks 3/4. `is_pattern`/`deglob`/`unterminated_class`/`output_problem` signatures are consistent between Task 2's definition and its callers. `resolve` consumes a whole-subtree relative list in both Tasks 3 and 4. `MAX_*`/`GLOB_STEP_BUDGET` names match `commands.rs:147-193`.
