# Workflow follow-ups cleanup ("Nhóm A") — design

**Status:** approved 2026-12-03. A batch of small, independent follow-ups left by the #18d-2b / #19 / #20
reviews (all merged). Each has a settled fix from its review — no new design, so this is a cleanup
sprint, not a feature. **Base:** fresh `main` (`0e2d77516`, after #20). Branch
`feat-workflow-followups-cleanup`.

## 1. Goal

Sweep the small review-deferred follow-ups into one package. Each item was explicitly left for later by a
whole-branch review with a known fix.

### 1.1 The items (user-approved batch)

1. **`secret()` in plugin-trigger properties** (was owed #18d-2c). Today a `kestra.<FQCN>` polling
   trigger's properties refuse `secret()` at save (`CODE_SECRET_OUTSIDE_PLUGIN_TASK`) — below the parity
   of plugin tasks / `http.Trigger`. The host already resolves secrets for a trigger (#18d-2a wires
   `rt.secrets` into `evaluate_trigger`), so the fix is to **lift the save-time refusal** for a served
   polling trigger's properties, mirroring the plugin-task secret whitelist. Refusing was the safe
   direction (no leak); aligning restores parity.
2. **Bulk-kill cascade-aware** (#20 follow-up). The single-execution kill is cascade-aware (#20 item 12),
   but the bulk-kill pre-flight (`kill_would_refuse`) still rejects terminal ids regardless of `cascade`.
   Thread `cascade` through the bulk path so a bulk kill of a terminal execution with `cascade=true`
   behaves like the single-kill (accept + cascade to live descendants), reusing the same machinery.
3. **Unloadable-row force-close honours cascade** (#20 follow-up). The force-close arm
   (`worker/kill.rs`) returns 409 for a terminal unloadable row regardless of `cascade`. Honour
   `cascade` there too where meaningful, or add a clear comment on why it cannot (its plan can't be
   enumerated). Decide in Task 0.
4. **`/source/replace/line`** (#19 follow-up). Kestra's `FlowController` has a line-level replace variant
   (`/source/replace/line`) egret did not implement. Add it, matching Kestra's shape, reusing #19's
   replace machinery (draft, re-parse, 7f all-or-nothing).
5. **Export binary openapi schema** (#19 follow-up). The export routes declare `body = Vec<u8>` → an
   integer-array openapi schema; a frontend blob download wants `format: binary`. Change the utoipa
   response to a binary schema (`body = String, format = Binary`, or an override) so the generated client
   types the zip response as a blob.
6. **Kestra `scope` / paging / `editable`** on search + replace (#19 follow-up). Add the Kestra `scope`
   param (and paging / the `editable` field) that #19 omitted, matching Kestra's `/source` shape.

### 1.2 Not in scope (recorded, deliberately left)

- **#19 search per-object read filter** — search matches `list_flows` (workspace-level read, no per-object
  filter). "Fixing" it would make search diverge from list (less consistent). **Leave; record only.**
- Nhóm B (M-sized): #19 zip import (needs the `zip` crate), #3 `jsonSchema`/FORM/REUSABLE_INPUTS, #4
  `egret.dataapi.call`/`report.run`/`run_as`/per-workspace egress allowlist — each its own package.
- Realtime plugin triggers (#18 future package); #17 extra script languages.

## 2. Measurement (Task 0)

Task 0 pins, with `file:line` (merges shifted the review line numbers):
- Item 1: the secret-use walk + whitelist (`spec/validate.rs` `require_secret_use` / `secret_findings`),
  where `CODE_SECRET_OUTSIDE_PLUGIN_TASK` is raised for a trigger's properties, and how plugin TASKS are
  whitelisted — so a served polling trigger's properties reuse the same allowance. Confirm the host
  actually injects the secret at `evaluate_trigger` time (18d-2a) so lifting the refusal is not a leak.
- Items 2+3: the bulk-kill pre-flight (`kill_would_refuse` / `kill_check`) + the single-kill cascade seam
  (`worker/kill.rs`, from #20 item 12) + the unloadable-row force-close arm; how to thread `cascade`.
- Item 4: Kestra `FlowController` `/source/replace/line` shape; #19's replace handler to reuse.
- Item 5: the export routes' utoipa response annotation; the binary-schema form that makes orval emit a
  blob.
- Item 6: Kestra `/source` `scope`/paging/`editable` shapes; #19's search/replace handlers.
- openapi/`gen:api` regen need (items 4, 5, 6 touch routes/schemas; 1 may); the test harnesses; no
  migration expected (confirm).

## 3. Design

Each item is one task, reusing the machinery the merged packages built:
- Item 1 — lift the save refusal for a served polling trigger's properties (a whitelist arm); a test that
  `secret()` in a `postgresql.Trigger` property now validates (and still a non-served/realtime one
  refuses). No behaviour change to plugin-task secret handling.
- Items 2+3 (one task, same `kill.rs`) — thread `cascade` through the bulk pre-flight so bulk matches
  single-kill; honour/comment the unloadable arm. Reuse the single-kill descendant-cascade.
- Item 4 — a `/source/replace/line` handler reusing #19's replace (draft + re-parse + 7f).
- Item 5 — the export binary-schema utoipa change + regen.
- Item 6 — `scope`/paging/`editable` on search + replace, matching Kestra.

## 4. Error handling / constraints

- No behaviour regression: items 2/3 must keep #20's single-kill behaviour + the §3.1 carve-outs; item 1
  must not weaken plugin-task secret handling or leak (the host injects, never renders into the pod
  spec); item 4 keeps the 7f all-or-nothing + draft-no-publish of #19 replace.
- Route/schema changes (4, 5, 6; maybe 1) need `openapi.json` + `gen:api` regen (stage the sibling
  `generated.digest.json` explicitly — it is NOT inside `generated/`) and `--test routes`.

## 5. Testing

Per item: a test asserting the new behaviour + its RBAC/refusal case; reuse the kill / routes / validate
harnesses. Gates: `cargo fmt`/`clippy -D`/`check`; the scoped workflow suites incl. `--test routes
--test execution_timestamps`; the egret-server openapi drift gate; the executor ratchet unchanged.

## 6. Bookkeeping

- Update the §8 / roadmap notes where an item closes a recorded follow-up (item 1 closes the #18d-2b
  `secret()`-in-trigger note; items 2/3 close the #20 bulk-kill follow-up). Record the deliberately-left
  search per-object filter.

## 7. Task decomposition

- **Task 0** — measurement (§2): pin every seam + the Kestra shapes + openapi/test needs.
- **Task 1** — `secret()` in plugin-trigger properties (lift the refusal).
- **Task 2** — bulk-kill cascade-aware + unloadable-row (both in `kill.rs`).
- **Task 3** — `/source/replace/line`.
- **Task 4** — export binary openapi schema.
- **Task 5** — Kestra `scope`/paging/`editable` on search + replace.
- **Task 6** — docs/bookkeeping (close the follow-up notes; record the left item).
