# Pipeline `notify` step: Slack and webhook (R1.5 G12, PR 21): design

Status: draft for Lead, 2026-12-15. Plan: `docs/en/plans/2026-12-15-pipelines-step-notify.md`.
Base: branch `feat/pipelines-step-notify`, cut from `fix/pipelines-step-http-runtime-perm-top` (1ed7b424, the unmerged R1.5 stack).

## Problem

A pipeline `notify` step only sends email (`crates/egret-dbt/src/pipeline_notify.rs`). A step with any
other `channel` passes validation and is then refused when a run starts (`400 kind_not_supported`,
`pipeline_run.rs` ~:277). Airflow users have `on_failure_callback` to Slack or to any HTTP endpoint.
Their alerts in Egret already reach Slack and webhooks (`egret-automation` `deliver/slack.rs`, `deliver/webhook.rs`),
but pipelines do not.

## Decision

`notify` gets two more channels, `slack` and `webhook`. They reuse what alert destinations use:

- **Slack** posts through the **workspace Slack app** (`automation.slack_config`, token in the vault,
  read only by `SlackConfigRepo::resolve_token`) with `deliver::slack::deliver`. The endpoint is the constant
  `https://slack.com/api/chat.postMessage`, so there is no user-chosen host and no SSRF question. The file names
  only a channel. A legacy per-recipient Slack token (alert schedules) is **never** used by a pipeline.
- **Webhook** posts a fixed JSON body through the egress guard (`egret_egress::send`: vetted, pinned addresses,
  no proxy, **no redirects**, 10 s), https only, optionally signed with `X-Egret-Signature`
  (HMAC-SHA256, hex, `deliver::webhook::sign`) using the value of a **workspace secret** named in the file.
  This is the alert webhook recipient (`{url, secret_id}`) expressed in pipeline-as-code terms: a URL and a
  secret *name*, because a file in git cannot hold a vault id or a value.

Alert destinations are not reusable objects today (each schedule embeds its own `recipients`), so "reuse"
means the same transports, the same workspace credential and the same guard, not a reference to a schedule.

Delivery stays where email is settled today: once, when the run ends (`JobRunner::notify_steps`), for both
runtimes (the engine runtime already returns `success`/"settled at the end of the run" for a `notify` step,
`job_runner_engine.rs` ~:127). A notification never changes the run's status.

`when` gains `success` (only on success) next to `failure` (default) and `always`.

## Shared format (fixed before Backend and Frontend start)

This section is the one both bots point to. The step stays `type: notify`; its `params` object is:

| key | email | slack | webhook | rule |
|---|---|---|---|---|
| `channel` | `"email"` | `"slack"` | `"webhook"` | required, exactly one of the three |
| `to` | required | required | **refused** | email: address or member user id (unchanged); slack: `#name` or channel id |
| `url` | refused | refused | required | `https://…`, at most 2048 chars, no userinfo, no `{{` |
| `secret` | refused | refused | optional | name of a workspace secret; signs the body |
| `message` | optional | optional | optional | at most 2000 chars; templates as today; no `secret()` |
| `when` | optional | optional | optional | `"failure"` (default) \| `"success"` \| `"always"` |

YAML examples:

```yaml
steps:
  - id: build
    type: dbt.build
  - id: tell_slack
    type: notify
    after: [build]
    params:
      channel: slack
      to: "#data-alerts"
      message: "daily_sales for {{ ds }}"
      when: failure
  - id: tell_pager
    type: notify
    after: [build]
    params:
      channel: webhook
      url: https://hooks.example.com/egret/daily
      secret: PAGER_SIGNING_KEY
      when: always
```

The same step as JSON in `DbtPipelineStepDto.params` (what the editor sends and `GET …/pipelines/{name}` returns):

```json
{ "channel": "webhook", "url": "https://hooks.example.com/egret/daily",
  "secret": "PAGER_SIGNING_KEY", "when": "always" }
```

