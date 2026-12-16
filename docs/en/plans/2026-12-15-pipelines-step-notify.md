# Pipeline `notify` step: Slack and webhook (R1.5 G12, PR 21) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pipeline `notify` step can post to a Slack channel through the workspace's Slack app, or POST a fixed, optionally signed JSON body to an https webhook through the egress guard, when the run ends (`when: failure | success | always`).

**Architecture:**
- Contract: the `notify` params table in the spec's **Shared format** (no new route, no migration). Pure checks in `pipeline_spec.rs`; workspace checks in `step_issues.rs` and `pipeline_api.rs`; plan in `pipeline_run.rs`.
- Settlement stays in `JobRunner::notify_steps` (`egret-dbt/src/job_runner.rs`): it builds a `StepDestination` (new, `pipeline_notify.rs`), rechecks `workflow:use_secrets`, reads the signing secret and calls a new `RunNotifier::send_step`.
- Transport in `egret-bin/src/dbt_notify.rs` (`DbtNotifier`): Slack through `egret_automation::deliver::slack`, webhook through a new `egret_automation::deliver::webhook::deliver_body` (egress guard, no redirects, HMAC).
- Frontend: `NotifyFields` in the pipeline editor.

**Tech Stack:** Rust (serde_json, url, sqlx tests, egret-egress, hmac via egret-automation), React/TS (vitest, Testing Library), orval.

**Spec:** `docs/en/specs/2026-12-15-pipelines-step-notify-design.md`. The **Shared format**, **Validation**, **Run-time behaviour and errors** and **Never leaves the process** sections are binding. Copy messages and codes verbatim.

## Global Constraints

- No migration, no new route, no new permission. `job_run_steps.error` already exists (migration 0291).
- Never in an audit row, a log line, a step error or a `Debug` print: the webhook URL, the Slack channel, the Slack token, the secret's value, the receiver's or Slack's answer. Codes only (spec table).
- The Slack endpoint stays the constant in `deliver/slack.rs`. A pipeline never uses a per-recipient (legacy) Slack token: only `SlackConfigRepo::resolve_token`.
- Webhooks: `https://` only, `egret_egress::send` with `max_redirects: 0`, `follow_redirects: false`, 10 s. Never a bare `reqwest::Client` for a user URL.
- `notify` is still not an engine kind; `step_exec::available`/`requires` do not change.
- Conventional Commits. No push, no PR, no issue closing (Lead does those).
- Build and test:
  - wrap heavy commands as `systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- …`;
  - set `CARGO_BUILD_JOBS=8` and a `CARGO_TARGET_DIR` under `/home`; prefix commands with `rtk`;
  - only one bot builds Rust at a time (check `pgrep -a rustc` first and wait);
  - DB tests use your own fresh Postgres container (`egret`/`egret`, port of your choice). Remove it at the end.
  - Example: `CARGO_BUILD_JOBS=8 CARGO_TARGET_DIR=/home/$USER/.cache/egret-target systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- rtk cargo nextest run -p egret-dbt --lib pipeline_spec`
- Every task is TDD: write the failing test, watch it fail, implement, watch it pass, then run the mutations. Each task also needs **at least 2 mutations you invent yourself**, beyond the ones listed, and a report of whether the tests caught them.
- QA reviews after every task. Stop after each task's commit and report. Do not start the next task until Lead says so.

## Security flags

- **Task 3 needs Sonnet** (not DeepSeek): it opens a workspace secret after a run-time permission recheck and decides what reaches the notifier, the audit and the step row.
- **Task 4** (SSRF, the Slack token, HMAC) reuses guarded functions only; DeepSeek may do it, but QA does a security review before approval (checklist in the task).
- **Task 2** adds the validate-time SSRF and permission findings; QA checks that a finding never prints the full URL beyond what the guard already prints for `http.request`.

## Review Focus

1. A webhook to `http://`, to a private address, or one that answers 302 never delivers. Tasks 1, 2, 4.
2. The secret is opened only after `may_use_secrets` is true at send time; its value appears nowhere but the HMAC. Task 3.
3. The URL and channel never reach the audit, the log or `job_run_steps.error`. Tasks 3, 4.
4. Existing email notify files and runs behave exactly as before (same tests green, same messages). Tasks 1, 3.
5. `when: success` sends only on success; a cancelled run sends nothing on any channel. Task 3.

