# Workflow remaining non-security divergences — package #20 design

**Status:** approved 2026-12-02 (brainstorming). User decisions in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#20** ("Remaining non-security divergences", roadmap
line ~95). **Base:** fresh `main` (`9fa0e0de3`), independent of the #18/#19 lines. Task 0 records BASE.
The three items are Appendix B §8 deliberate-divergence entries **8, 9, 12**; measured against Kestra
`96893b589`. Touches three unrelated subsystems: namespace-file storage, the flow-trigger window/listener
engine, and execution-kill.

## 1. Goal

### 1.1 The three items (Appendix B §8)

1. **Item 8 — soft-deleted namespace-file history.** egret keeps a soft-deleted namespace file's revision
   history visible (W9b R1). Does Kestra hide it on delete?
2. **Item 9 — flow-trigger windows.** egret cascades flow-trigger windows on listener delete, and replaces
   an expired window rather than dropping the event (W13 spec:240,258). Two sub-behaviours; each measured
   against Kestra's `Flow`/`MultipleCondition`/window handling.
3. **Item 12 — kill on a terminal execution.** egret answers **409** when killing a terminal execution
   (note (c), roadmap line 176: now only a terminal execution with **no live `afterExecution:` run** — with
   one, the kill is accepted on purpose, §3.1; a paused execution is killed without a worker). Does Kestra
   answer 409, 200/204, or no-op?

### 1.2 The problem #20 solves

These three were parked in 2026-10-18 as recorded divergences without a decision. #20 closes them: for each,
**measure Kestra's actual behaviour and egret's current behaviour, then align egret to Kestra — unless the
measurement shows Kestra's behaviour is a bug**, in which case keep egret's and promote the §8 entry to a
*decided* deliberate divergence (with the reason). This is the roadmap's explicit escape hatch
("align with Kestra unless the spec shows Kestra's behaviour is a bug").

### 1.3 User decisions (2026-12-02)