Slack `to` grammar (after `trim`): either `#?[a-z0-9][a-z0-9._-]{0,79}` (a channel name, the `#` optional) or
`[CG][A-Z0-9]{8,20}` (a channel id). `secret` grammar: 1 to 128 chars, no whitespace, none of `{ } ' "`.

The webhook body. Field names are a contract (receivers parse them); build it with `serde_json::json!` from these
names, never by deriving from an internal type:

```json
{
  "event": "dbt.pipeline.finished",
  "pipeline": "daily_sales",
  "step": "tell_pager",
  "run_id": "6f3c…",
  "status": "success",
  "message": "daily_sales for 2026-12-15",
  "error": null
}
```

`status` is `success`, `error` or `timed_out`. `message` is the rendered message or `null`. `error` is the run's
one-line error (already scrubbed, as in email) or `null`. Header `Content-Type: application/json`; with `secret`,
`X-Egret-Signature: <hex HMAC-SHA256 of the exact body bytes>`.

The Slack text is the email body (`dbt_notify.rs` `text()`): `dbt pipeline: <name>\nstatus: <status>\nrun: <run id>\n`,
then the message line, then `error: …` when there is one.

Planned step (`dbt.job_run_steps`): `command` = `notify email` | `notify slack` | `notify webhook`; `params` holds the
keys of the table above as written (the `secret` **name**, never a value; `message` rendered).

The step-types list entry for `notify` (`GET /api/ws/{workspace}/dbt/pipelines/step-types`, `params_schema`), exact:

```json
{
  "type": "object",
  "required": ["channel"],
  "properties": {
    "channel": {"enum": ["email", "slack", "webhook"]},
    "to": {"type": "string",
           "description": "email: an address, or the id of a user who is a member of the workspace; slack: a channel, #name or its id"},
    "url": {"type": "string", "maxLength": 2048,
            "description": "webhook: an https address, written as it is (no variable, no secret)"},
    "secret": {"type": "string", "maxLength": 128,
               "description": "webhook: the name of a workspace secret that signs the body (X-Egret-Signature); the author needs workflow:use_secrets"},
    "message": {"type": "string", "maxLength": 2000},
    "when": {"enum": ["failure", "success", "always"], "default": "failure"}
  },
  "additionalProperties": false
}
```

## OpenAPI contract changes

No new route, no new schema, no migration. Two text changes regenerate `openapi.json` and the client:

1. `DbtPipelineStepDto` doc comment (`crates/egret-dbt-api/src/pipeline.rs` ~:441-444): the `notify` part becomes
   ``notify` `{channel "email"|"slack"|"webhook", to? (email, slack), url? and secret? (webhook), message?, when? "failure"|"success"|"always"}``.
2. New issue code const in `issue_codes` (same file): `SLACK_NOT_CONFIGURED = "slack_not_configured"`, a **warning**.
   The doc comments of `HOST_NOT_ALLOWED` and `SECRET_NOT_PERMITTED` add "or a `notify` webhook" (consts, not in openapi).

The `step-types` `params_schema` is runtime JSON, not an OpenAPI schema; the frontend reads it from the response.

## Validation

### Pure (`pipeline_spec::check`, the `notify` branch), path `steps[i].params.<key>`, messages verbatim

