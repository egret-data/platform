# Workflow remaining non-security divergences — package #20 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the last three Appendix B §8 non-security divergences (items 8, 9, 12) — for each, measure Kestra `96893b589` + egret, then align egret to Kestra unless Kestra's behaviour is a bug (then keep-and-record).

**Architecture:** Measurement-first. Task 0 measures all three and proposes a per-item disposition (align / keep-and-record); the three dispositions go to the **user for approval before any implementation** (the one judgment gate). Then one task per item builds the approved disposition — an "align" item changes egret's behaviour/response + a test; a "keep" item adds a recorded-divergence test + a spec/roadmap note only. Verified by the executor/oracle ratchet + targeted tests; no live stack.

**Tech Stack:** Rust (`crates/egret-workflow`): the namespace-file storage path (item 8), the flow-trigger window/listener engine (item 9), the execution-kill handler (item 12); `routes.rs` + OpenAPI for any route-response change; the executor/oracle test harness. Kestra `96893b589` for each behaviour.

## Global Constraints

- Branch `feat-workflow-20-remaining-divergences`, off fresh `main` (`9fa0e0de3`), independent of the #18/#19 lines. Task 0 records the real BASE + the live executor/oracle ratchet.
- **Measure-then-decide, with a user-approval gate.** Task 0 measures Kestra + egret for all three and proposes `align` or `keep-and-record` per item. **Do NOT start Task 1 until the user has approved the three dispositions.** The controller presents them after Task 0; the approved disposition is folded into each task.
- **Align unless Kestra is a bug.** Default is align egret → Kestra; keep egret's only where the measurement shows Kestra's behaviour loses work / is a bug, and then record the reason.
- **Record either way.** Each item updates its Appendix B §8 entry (8/9/12) from the 2026-10-18 bare record to a *decided* outcome (aligned, or kept-with-reason), mirroring the existing "Closed, 2026-10-26 (item 15)" note.
- **Do NOT reopen §3.1 carve-outs.** Item 12 is only the bare "terminal execution with no live `afterExecution:` run answers 409" case; the afterExecution-accept and paused-kill-without-worker behaviours are decided in §3.1 and stay as-is.
- **Item 9 is two sub-behaviours** (listener-delete cascade; expired-window event handling) — disposition and build each independently.
- **Ratchet must not regress.** The executor/oracle ratchet (301 / 25 / 25 / 0 at the last recorded point; Task 0 confirms live) stays green; if an alignment banks or changes it, update the number in the roadmap note.
- **OpenAPI + route tests.** A route-response change (item 12; item 8 if a route) needs `openapi.json` + `gen:api` regen + `--test routes`; distinct `operation_id` per route.
- **Migration-aware.** Prefer no schema change (these are behaviour/response changes over existing tables). If one is unavoidable, number it above `main` AND open PRs. Task 0 records.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; the scoped workflow suites incl. `--test routes --test execution_timestamps`; `cargo check -p egret-workflow`; the egret-server openapi gate if a route changed. DB-gated tests run against the throwaway PG `egret-18c-ci-pg` (`postgres://egret:egret@localhost:55435/egret`) or a fresh `postgres:16-alpine`.
- Docs: Task 4 updates only the in-repo roadmap + Appendix B §8; any user-facing doc change rides an owed docs follow-up.

---

## File Structure

- `crates/egret-workflow/src/storage/nsfiles/` *(reference/modify, item 8)* — the namespace-file delete + history path (W9b); where soft-delete history visibility is decided.
- `crates/egret-workflow/src/triggers/` + `scheduler/` *(reference/modify, item 9)* — the flow-trigger window/listener engine (W13 spec:240,258); listener-delete cascade + expired-window handling.
- `crates/egret-workflow/src/routes.rs` (+ the execution-kill handler) *(reference/modify, item 12)* — the kill-on-terminal 409 path; the §3.1 carve-outs stay untouched.
- `crates/egret-workflow/openapi.json` (+ generated client) *(regenerate, if a route response changed)* — `gen:api`.
- the executor/oracle + area test harness Task 0 names *(add, each task)* — the per-item behaviour test.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 4)* — Appendix B §8 entries 8/9/12 + the #20 row.

---

## Task 0: Measurement + disposition proposal (read-only, then a user gate)

**Files:** none (read-only). Record findings with file:line.