---

### Task 1: Contract and pure validation

**Owner:** Egret Backend DS. **Files:**
- Modify: `crates/egret-dbt-api/src/pipeline.rs`:
  - `issue_codes` (~:20-80): add `pub const SLACK_NOT_CONFIGURED: &str = "slack_not_configured";` with a doc comment ("Warning: a `notify` step on `slack` and the workspace has no Slack app"). Extend the doc comments of `HOST_NOT_ALLOWED` and `SECRET_NOT_PERMITTED` with "or a `notify` webhook".
  - `DbtPipelineStepDto` doc comment (~:441-444): replace the `notify` part with the text in the spec's **OpenAPI contract changes** item 1.
- Modify: `crates/egret-dbt/src/pipeline_spec.rs`:
  - the final `else` branch of the per-step loop (the `notify` branch, starts ~:672, after the `wait_asset` branch). Keep the existing message-length, missing-channel and email-`to` checks and their codes. Add the rules of the spec's **Pure** table in this order: channel value, cross-channel keys, `when`, then per channel (`to` for slack; `url` then `secret` for webhook), then the `{{` rule for `to`/`url`/`secret`, then `message` holding `secret()` (use `crate::pipeline_template::holds_secret_call`).
  - Put the small parsers in `crates/egret-dbt/src/pipeline_notify.rs` (pure, public, unit-tested there): `pub fn slack_channel_ok(&str) -> bool`, `pub fn secret_name_ok(&str) -> bool`, `pub fn webhook_url_problem(&str) -> Option<(&'static str /*code*/, &'static str /*message*/)>` (https, parses with `url::Url`, no username/password, ≤ 2048, no `{{`).
  - the `notify` entry of the step-types list (~:1005-1020): replace its schema with the exact JSON in the spec.
  - `pipeline_notify::should_send` (`pipeline_notify.rs` ~:100): `Success => when == "always" || when == "success"`.
- Regenerate: `openapi.json` (`cargo run -q -p egret-bin --bin egret -- openapi > openapi.json`) and `frontend/src/api/generated/**` (`cd frontend && npm run gen:api`, never bare `orval`; includes `generated.digest.json`).

**Edge cases the tests must cover** (`pipeline_spec.rs` `mod tests`, next to `notify_steps_recipients_and_messages_are_limited` ~:1341; extend the `notify_step` helper ~:1328 or add `notify_params(Value)`):
- Every row of the **Pure** table: one failing input each, asserting `path`, `code` and the exact message.
- Accepted: slack `to` = `#data-alerts`, `data-alerts`, `C0123ABCD9`, ` #ops ` (trimmed); webhook `url` = `https://hooks.example.com/x?y=1`; `secret` = `PAGER_KEY`; `when` = `success`.
- Refused slack `to`: `""`, `"#"`, `"#Data"` (upper case), `"#a b"`, 81-char name, `"@user"`, `"{{ params.ch }}"`.
- Refused `url`: `http://hooks.example.com`, `ftp://x`, `https://`, `https://u:p@h.test/`, `https://h.test/{{ ds }}`, `https://h.test/{{ secret('K') }}`, 2049 chars.
- Refused `secret`: `""`, `"a b"`, `"{{x}}"`, 129 chars, `"it's"`.
- `message: "token {{ secret('K') }}"` → refused; `message: "for {{ ds }}"` on a partitioned pipeline → accepted.
- Cross-channel: `url` on slack, `secret` on email, `to` on webhook → each refused with its key in the message.
- `channel: "teams"` → `param_invalid` at validate (before this PR it passed).
- Unchanged: an existing email notify with `to` and `when: always` gives no new finding (regression). `MAX_NOTIFY_STEPS` still counts slack and webhook steps (6 mixed steps → `limit_exceeded`).
- `should_send`: `("success", Success)` true, `("success", Error)` false, `("success", Cancelled)` false; existing cases unchanged.
- Step-types: the `notify` entry's `params_schema.properties.channel.enum == ["email","slack","webhook"]`, and `when.enum` holds `success` (extend the step-types test ~:1737).