| Case | Code | Message |
|---|---|---|
| `channel` missing or blank | `limit_exceeded` (unchanged) | `a notify step needs a channel` |
| `channel` not one of the three | `param_invalid` | `channel is one of email, slack, webhook` |
| `when` present and not one of the three | `param_invalid` | `when is one of failure, success, always` |
| email without a valid `to` | `limit_exceeded` (unchanged) | unchanged |
| slack without `to`, or `to` not in the grammar | `param_invalid` | `a slack notify step needs \`to\`: a channel such as #data-alerts, or a channel id` |
| webhook without `url` | `param_invalid` | `a webhook notify step needs \`url\`: an https address` |
| webhook `url` not `https://` or does not parse as a URL | `param_invalid` | `the url of a webhook must be https` |
| webhook `url` with a user name or password | `param_invalid` | `the url cannot hold a user name or password` |
| webhook `url` over 2048 chars | `limit_exceeded` | `the url is at most 2048 characters` |
| `to`, `url` or `secret` holds `{{` | `param_invalid` | `write where the message goes as it is: no variable or secret here` |
| `secret` not in its grammar | `param_invalid` | `secret is the name of a workspace secret` |
| `message` holds a `secret()` call | `param_invalid` | `a notify message cannot hold a secret` |
| `url` or `secret` on email/slack, `to` on webhook | `param_invalid` | `` `<key>` is not a parameter of a <channel> notify step `` |
| message over 2000 | `limit_exceeded` (unchanged) | unchanged |

`MAX_NOTIFY_STEPS` (5) and `MAX_NOTIFY_RECIPIENTS` (10, email only) are unchanged.

### Needs the workspace (`step_issues::kind_issues`, validate and release, **errors**)

- webhook `url` whose host the egress guard refuses → `host_not_allowed` on `params.url`, `the host is not allowed: <guard text>`
  (same as `http.request`; the guard runs again at send time).
- webhook `secret` and the caller lacks `workflow:use_secrets` → `secret_not_permitted` on `params.secret`,
  `calling secret() needs workflow:use_secrets` (same text as http, one PDP call per request).

### Warning (`POST …/pipelines/validate` only, not at release)

- a slack step and the workspace has no row in `automation.slack_config` → `slack_not_configured` on `params.to`,
  `this workspace has no Slack app yet; the step will fail until an administrator sets one up`.
  A warning, not an error: an admin may set it up later, and the author cannot read the Slack settings
  (`GET /notifications/slack` needs `smtp:manage`).

### Plan (`pipeline_run.rs`, run start)

A release was validated, but the plan checks again (defence in depth, nothing new to the person):
`channel` not one of the three → `400 kind_not_supported` (unchanged for unknown values); slack without `to`,
webhook without an `https://` `url`, any `{{` in the raw `to`/`url`/`secret`, or a bad `when` → `400 pipeline_invalid`.

## Permission model

- Write, validate, release: unchanged (`dbt:develop` to validate, `pipeline:manage` to manage). No new permission.
  A slack or webhook step is less powerful than `http.request`, which needs nothing more than that, and posts a
  fixed body.
- `secret` needs `workflow:use_secrets`: for the author at validate and release, and **again when the step sends**
  through `StepAccess::may_use_secrets` (release creator, deployment requester and run-as account must all still
  hold it; any doubt is a refusal). A refusal fails the step with `secret_not_permitted` before the secret is read.
- Slack uses the workspace's own app only. Whoever may write a pipeline may post to any channel the bot is in,
  the same reach an alert author has today.

## Run-time behaviour and errors

Settled in `JobRunner::notify_steps` when the run ends; `should_send(when, status)`:
`failure` → `error`, `timed_out`; `success` → `success`; `always` → all three; a cancelled run tells nobody.

Per step, one result; the step's row gets `status` `success` or `error` and, on error, `job_run_steps.error` = the
fixed code below (new: today only the status is written). The run is never changed.

| Code (`notify_code`) | When |
|---|---|
| `invalid_recipient` | email: not a member (unchanged) |
| `smtp_unavailable` | email: no SMTP settings (unchanged) |
| `slack_unavailable` | no workspace Slack app, or its token cannot be read |
| `slack_rejected` | Slack answered non-2xx or `{"ok": false}` |
| `host_not_allowed` | the egress guard refused the webhook host at send time |
| `webhook_status` | the receiver answered anything but 2xx (3xx included: redirects are not followed) |
| `secret_not_permitted` | `StepAccess` refused at send time, or the runner has no access checker wired |
| `secret_not_found` | the named secret is not in the run's workspace |
| `send_failed` | anything else, including the 20 s `NOTIFY_TIMEOUT` |