- [ ] **BASE + ratchet.** `git rev-parse HEAD` on `feat-workflow-20-remaining-divergences` (off `main` `9fa0e0de3`). Run the executor + oracle suites to record the live ratchet. Newest `migrations/` number.
- [ ] **(§2.1) Kestra behaviour per item.** Item 8: Kestra namespace-file/Flow-file delete vs revision-history visibility (controller + repository). Item 9: Kestra `FlowTriggerService`/`MultipleConditionStorage` — (a) in-flight windows on listener/flow delete, (b) expired window with a pending event. Item 12: Kestra `ExecutionController` kill on an ended execution (status code + effect) + paused-kill path.
- [ ] **(§2.2) egret seam per item.** Item 8: the nsfiles delete + history read (W9b). Item 9: the window + listener-delete cascade + expired-window replacement (W13 spec:240,258). Item 12: the 409 kill handler + where "terminal + no live afterExecution" is decided.
- [ ] **(§2.3) Disposition proposal.** For each item (item 9: each sub-behaviour), propose `align` or `keep-and-record` with the Kestra-vs-egret evidence + a one-line reason.
- [ ] **(§2.4) Tests + migration.** The test harness per area; whether any alignment needs a migration or an openapi/`gen:api` regen (route change).
- [ ] **Output + GATE.** The controller presents the three (four, counting item 9's split) dispositions to the **user for approval**. Fold the approved disposition into each task below. **Task 1 does not start until approved.**

---

## Task 0 findings — FOLDED + dispositions APPROVED (user, 2026-12-03)

BASE `b65c2378a` (rebased onto main `75182f2de`). Newest migration **0248**; **no migration** for any item. Full report in the workspace `task-0-report.md`. **Approved dispositions:**

- **Item 8 (soft-deleted nsfile history): KEEP-AND-RECORD.** Kestra `getFileRevisions` 404s once the latest row is deleted (`NamespaceFileController.java:138-146`) but only soft-flags it and keeps the data. egret's visible history is ruling R1 (W9b) — non-destructive, audit/restore value; Kestra is not a bug. **Build = a pinning test (if not already present from R1) + the §8 record.** egret seam: `storage/nsfiles/store.rs` `revisions`/`resolve(Revision)`.
- **Item 9a (window cascade on listener delete): KEEP-AND-RECORD.** Kestra does no cleanup → the window row is orphaned (a re-created flow can inherit stale results until expiry). egret's FK cascade (migration 0158) is safe. **Build = pinning test (if not present from D1) + §8 record.**
- **Item 9b (expired window + pending event): KEEP-AND-RECORD.** Kestra ignores the event (`isValid` false → `process` null) and purges tenant-wide after every `dependsOn` eval (`FlowTriggerService.java:153-154`) — so whether the first post-expiry event is lost depends on unrelated traffic (nondeterministic). egret replaces the window and counts the event (`triggers/.../process.rs:1365-1385`). **Build = pinning test + §8 record.**
- **Item 12 (kill terminal exec, no live afterExecution): ALIGN, cascade-aware.** Kestra returns 409 ONLY when `isOnKillCascade=false` (`ExecutionController.java:1757`); the default `cascade=true` is accepted (200, execution unchanged) and the kill cascades to still-live subflow/loop descendants (`ExecutionKilledExecutionMessageHandler`). egret returns 409 regardless (`worker/kill.rs:275-277`, `routes.rs:7094`). **Build (the only real code):** terminal + `cascade=false` stays 409; terminal + `cascade=true` → **202 Accepted, state untouched, live descendants killed**; the §3.1 afterExecution/paused carve-outs are UNTOUCHED. Needs an `openapi.json`/`gen:api` regen (the 409/202 response descriptions, `routes.rs:7133-7138`). **Confirm egret's cascade param + descendant-kill machinery first; if egret lacks a cascade flag on the kill route, add it mirroring Kestra's `isOnKillCascade`.** The plan's premise ("Kestra answers 409 in every case") was WRONG — it's conditional on cascade (already in kill-and-exit spec D3).

**Order:** T-align item 12 first (the substantive code), then the keep-and-record pins for 8/9a/9b, then bookkeeping. Each KEEP item: verify a test pins egret's deliberate behaviour (add one if the R1/D1 ruling left none), no behaviour change.

---

## Task 1: Item 8 — soft-deleted namespace-file history

**Files:** the nsfiles delete/history path (Task 0) + its test harness.

**Interfaces:** Consumes Task 0's disposition for item 8. Produces the decided behaviour (history hidden/purged on delete, or retained-by-design) + its test.

- [ ] **Step 1: Write the failing test.** Assert the **approved** behaviour — align: a soft-deleted file's history is no longer visible on read (matching Kestra); keep: the history is still visible and that is asserted as intentional.
- [ ] **Step 2: Run it to verify it fails** (align) / documents current behaviour (keep).
- [ ] **Step 3: Implement** — align: change the delete/history-read path so a soft-deleted file's history follows Kestra; keep: no behaviour change (the test pins the deliberate divergence).
- [ ] **Step 4: Run the test to verify it passes.**
- [ ] **Step 5: Regenerate OpenAPI** if the read is a route (Task 0); otherwise skip.
- [ ] **Step 6: Gates** — `cargo fmt`/`clippy -D`/`check`; the nsfiles + ratchet suites.
- [ ] **Step 7 (controller commits).** `feat(workflow): align soft-deleted nsfile history with Kestra (#20)` (align) / `test(workflow): record soft-deleted nsfile history as a deliberate divergence (#20)` (keep).

---

## Task 2: Item 9 — flow-trigger windows (two sub-behaviours)

**Files:** the flow-trigger window/listener engine (Task 0) + its test harness.

**Interfaces:** Consumes Task 0's disposition for each of item 9's two sub-behaviours (listener-delete cascade; expired-window event handling). Produces each decided behaviour + its test.

- [ ] **Step 1: Write the failing test(s)** — one per sub-behaviour, asserting the approved behaviour: (a) windows on listener delete (cascade vs Kestra's handling); (b) an expired window with a pending event (replaced/carried vs dropped).
- [ ] **Step 2: Run them to verify they fail / document current.**
- [ ] **Step 3: Implement** each sub-behaviour to its approved disposition (align → match Kestra; keep → unchanged, test pins the divergence).
- [ ] **Step 4: Run the tests to verify they pass.**
- [ ] **Step 5: Gates** — `cargo fmt`/`clippy -D`/`check`; the trigger + ratchet suites.
- [ ] **Step 6 (controller commits).** `feat(workflow): align flow-trigger window handling with Kestra (#20)` / `test(workflow): record flow-trigger window divergence(s) (#20)`, per the dispositions.

---

## Task 3: Item 12 — kill on a terminal execution

**Files:** the execution-kill handler + `routes.rs` (Task 0) + the kill test harness.

**Interfaces:** Consumes Task 0's disposition for item 12. Produces the decided kill-on-terminal response; the §3.1 afterExecution/paused carve-outs stay untouched.

- [ ] **Step 1: Write the failing route test.** Assert the **approved** response for killing a terminal execution **with no live `afterExecution:` run** — align: Kestra's code (e.g. 200/204/no-op); keep: 409 asserted as intentional. Add a test that the §3.1 carve-outs (terminal + live afterExecution → accept; paused → kill without worker) are unchanged.
- [ ] **Step 2: Run them to verify they fail / document current.**
- [ ] **Step 3: Implement** — align: change only the bare terminal-no-afterExecution kill response to Kestra's; keep: unchanged. Do NOT touch the §3.1 carve-outs.
- [ ] **Step 4: Run the tests to verify they pass.**
- [ ] **Step 5: Regenerate OpenAPI** (the kill is a route): `gen:api`; commit `openapi.json` + client; distinct `operation_id`.
- [ ] **Step 6: Gates** — `cargo fmt`/`clippy -D`/`check`; `--test routes --test execution_timestamps` + the ratchet.
- [ ] **Step 7 (controller commits).** `feat(workflow): align kill-on-terminal-execution response with Kestra (#20)` / `test(workflow): record kill-on-terminal 409 as a deliberate divergence (#20)`.

---

## Task 4: Bookkeeping (docs-only)

**Files:** `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`.

- [ ] **Step 1: Appendix B §8.** Update entries 8, 9, 12 from the 2026-10-18 bare record to a *decided* outcome (aligned, or kept-with-reason + reason), mirroring the existing "Closed, 2026-10-26 (item 15)" note (leave the original record line, add the decided note).
- [ ] **Step 2: #20 row.** Mark done, naming each item's disposition. If the ratchet changed, update the number.
- [ ] **Step 3: Gate + commit.** `cargo check -p egret-workflow`. Commit: `docs(workflow): record #20 divergence dispositions in roadmap (#20)`.

---

## Whole-branch review + finish

After the last task, dispatch the whole-branch review (most capable model). On MERGEABLE: controller opens the PR (`feat(workflow): remaining non-security divergences [#20]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval.

---

## Self-review (writing-plans)

- **Spec coverage:** §2 (measurement + disposition gate)→Task 0 (+ the Global Constraints gate); §3 (each item's build to its disposition)→Tasks 1–3; §4 (error/ratchet/§3.1 untouched)→Global Constraints + Task 3 Step 1; §5 (testing)→each task's test + gates; §6 (risks: judgment call, item 9 split, coupling, §3.1 overlap)→Global Constraints + Task 0; §7 (bookkeeping)→Task 4. No gap.
- **Type consistency:** "disposition" (align / keep-and-record) defined once (Task 0) and consumed by each task; the §3.1 carve-out exclusion stated once (Global Constraints) and applied in Task 3; the ratchet number referenced consistently (confirmed live in Task 0, updated in Task 4 if changed).
- **Placeholder scan:** the per-item build is **parameterized by Task 0's measurement + the user-approval gate** — this is the approved measure-then-decide design, not an unfilled TODO. Each task carries both branches (align / keep) concretely with its commit message, test, and the exact seam from Task 0. No vague "fix the divergence" steps.