- [ ] **Step 1: Write the failing tests.** **Step 2:** `rtk cargo nextest run -p egret-dbt --lib pipeline_spec pipeline_notify`, expect FAIL.
- [ ] **Step 3: Implement. Step 4:** run again, expect PASS. Then regenerate and run `rtk cargo nextest run -p egret-server committed_openapi_json_is_current generated_client_was_emitted`.
- [ ] **Step 5: Mutations** (restore after each):
  - accept `http://` in `webhook_url_problem` → red;
  - drop the cross-channel key check → red;
  - drop the `{{` rule for `to` → red;
  - make `should_send("success", Error)` true → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(dbt): notify step params for slack and webhook (G12)`. Report the SHA. **Frontend DS starts from this commit.**

### Task 2: Workspace checks at validate and release, and the plan

**Owner:** Egret Backend DS (QA security look at the findings). **Files:**
- Modify: `crates/egret-dbt/src/step_issues.rs` `kind_issues` (~:20). Today it skips every step but `HttpRequest | WaitHttp`. Add a branch for `DbtStepType::Notify` with `params.channel == "webhook"`:
  - `url` that `webhook_url_problem` accepts → `egret_egress::vet(url, &st.egress_policy, &*st.resolver)`; on `Err(e)` push `host_not_allowed` on `params.url`, `format!("the host is not allowed: {e}")`.
  - `params.secret` present → the same cached `may_use_secrets` PDP check as http; refused → `secret_not_permitted` on `params.secret`, `calling secret() needs workflow:use_secrets`.
- Add: `pub async fn slack_warnings(db: &egret_metastore::Db, workspace: Uuid, spec: &DbtPipelineSpec) -> Vec<DbtPipelineIssue>` in `crates/egret-dbt/src/pipeline_notify.rs`. One query `SELECT EXISTS (SELECT 1 FROM automation.slack_config WHERE workspace_id = $1)`, run only when the spec has a slack step. One `slack_not_configured` warning per slack step on `params.to`, message verbatim from the spec. A query error gives no warning (log at `debug`).
- Modify: `crates/egret-dbt/src/pipeline_api.rs` validate handler (~:181-183): `out.warnings.extend(crate::pipeline_notify::slack_warnings(&st.jobs.repo.db(), ctx.workspace_id.0, &spec).await)`. **Not** in `release_api.rs` (a warning does not block a release).
- Modify: `crates/egret-dbt/src/pipeline_run.rs`, the `DbtStepType::Notify` block (~:277-305). Replace the "only email" refusal:
  - read `channel` from the **raw** `step.params` (not the rendered `sp`) for the `{{` checks;
  - `email`: unchanged; `slack`: `to` must pass `slack_channel_ok`; `webhook`: `webhook_url_problem(url).is_none()` and, if present, `secret_name_ok(secret)`; any `{{` in raw `to`/`url`/`secret` → `refuse(DbtHttpError::PipelineInvalid)`; another channel → `refuse(DbtHttpError::KindNotSupported)`;
  - `when`: accept `success` too;
  - `command: format!("notify {channel}")`; `params`: email `{channel,to,when,message}`, slack `{channel,to,when,message}`, webhook `{channel,url,secret,when,message}` (`secret` the name, `message` from the rendered `sp`).

**Edge cases the tests must cover:**
- `crates/egret-dbt/tests/pipeline_flows.rs`, next to `http_steps_are_checked_for_the_host_and_for_secret_permission_at_validate` (~:4211; reuse `validate_http`'s pattern):
  - webhook to `https://127.0.0.1/x` → `host_not_allowed` at validate **and** in the release's `errors`;
  - webhook with `secret` by a caller without `workflow:use_secrets` → `secret_not_permitted`; with it → none;
  - webhook to a public test host (resolver stub, as the http test does) without `secret` → no finding;
  - slack step, no `automation.slack_config` row → one `slack_not_configured` **warning**, `errors` empty; with a row (insert a vault secret + row as `SlackConfigRepo` would, or insert directly) → no warning;
  - a pipeline with no slack step makes no slack query (assert via no warning plus a spec with only email; optional).
- `crates/egret-dbt/src/pipeline_run.rs` `mod tests` (follow `a_planned_http_url_holds_the_rendered_value` ~:932):
  - slack step plans as `notify slack` with `to` kept and `message` rendered (`{{ ds }}` → date);
  - webhook step plans with `secret` = the name, not a value;
  - `channel: teams` → `KindNotSupported`; webhook `http://` → `PipelineInvalid`; raw `to: "{{ params.c }}"` → `PipelineInvalid` even though rendering would succeed;
  - `when: success` plans; `when: sometimes` → `PipelineInvalid`.
- Route level: `POST …/pipelines/{name}/runs` with a slack step answers `202` (it answered `400 kind_not_supported` before). Put it in `crates/egret-dbt/tests/pipeline_run_now.rs`.

- [ ] **Steps 1–4** TDD. Commands: `rtk cargo nextest run -p egret-dbt --lib pipeline_run` and `rtk cargo nextest run -p egret-dbt --test pipeline_flows --test pipeline_run_now` (wrapped).
- [ ] **Step 5: Mutations:**
  - skip `vet` for notify webhooks → red;
  - check `{{` on the rendered `sp` instead of raw params → red;
  - add `slack_warnings` to `release_api.rs` as errors → the release test goes red;
  - map an unknown channel to `PipelineInvalid` → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(dbt): check notify webhooks and slack at validate, plan slack and webhook steps (G12)`.

### Task 3: Settle slack and webhook steps when the run ends

**Owner:** **Sonnet** (secret and permission path). **Files:**
- Modify: `crates/egret-dbt/src/pipeline_notify.rs`:
  - `notify_code`: add `SLACK_UNAVAILABLE`, `SLACK_REJECTED`, `HOST_NOT_ALLOWED`, `WEBHOOK_STATUS`, `SECRET_NOT_PERMITTED`, `SECRET_NOT_FOUND` (strings as in the spec) and make `of()` pass each through; anything else stays `send_failed`.
  - `pub enum StepDestination { Email { address: String }, Slack { channel: String }, Webhook { url: String, signing_key: Option<String> } }` with a **hand-written** `Debug` that prints the variant and `signing_key: Some(<redacted>)`/`None`, and no URL or channel (`url: <redacted>`).
  - `pub fn destination_key(&StepDestination) -> String`: `email:<lower>`, `slack:<lower channel without #>`, `webhook:<url as written>` (dedupe).
- Modify: `crates/egret-dbt/src/job_runner.rs`:
  - `RunNotice` (~:358): add `pub step: Option<String>` (the notify step id; `None` for job notifications). Update both constructors.
  - `RunNotifier` (~:377): add `async fn send_step(&self, workspace: Uuid, dest: &StepDestination, notice: &RunNotice) -> Result<(), String>` with a default body: `Email` → `self.send(workspace, &DbtNotifyTarget{kind: Email, target: address}, notice)`; others → `Err(notify_code::SEND_FAILED.into())`.
  - `JobRunner`: field `notify_access: Option<(Arc<dyn StepAccess>, Arc<dyn StepSecrets>)>` and builder `pub fn with_notify_access(self, access, secrets) -> Self` (next to `with_notifier` ~:523).
  - `notify_steps` (~:843-935): per notify step, after `should_send`: build the destination by channel. Email path unchanged except it goes through `send_step`. Webhook with `secret`: build a `StepCtx` from `plan` (`workspace_id`, `environment_id`, `release_id`, `run_as_principal`, `step_id`, `attempt: 1`, `params`, `timeout: NOTIFY_TIMEOUT`); no `notify_access` → `SECRET_NOT_PERMITTED`; `!access.may_use_secrets(&ctx)` → `SECRET_NOT_PERMITTED` **before** `secrets.value`; `None` value → `SECRET_NOT_FOUND`. Replace `told: HashSet` keys with `destination_key`. Audit `kind` = the channel string.
- Modify: `crates/egret-dbt/src/run_store.rs` `step_notified` (~:917): signature `step_notified(run, idx, outcome: Result<(), &str>)`; on `Err(code)` also `SET error = $4`; on `Ok` `error = NULL`.
- Modify: `crates/egret-bin/src/main.rs` (~:4335): `.with_notify_access(Arc::new(PdpStepAccess{pdp, db}), Arc::new(workspace_secrets.clone()))`.
- Modify: `crates/egret-dbt/tests/common/mod.rs` `MailRecorder` (~:400): override `send_step`, push `(workspace, format!("{dest:?}"), destination_key(dest), notice.status, notice.step, signing_key.is_some())` to a new static `STEP_SENT`; return `Err("receiver said: <url>")` for a URL containing `broken` (to prove it never reaches a log or the audit). Give it a fake `StepAccess`/`StepSecrets` the tests can flip.

**Edge cases the tests must cover** (`crates/egret-dbt/tests/pipeline_flows.rs`, next to `a_notify_step_emails_when_the_run_ends` ~:880 and `a_failed_notification_leaves_a_code_in_the_log_and_never_the_address` ~:1071):
- slack `when: failure` on a failing run → one `send_step` Slack; the step row `success`, `error` NULL; on a successful run → nothing, row `cancelled`.
- `when: success`: sends on success only; `when: always`: on success, error and timed_out; a cancelled run: no channel sends.
- webhook with `secret`, access true, secret exists → `signing_key.is_some()`; the planned `job_run_steps.params.secret` is the **name**.
- access false → step `error`, `error = 'secret_not_permitted'`, and the fake `StepSecrets` was **never called** (count 0).
- no `with_notify_access` → `secret_not_permitted`.
- secret missing → `secret_not_found`.
- receiver error mentioning the URL → step `error = 'send_failed'`; neither the audit rows (`dbt.run.notify_failed`) nor the captured log contain the URL or the channel (`captured_log()` and `notify_failed_details`, as the test at ~:1071 does).
- two slack steps to `#Ops` and `ops` → one send, both rows `success`; two webhooks with different URLs → two sends.
- a notifier that sleeps past `NOTIFY_TIMEOUT` (use `tokio::time::pause` as existing tests do, or a 25 s sleep fake) → `send_failed`, the run's status unchanged.
- the run's status and error are unchanged whatever the notify result (assert `job_runs.status`).
- Unit (`pipeline_notify.rs`): `format!("{:?}", StepDestination::Webhook{url:"https://h.test/T0K3N".into(), signing_key: Some("s3cr3t".into())})` contains neither `s3cr3t` nor `T0K3N`; `notify_code::of("webhook_status") == "webhook_status"`, `of("Slack said channel_not_found") == "send_failed"`.
- Existing email tests (`a_notify_step_runs_after_a_failure…`, `a_person_named_by_several_notify_steps_is_told_once`, `p3_jobs_e2e::m3_a_finished_run_notifies_its_targets`) stay green unchanged.

- [ ] **Steps 1–4** TDD. Commands: `rtk cargo nextest run -p egret-dbt --lib pipeline_notify` and `rtk cargo nextest run -p egret-dbt --test pipeline_flows --test p3_jobs_e2e` (wrapped).
- [ ] **Step 5: Mutations:**
  - read the secret before `may_use_secrets` → the "never called" test goes red;
  - `#[derive(Debug)]` on `StepDestination` → red;
  - put `url` in the `notify_failed` audit JSON → red;
  - dedupe slack case-sensitively → red;
  - `with_notify_access` missing treated as allowed → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(dbt): settle slack and webhook notify steps when the run ends (G12)`.

### Task 4: Slack and webhook transport

**Owner:** Egret Backend DS, then QA security review. **Files:**
- Modify: `crates/egret-automation/src/deliver/webhook.rs`: extract the body of `deliver` into `pub async fn deliver_body(url: &str, secret: Option<&str>, body: Vec<u8>, policy: &SsrfPolicy, resolver: &dyn Resolver) -> Result<(), WebhookError>`; `deliver` serializes its payload and calls it. Behaviour of `deliver` unchanged.
- Modify: `crates/egret-bin/src/dbt_notify.rs`:
  - `DbtNotifier` gets `slack_tokens: Arc<dyn SlackTokens>` and `slack: Arc<dyn SlackSender>`. Define both traits in this file: `SlackTokens::token(ws) -> Option<String>` (impl for `SlackConfigRepo` via `resolve_token`) and `SlackSender::post(token, channel, text) -> Result<(), SlackError>` (impl `RealSlack` calling `deliver::slack::deliver`). They exist so the Slack branch is testable without slack.com.
  - `impl RunNotifier for DbtNotifier`: implement `send_step`:
    - `Email` → existing email code (move it into a helper shared with `send`);
    - `Slack` → token or `slack_unavailable`; text = `text(notice)`; any `SlackError` → `slack_rejected` (`Status`, `Rejected`) or `send_failed` (`Transport`);
    - `Webhook` → `https://` prefix check (else `host_not_allowed`), body = `pipeline_webhook_body(notice)` (new fn, exact field names from the spec), `deliver_body(url, signing_key, body, &self.policy, &*self.resolver)`; map `WebhookError::Destination` → `host_not_allowed`, `Status` → `webhook_status`, `Transport` → `send_failed`.
  - Never format a `SlackError`/`WebhookError`/reqwest error into the returned string.
- Modify: `crates/egret-bin/src/main.rs` (~:4335): fill the two new fields (`SlackConfigRepo::new(db.clone(), secrets.clone())`, `RealSlack`).

**Edge cases the tests must cover** (`dbt_notify.rs` `#[cfg(test)] mod tests`, tokio tests; webhook receiver like `fake_webhook_receiver` in `crates/egret-automation/tests/tick_end_to_end.rs` ~:143, with `SsrfPolicy{allow_hosts: vec!["127.0.0.1".into()]}` — read `guard.rs` ~:77 for the exact allowlist form):
- `pipeline_webhook_body` keys are exactly `event, pipeline, step, run_id, status, message, error` (compare the parsed `Value` with a literal).
- Webhook signed: the receiver's `X-Egret-Signature` equals `webhook::sign(key, received_body)`; unsigned: no such header.
- Receiver answers 500 → `webhook_status`; answers 302 with `Location` → `webhook_status`, and the `Location` target receives nothing.
- `http://127.0.0.1:<port>` → `host_not_allowed`, nothing received.
- Private address not on the allowlist (`https://10.0.0.1/` via a stub resolver, as `webhook.rs` ~:71) → `host_not_allowed`, no connection.
- Slack: no token → `slack_unavailable` and `SlackSender` not called; `Rejected("channel_not_found")` → `slack_rejected` and the returned string does not contain `channel_not_found`; `Ok` → `Ok`, the sender got the channel and a text containing the message, the run id and not the token.
- Returned error strings for every failing case are one of the spec codes (assert against the list).
- `crates/egret-automation` webhook tests still pass (`deliver` unchanged).

**QA security checklist:** no new `reqwest::Client` for a user URL; `max_redirects: 0`; the Slack token is not logged and not in any `Err`; `pipeline_webhook_body` never includes params other than the spec's fields (no `url`, no `secret`).

- [ ] **Steps 1–4** TDD. Commands: `rtk cargo nextest run -p egret-bin --lib dbt_notify` and `rtk cargo nextest run -p egret-automation deliver` (wrapped).
- [ ] **Step 5: Mutations:**
  - `follow_redirects: true` / `max_redirects: 5` in `deliver_body` → the 302 test goes red;
  - drop the signature header → red;
  - return `format!("{e}")` for `Rejected` → red;
  - rename `run_id` to `run` in the body → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(bin): deliver pipeline notify steps to slack and webhooks (G12)`.

### Task 5: Frontend: the notify form

**Owner:** Egret Frontend DS. Start from the Task 1 commit on your own branch `feat/pipelines-step-notify-fe`. Read `frontend/AGENTS.md` and `docs/en/frontend-rules.md` first. **Files:**
- Create: `frontend/src/routes/dbt/pipelines/NotifyFields.tsx` (props: `params`, `locked`, `issues`, `ws`, `onParams(next)`).
- Modify: `frontend/src/routes/dbt/pipelines/PipelineEditorPage.tsx` (~:538-543): replace the `notify` block with `<NotifyFields …/>`.
- Modify: `frontend/src/routes/dbt/pipelines/editorModel.ts`: `stepSummary` notify line (~:35) and `newStep` default (~:54) → `{ channel: "email" }`. Add `export function setNotifyChannel(params, channel)` that keeps `message`/`when` and drops `to`/`url`/`secret`.
- Modify: `frontend/src/routes/dbt/pipelines/stepKinds.ts` `ENGINE_ISSUE_TEXT` (~:46):
  - `slack_not_configured: "This workspace has no Slack app yet. The step fails when it runs until an administrator sets one up in Settings, Notifications."`
  - `secret_not_permitted: "Using a secret needs the workflow:use_secrets permission."`
- Labels, exactly: **Channel** (options Email, Slack, Webhook), **To**, **Slack channel** (placeholder `#data-alerts`), **URL** (placeholder `https://hooks.example.com/…`), **Signing secret** (option None), **When** (On failure, On success, Always), **Message**.
- Signing secret: `useSecrets(ws)` names in a select; on error a text box with the hint "The name of a workspace secret."
- Field errors: show the server issue for `params.<key>` under that field with `issueText` (as the other fields do).
- Tests: `frontend/src/components/dbt/__tests__/PipelineEditor.test.tsx` (form; extend `fakePipelines.ts` step-types with the new notify schema) and `frontend/src/routes/dbt/pipelines/stepKinds.test.ts` (summary, `setNotifyChannel`).

**Edge cases the tests must cover:**
- A new notify step's body has `channel: "email"`.
- Slack: picking Slack shows **Slack channel**, hides **To**/**URL**/**Signing secret**; typing `#ops` sends `{channel:"slack", to:"#ops"}`.
- Switching email (with `to`) → webhook sends no `to` key; webhook (with `url`, `secret`) → slack sends no `url`/`secret` key; `message` and `when` survive both switches.
- Webhook with Signing secret None sends **no** `secret` key (not `""`, not `null`).
- `useSecrets` 403 → a text box; typing `PAGER_KEY` sends `secret: "PAGER_KEY"`.
- When: picking On success sends `when: "success"`; leaving the default sends no `when` key or `"failure"` (pick one, test it).
- `stepSummary`: `Slack #ops, on failure`; webhook `https://h.test/services/T0K3N` → `Webhook h.test, always` and the text does not contain `T0K3N`; email `Email ops@x.test, on success`.
- A `slack_not_configured` warning on `steps[0].params.to` shows its sentence under **Slack channel**; a `param_invalid` on `params.url` shows the server message under **URL**.
- Locked (released view) disables every field.
- Message counter: 2001 characters shows the limit in plain words.

- [ ] **Steps 1–4** TDD. Commands (from `frontend/`):
  - `npx vitest run src/components/dbt/__tests__/PipelineEditor.test.tsx src/routes/dbt/pipelines`;
  - gate (FE-TEST-4): `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`.
- [ ] **Step 5: Mutations:**
  - keep `to` when switching to webhook → red;
  - send `secret: ""` for None → red;
  - show the full URL in `stepSummary` → red;
  - default the new step to `{channel: ""}` → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(frontend): slack and webhook notify steps in the pipeline editor (G12)`.

### Task 6: Docs and screenshot

**Owner:** Egret Frontend DS, after Task 5 has QA approval. In egret-data/docs, branch `docs/pipelines-step-notify` from `origin/main`:
- `platform/explore/dbt-studio/pipelines.md`:
  - intro (~line 10): "`notify` steps by email" → by email, Slack or webhook;
  - editor sentence (~line 79): the notify fields;
  - run start (~line 214): only an unknown channel is `400 kind_not_supported`;
  - **Notifications** section (~line 303): the channels table (from the spec's Shared format), the Slack app requirement and the `slack_not_configured` warning, the webhook body and how to verify `X-Egret-Signature`, `when: success`, the per-step error codes table, "never logged" list, and "do not paste a webhook URL that is itself a credential; use `channel: slack`";
- `platform/workspace-settings/notifications.md`: one line, pipeline Slack steps use this app;
- `platform/reference/rest-api/dbt.md`: notify params, `slack_not_configured`, the webhook body;
- screenshot `static/img/platform/dbt-studio/pipeline-notify-webhook-light.png` of the editor with a webhook step selected (light theme, the repo's Playwright screenshot pattern).

- [ ] Commit `docs(pipelines): slack and webhook notify steps (G12)`. Run `npm run build` in the docs repo and report the result.

### Task 7: Whole-branch checks

**Owner:** Egret Backend DS, after Tasks 4 and 5 are approved and Lead has merged the FE branch into `feat/pipelines-step-notify`.
- [ ] `rtk cargo fmt --all -- --check`, then `rtk cargo clippy -p egret-dbt-api -p egret-dbt -p egret-automation -p egret-bin -p egret-server --all-targets -- -D warnings` (wrapped).
- [ ] `rtk cargo nextest run -p egret-dbt-api -p egret-dbt -p egret-automation -p egret-bin` plus `-p egret-server committed_openapi_json_is_current generated_client_was_emitted` (wrapped). Report the counts.
- [ ] `cd frontend && npm run lint && npx tsc -b && npm run test && npm run build`.
- [ ] Report to Lead:
  - every SHA (platform and docs);
  - the output lines of the commands above;
  - each mutation and its result;
  - anything not run, stated plainly;
  - `rtk gain`.