One message per destination per run: email per address (unchanged), slack per channel (case-insensitive),
webhook per exact URL. A later step that names the same destination is `success` without sending.

Audit: `dbt.run.notify` `{pipeline, kind, status}` and `dbt.run.notify_failed` `{pipeline, kind, error}`, `kind` =
the channel. Server log: `tracing::warn!(run, kind, error = <code>)`.

### Never leaves the process (security, each with a test)

- the webhook URL (its path or query may be a credential) and the Slack channel: not in the audit, the log, the step error;
- the secret's value: not in `job_run_steps.params` (name only), the step error, the audit, a log line, or a `Debug`
  print of the destination type (hand-written `Debug` that prints `signing_key: <redacted>`);
- the Slack token: only `SlackConfigRepo::resolve_token` produces it, only the Slack transport uses it;
- the Slack API's error string, the receiver's body, reqwest's error text: mapped to the codes above, never stored.

## Frontend

- The `notify` form in `PipelineEditorPage.tsx` (today a free "Channel" box with a `#data-alerts` placeholder,
  which is wrong for the only channel that works) becomes `NotifyFields`:
  **Channel** select (Email, Slack, Webhook); then **To** (email), **Slack channel** (slack), **URL** and
  **Signing secret** (webhook); **When** select (On failure, On success, Always; default On failure);
  **Message** (textarea, counter at 2000).
- Switching the channel removes the keys of the other channels (`to`, `url`, `secret`), so the body never
  carries a refused key; `message` and `when` are kept.
- **Signing secret** is a select of the workspace's secret names (`useSecrets`) with "None"; when that list cannot be
  read (403 for non-admins), a text box for the name.
- `stepSummary`: `Email ops@x.test`, `Slack #data-alerts`, `Webhook hooks.example.com` (host only, never the path),
  plus `, on failure` / `, on success` / `, always`.
- `ENGINE_ISSUE_TEXT` gets `slack_not_configured` and `secret_not_permitted` (see plan Task 5 for the words).
- A new notify step starts as `{channel: "email"}`.

## Out of scope (follow-up issues)

- a webhook URL read from a workspace secret (`url_secret`) for URLs that are credentials (Slack incoming webhooks,
  Teams, Discord): see Open decision;
- the pipeline-level `notify.on_failure` list (stored, still not sent);
- Slack Block Kit, threads, mentions, file uploads, a link back to the run page;
- other chat channels (Teams, Google Chat), PagerDuty or Opsgenie as their own channels;
- per-step notifications in the middle of a run (a notify step still settles at the end);
- retries of a failed notification;
- `outputs.<step>.x` in `message` beyond what the planner renders today.

## Open decision

**`url_secret`.** Some webhook URLs are themselves the credential. With this design they sit in git. Options:
(a) ship as is and say in the docs "use `channel: slack` for Slack; do not paste a credential URL" (this design);
(b) add `url_secret: NAME` (exactly one of `url` / `url_secret`), vetted only at send time, never stored or audited.
(b) costs about BE +0.5 d and is security-sensitive (Sonnet). Recommendation: (a) now, (b) as a follow-up issue.

## Docs (egret-data/docs)

- `platform/explore/dbt-studio/pipelines.md`: the Notifications section (channels table, Slack app needed,
  webhook body and signature, `when: success`, per-step error codes, what is never logged), the editor sentence
  (~line 79), the run-start sentence (~line 214, only an unknown channel is refused now), the intro sentence that says
  "`notify` steps by email".
- `platform/workspace-settings/notifications.md`: one line that pipelines' Slack steps use this app too.
- `platform/reference/rest-api/dbt.md`: the notify params, the new issue code and the webhook body.
- New screenshot `static/img/platform/dbt-studio/pipeline-notify-webhook-light.png`.
