# Workflow follow-ups cleanup ("Nhóm A") Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Sweep the small review-deferred follow-ups from #18d-2b / #19 / #20 (all merged) into one cleanup package — each a settled fix, no new design.

**Architecture:** Each item reuses the machinery the merged packages built (the #20 single-kill cascade, #19 replace, the plugin-task secret whitelist). Changes are localized to `worker/kill.rs`, `spec/validate.rs`, `routes.rs` + the openapi/client regen. Spec: `docs/en/specs/2026-12-03-workflow-followups-cleanup-design.md`.

**Tech Stack:** Rust (`crates/egret-workflow`): `spec/validate.rs`, `worker/kill.rs`, `routes.rs`, the openapi export + `gen:api`. Kestra `96893b589` `FlowController` for the `/source/replace/line` + `scope`/paging/`editable` shapes.

## Global Constraints

- Branch `feat-workflow-followups-cleanup`, off fresh `main` (`0e2d77516`, after #20). Independent.
- **No behaviour regression** to the merged packages: keep #20's single-kill behaviour + the §3.1 kill carve-outs; keep #19's replace 7f all-or-nothing + draft-no-publish; do not weaken plugin-task secret handling.
- **Item 1 must not leak:** lifting the `secret()`-in-trigger-properties refusal is safe ONLY because the host injects the secret value at `evaluate_trigger` time (#18d-2a `rt.secrets`), never rendering it into the pod spec — Task 0 re-confirms this before lifting.
- **Leave (do NOT fix), record only:** #19 search per-object read filter (matches `list_flows`; fixing diverges search from list).
- **OpenAPI + route tests:** items 4/5/6 (and maybe 1) change routes/schemas → `openapi.json` (`cargo run -q -p egret-bin -- openapi > openapi.json`) + `npm run gen:api` + `--test routes`. **Stage `frontend/src/api/generated.digest.json` explicitly — it is NOT inside `frontend/src/api/generated/`.**
- **No migration** expected (behaviour/response/validation changes over existing tables); Task 0 confirms.
- Conventional Commits; English. **No `Closes #N`**. Trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted; run cargo in the FOREGROUND only (no background cargo / no `while pgrep` loops); set `DATABASE_URL=postgres://egret:egret@localhost:55435/egret` for tests.
- Gates before any push: `cargo fmt --all --check`; `cargo clippy -p egret-workflow --all-targets -- -D warnings`; `cargo check -p egret-workflow`; the scoped workflow suites incl. `--test routes --test execution_timestamps`; the egret-server `committed_openapi_json_is_current` drift gate; the executor ratchet unchanged.

---

## File Structure

- `crates/egret-workflow/src/spec/validate.rs` *(modify, Task 1)* — the secret-use walk/whitelist; allow `secret()` in a served polling trigger's properties.
- `crates/egret-workflow/src/worker/kill.rs` *(modify, Task 2)* — bulk-kill pre-flight `cascade` threading; unloadable-row force-close.
- `crates/egret-workflow/src/routes.rs` *(modify, Tasks 2/3/4/5)* — bulk-kill route `cascade`; `/source/replace/line`; export binary schema; search `scope`/paging/`editable`.
- `crates/egret-workflow/openapi.json` + `frontend/src/api/generated/**` + `frontend/src/api/generated.digest.json` *(regenerate, Tasks 3/4/5, maybe 1)* — `gen:api`.
- `crates/egret-workflow/tests/{routes,kill_route,...}.rs` *(add, per task)*.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 6)* — close the follow-up notes.

---

## Task 0: Measurement

**Files:** none (read-only). Record findings with `file:line` (merges shifted the review line numbers).

- [ ] BASE (`git rev-parse HEAD`), newest `migrations/` number; confirm no item needs a migration.
- [ ] **Item 1:** in `spec/validate.rs`, the secret-use walk — where `CODE_SECRET_OUTSIDE_PLUGIN_TASK` fires for a trigger's properties, and how plugin TASKS are whitelisted (`self.plugin`/`leaves`). The seam to allow a served polling `kestra.*` trigger's properties. Re-confirm the host injects the secret at `evaluate_trigger` (18d-2a `rt.secrets`) so lifting is not a leak. Does lifting change openapi? (likely not — it's a validation rule.)
- [ ] **Items 2+3:** the bulk-kill pre-flight (`kill_would_refuse`/`kill_check` in `worker/kill.rs` + the bulk route in `routes.rs`), the single-kill cascade seam (#20 item 12), the unloadable-row force-close arm. How to thread `cascade` (bulk route param + pre-flight) reusing the single-kill descendant-cascade.
- [ ] **Item 4:** Kestra `FlowController` `/source/replace/line` request/response shape; #19's replace handler to reuse (`apply_flow_source_replace`).
- [ ] **Item 5:** the export routes' utoipa response annotation (`body = Vec<u8>`); the binary-schema form (`body = String`/`format = Binary`/override) that makes orval emit a blob.
- [ ] **Item 6:** Kestra `/source` `scope`/paging/`editable` shapes; #19's `search_flow_sources` + replace handlers.
- [ ] **Output:** per-item seam + Kestra shape + openapi/test need, folded into the plan before Task 1.

---

## Task 0 findings — FOLDED (2026-12-03; report `task-0-report.md`)

BASE `02a7a27b9`; newest migration **0248**; **no migration** any item. Seams (re-grep before editing — these are post-merge):

- **Item 1 (secret in trigger props):** `secret_findings` in `spec/validate.rs:540`. Add a `plugin_trigger` whitelist arm beside the `http.Trigger` one (~`:748`): allow any key EXCEPT the base trigger keys (`id, type, description, when, disabled, labels, stopAfter, logToFile, failOnTriggerError, allowConcurrent`). `TriggerKind::PluginTrigger` (`models/trigger.rs:89`) is already the served-polling kind — no catalog call in the walk; realtime/unknown stay `Leaf`+refused. **Keep `when:` refused** (scope = properties only). **Safe to lift:** `run_plugin_poll` (`scheduler/fire.rs:1043`) passes `rt.secrets` to `evaluate_trigger` → `render_with_secrets` (`handlers/kestra.rs:424`) resolves + masks; stored spec keeps `{{ secret() }}`, nothing leaks. **No openapi change** (validation rule); covered by inline validate tests.
- **Items 2+3 (ONE task — must land together):** both bulk routes ALREADY take `cascade` and pass it to apply; only the pre-flight `kill_check` (`routes.rs:8583`, maps `kill_would_refuse` Some→"already ended") ignores it — pass `cascade` in and accept when true (`kill_would_refuse` unchanged). Unloadable-row arm `kill_in` (`worker/kill.rs:309-311`) returns `Terminated` regardless of cascade → **HONOUR cascade** (set `ended_cascade`, fall through to the cascade block; `descendants()` needs only the root id and force-closes unloadable children). **Must land with/before item 2** or a default-cascade bulk kill passes pre-flight then 409s at apply (partial apply). **2 existing tests flip** (`executions_routes.rs:5137` + `:5707` expect "already ended" under default cascade → add `cascade:false`). openapi = description text only. Tests: `--test kill_route --test executions_routes`.
- **Item 4 (/source/replace/line):** Kestra `POST /source/replace/line` body `{query, caseSensitive, wholeWord, regex, replacement, namespace, id, line (min 1), column}` → `{updated, skipped}`, replaces ONE match, always 200. Reuse `SourceMatchOptions` + `replace_check`/`replace_apply` (`routes.rs:1627/1674`) + add a line/column-scoped variant of `replace_source`. **`column` uses egret's 1-based convention** (egret `SourceMatch.column` is 1-based; Kestra's is 0-based). openapi + `--test routes`.
- **Item 5 (export binary schema):** current `body = Vec<u8>` (`routes.rs:1255/1290`) renders as an int array. Precedent: `NsFileUploadForm` (`storage/nsfiles/routes.rs:205-226`) — a `PartialSchema` of String + `format Binary`. Define a `ZipBytes` struct the same way, use `body = ZipBytes`. (`body = String, format = Binary` is NOT valid in utoipa 5 response bodies.) **NOTE: no frontend effect** — the generated client already types these as `Blob`; this is schema-correctness only. openapi regen.
- **Item 6 (scope/paging/editable):** Kestra `scope = ALL|TASKS|TRIGGERS|INPUTS` (filters to the top-level YAML block; `SourceSearchMatcher:132-201`); `page` default **1**, `size` default **10**; response `{results, total}` with per-result `editable`. **The `/source` endpoint is brand-new (#19, no legacy callers), so adopt Kestra's paging defaults — no behaviour break.** Extend `SourceSearchQuery`/`SourceSearchResult`/`SourceReplaceRequest` (`routes.rs:1373-1513`) with a shared scope-range helper for search/preview/apply; `editable` = workspace + per-object `WF_MANAGE`. openapi + `--test routes`.

**Order:** T1 secret · T2 bulk-kill cascade + unloadable (together) · T3 /source/replace/line · T4 export binary schema · T5 scope/paging/editable · T6 docs.

---

## Task 1: `secret()` in plugin-trigger properties

- [ ] Failing test: a flow whose `triggers:` has a served polling `kestra.<FQCN>` trigger with a property `{{ secret('x') }}` now validates at save (no `CODE_SECRET_OUTSIDE_PLUGIN_TASK`); a realtime/unserved `kestra.*` trigger still refuses (its type refusal), and a NON-plugin leaf with `secret()` still refuses. Run → fail.
- [ ] Implement: in the secret-use walk, allow `secret()` inside a served polling trigger's properties (mirror the plugin-task allowance via Task 0's seam). Do NOT change plugin-task handling.
- [ ] Run → pass. If openapi unaffected, skip regen (Task 0 says).
- [ ] Gates. Commit: `feat(workflow): allow secret() in plugin polling-trigger properties (#followups)`.

## Task 2: bulk-kill cascade-aware + unloadable-row

- [ ] Failing tests: a bulk kill of a terminal execution (no live afterExecution) with `cascade=true` (default) → accepted + live descendants killed (like single-kill), with `cascade=false` → refused as today; the §3.1 carve-outs + non-terminal bulk unchanged. (And the unloadable-row behaviour per Task 0's decision.) Run → fail.
- [ ] Implement: thread `cascade` through the bulk pre-flight (`kill_would_refuse`) + the bulk route, reusing the single-kill cascade; honour/comment the unloadable-row arm. Run → pass.
- [ ] Regen openapi if the bulk route's responses changed; gates. Commit: `feat(workflow): cascade-aware bulk kill of terminal executions (#followups)`.

## Task 3: `/source/replace/line`

- [ ] Failing test: `/source/replace/line` applies a line-scoped replace matching Kestra's shape, reusing #19's replace (draft, re-parse, 7f all-or-nothing); RBAC `workflow:manage`; preview-vs-apply per Kestra. Run → fail.
- [ ] Implement the handler + register; reuse `apply_flow_source_replace`'s machinery. Run → pass.
- [ ] `gen:api` (distinct `operation_id`); gates incl. `--test routes`. Commit: `feat(workflow): /source/replace/line flow-API endpoint (#followups)`.

## Task 4: export binary openapi schema

- [ ] Change the export routes' utoipa response to a binary schema (`format: binary`) so orval types the zip as a blob (Task 0's form). Test: the openapi schema for the export responses is `type: string, format: binary` (or the agreed form); the zip behaviour is unchanged.
- [ ] `cargo run -q -p egret-bin -- openapi > openapi.json` + `gen:api`; gates + drift gate. Commit: `fix(workflow): export flow zip as a binary openapi schema (#followups)`.

## Task 5: Kestra `scope` / paging / `editable` on search + replace

- [ ] Failing tests: `/source` honours Kestra's `scope` param + paging, and returns `editable` per Kestra; replace honours `scope`. Match Kestra `96893b589`'s shapes (Task 0). Run → fail.
- [ ] Implement on `search_flow_sources` + the replace handlers; `gen:api`. Run → pass.
- [ ] Gates incl. `--test routes`. Commit: `feat(workflow): scope/paging/editable on flow source search+replace (#followups)`.

## Task 6: Bookkeeping (docs-only)

- [ ] Roadmap: close the #18d-2b `secret()`-in-trigger follow-up note (Task 1) and the #20 bulk-kill follow-up note (Task 2); record the deliberately-left #19 search per-object filter. Keep notes factual/append-only.
- [ ] `cargo check -p egret-workflow`. Commit: `docs(workflow): record the Nhóm A cleanup follow-ups (#followups)`.

---

## Whole-branch review + finish

After Task 6, dispatch the whole-branch review (most capable model). On MERGEABLE: controller opens the PR, runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval.

---

## Self-review (writing-plans)

- **Spec coverage:** §2→Task 0; each §1.1 item → its task (1–5); §6 bookkeeping→Task 6; §1.2 "leave" recorded in Task 6. No gap.
- **Type consistency:** `cascade` threaded consistently (Task 2 bulk reuses the single-kill seam named in Task 0); `secret()` allowance named once (Task 1); the binary-schema form chosen in Task 0 and applied in Task 4.
- **Placeholder scan:** line numbers are deferred to Task 0 (merges shifted them — the correct measured-deferral); each task names its concrete seam + test + commit. Item-6 `scope`/paging/`editable` shapes are pinned by Task 0 against Kestra before Task 5. No vague steps.