- **One package**, one task per item (three unrelated subsystems; S each).
- **Measure-then-decide (disposition gate).** Task 0 measures Kestra + egret for all three and proposes a
  per-item disposition — **align** (change egret to match Kestra) or **keep-and-record** (Kestra is buggy;
  keep egret's, record the reason). **Before any implementation, the three proposed dispositions are
  presented to the user for approval** (the one judgment gate). Only then do the per-item tasks run, each
  building the approved disposition.
- **Record either way.** Whatever is decided for each item, the §8 entry is updated from a bare 2026-10-18
  record to a *decided* outcome (aligned, or kept-with-reason), and the roadmap #20 row is marked done.

### 1.4 Non-goals

- Any of the 13 other §8 items (all placed elsewhere — roadmap #20 row names where each lives).
- Security divergences (§3.1) — out of scope by definition; item 12's `afterExecution:` and paused-kill
  nuances are already decided in §3.1 and are NOT reopened.
- Frontend/UI, unless aligning an item strictly requires a UI change (unlikely; Task 0 says).

## 2. Measurement (Task 0, before any code)

Task 0 records BASE and, for **each** of the three items, pins:

### 2.1 Kestra's actual behaviour (`96893b589`)

- **Item 8:** how Kestra's namespace-file (Flow files / Storage) delete handles revision history — is a
  soft-deleted file's history still readable, or hidden/purged? The controller + repository path.
- **Item 9:** Kestra's flow-trigger window model — (a) what happens to in-flight `MultipleCondition`
  windows when a listener/triggering flow is deleted (cascade vs orphan), and (b) when a window expires
  with a pending event — is the event dropped, or carried into a replacement window? The
  `FlowTriggerService`/`MultipleConditionStorage` path.
- **Item 12:** Kestra's `ExecutionController` kill on a terminal (ended) execution — status code and effect
  (409? 200/204? no-op?), and the paused-execution kill path.

### 2.2 egret's current behaviour + seam

- **Item 8:** the namespace-file delete + history read path (the W9b code); where the history-visibility
  decision lives.
- **Item 9:** egret's flow-trigger window + listener-delete cascade (the W13 code at spec:240,258); the
  expired-window-replacement logic.
- **Item 12:** egret's kill handler (the 409 path); where "terminal + no live afterExecution run" is
  decided (§3.1 already carved out the afterExecution case).

### 2.3 Per-item disposition proposal

For each item, Task 0 proposes **align** or **keep-and-record**, with the Kestra-vs-egret evidence and a
one-line reason. **Output: the three dispositions, presented to the user for approval before Task 1**
(§1.3 gate). An "align" item becomes an implementation task; a "keep-and-record" item becomes a
recorded-divergence test + spec/roadmap note only.

### 2.4 Tests + migration

- The test harness for each area (executor/oracle ratchet; the namespace-file + trigger-window + kill
  route/unit tests). Confirm whether any alignment needs a migration (unlikely — these are
  behaviour/response changes over existing tables); if one does, number it above `main` AND open PRs.
- Confirm route-touching changes (item 12 is a route response; item 8 may be) need `openapi.json`/`gen:api`
  regen + `--test routes`.

## 3. Design

Each item is one task, built to its **approved disposition**:

- **Align:** change egret's behaviour/response to match Kestra; a test asserts the new behaviour (and, for
  a route, the new status code + openapi regen). Update the §8 entry to "aligned (#20)".
- **Keep-and-record:** add/keep a test that pins egret's deliberate behaviour as intentional; update the §8
  entry to a *decided* divergence with the reason (e.g. "kept: audit value" / "kept: Kestra drops the
  event, which loses work"). No behaviour change.

Concretely (disposition from Task 0, shapes illustrative):
- **Item 8** — align: hide a soft-deleted file's history on read (or purge); keep: audit/history retained,
  recorded.
- **Item 9** — align each sub-behaviour independently (cascade-on-delete; expired-window event handling);
  keep either if Kestra drops work.
- **Item 12** — align the kill-on-terminal response to Kestra's code; the §3.1 afterExecution/paused
  carve-outs stay as-is.

## 4. Error handling

- Item 12 is itself an error-response alignment (the kill status code); the §3.1 carve-outs (terminal +
  live afterExecution → accept; paused → kill without worker) are unchanged and must stay green.
- Any alignment must not regress the executor/oracle ratchet (301 / 25 / 25 / 0 at BASE — Task 0 confirms
  the live number) or the existing namespace-file / trigger / kill tests.

## 5. Testing

- Per item: a test asserting the approved behaviour (align → the Kestra-matched behaviour; keep → the
  recorded divergence). Item 12 (+ item 8 if a route) → `--test routes` + `openapi.json`/`gen:api` regen.
- Gates: `cargo fmt`/`clippy -D`/`check`; the scoped workflow suites incl. `--test routes --test
  execution_timestamps`; the executor/oracle ratchet unchanged (or improved, with the number updated);
  the egret-server openapi gate if a route changed.

## 6. Risks and known gaps

- **Disposition is a judgment call** — the whole package rests on Task 0 measuring Kestra correctly and the
  user approving the three dispositions. A wrong "align" would regress a deliberate egret improvement; the
  gate (§1.3) is the guard.
- **Item 9 is two sub-behaviours** — they may disposition differently (align one, keep the other); treat
  each independently.
- **Hidden coupling** — item 8/9 touch shared storage/trigger code; Task 0 checks an alignment doesn't
  break a neighbouring behaviour (the ratchet + targeted tests catch regressions).
- **§3.1 overlap for item 12** — do not reopen the afterExecution/paused carve-outs; only the bare
  terminal-no-afterExecution 409 is in scope.

## 7. Roadmap + divergence-record bookkeeping

- Appendix B §8 entries 8, 9, 12: updated from the 2026-10-18 bare record to a *decided* outcome (aligned,
  or kept-with-reason), like the "Closed, 2026-10-26 (item 15)" note already in §8.
- Roadmap #20 row: marked done, naming each item's disposition.

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement + disposition proposal.** BASE; §2.1 (Kestra per item), §2.2 (egret seam per
  item), §2.3 (the three dispositions → **user-approval gate**), §2.4 (tests + migration). Fold the
  approved dispositions into the plan before Task 1.
- **Task 1 — Item 8** (align or keep-and-record, per approval).
- **Task 2 — Item 9** (two sub-behaviours, each per approval).
- **Task 3 — Item 12** (align the kill-on-terminal response, or keep; §3.1 carve-outs untouched).
- **Task 4 — Bookkeeping** (§7: §8 entries + roadmap #20 row).
