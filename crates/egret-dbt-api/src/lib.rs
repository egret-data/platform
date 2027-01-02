//! `egret-dbt-api`: wire types of the dbt Studio HTTP API.
//!
//! Contract only (P1a step 1): these types are what `openapi.json` and the generated
//! frontend client are built from. The handlers live in `egret-dbt`.

pub mod alert_port;
pub mod changes;
pub mod deploy;
pub mod deploy_gate;
pub mod designs;
pub mod external_assets;
pub mod observability;
pub mod pipeline;
pub mod planning;
pub mod ports;
pub mod release;
pub mod review;
pub mod rollout;
pub mod schedule;
pub mod types;

pub use alert_port::*;
pub use changes::*;
pub use deploy::*;
pub use deploy_gate::*;
pub use designs::*;
pub use external_assets::*;
pub use observability::*;
pub use pipeline::*;
pub use planning::*;
pub use release::*;
pub use review::*;
pub use rollout::*;
pub use schedule::*;
pub use types::*;

/// Machine-readable `ErrorBody.code` values this API returns, beside the HTTP status.
pub mod codes {
    /// 409: another try is running on the environment; `details.try` says which.
    pub const AIRFLOW_TRY_RUNNING: &str = "airflow_try_running";
    /// 409: a deployment to the environment is not finished.
    pub const AIRFLOW_DEPLOY_OPEN: &str = "airflow_deploy_open";
    /// 409: the DAG has a run in progress on the environment.
    pub const AIRFLOW_DAG_BUSY: &str = "airflow_dag_busy";
    /// 409: deployments to the environment need an approval, so a try is not possible.
    pub const AIRFLOW_NEEDS_APPROVAL: &str = "airflow_needs_approval";
    /// 409: an environment with safe publish cannot use Airflow.
    pub const AIRFLOW_SAFE_PUBLISH: &str = "airflow_safe_publish";
    /// 409: a deployment or a try is using the Airflow instance.
    pub const AIRFLOW_POINTER_HELD: &str = "airflow_pointer_held";
    /// 422: the environment has no running Airflow instance; `details.why` says why.
    pub const AIRFLOW_NOT_READY: &str = "airflow_not_ready";
    /// 422: the DAG files of the commit have not passed their check.
    pub const AIRFLOW_CHECK_NOT_PASSED: &str = "airflow_check_not_passed";
    /// 422: the DAG is not in the checked commit.
    pub const AIRFLOW_DAG_UNKNOWN: &str = "airflow_dag_unknown";
    /// 422: a try never runs on production.
    pub const AIRFLOW_PRODUCTION_TRY: &str = "airflow_production_try";
    /// 409: the session pod is starting, or the personal-schema grant is being applied.
    pub const SESSION_NOT_READY: &str = "session_not_ready";
    /// 503: egret could not complete the TLS handshake with the session pod (wrong CA, expired
    /// certificate, or a pod that does not serve TLS). The session is failed; reopen it.
    pub const SESSION_TLS_FAILED: &str = "session_tls_failed";
    /// 422: the action would commit or push on the protected default branch.
    pub const PROTECTED_BRANCH: &str = "protected_branch";
    /// 422: the project's engine cannot enforce a personal schema (not a Ranger-compiled profile).
    pub const PERSONAL_SCHEMA_UNSUPPORTED: &str = "personal_schema_unsupported";
    /// 422: the repository host is not allowed (loopback, private, link-local or metadata address).
    pub const REPO_HOST_BLOCKED: &str = "repo_host_blocked";
    pub const SUBDIRECTORY_NOT_FOUND: &str = "subdirectory_not_found";
    pub const DEFAULT_BRANCH_NOT_FOUND: &str = "default_branch_not_found";
    pub const GIT_CLONE_FAILED: &str = "git_clone_failed";
    /// 409: the file changed on disk since `base_sha256` (optimistic concurrency on save).
    pub const FILE_CHANGED: &str = "file_changed";
    /// 409: another dbt command is already running in this session.
    pub const SESSION_BUSY: &str = "session_busy";
    /// 403: attaching a git credential needs the bind right (`secret:use` in the workspace, or
    /// the Platform `secret:read`) and the caller has neither.
    pub const GIT_SECRET_BIND_FORBIDDEN: &str = "git_secret_bind_forbidden";
    /// 409: the git credential is still attached to a project, so it cannot be deleted.
    pub const SECRET_IN_USE: &str = "secret_in_use";
    /// 409: a secret with this name already exists in the workspace.
    pub const SECRET_NAME_TAKEN: &str = "secret_name_taken";
    /// 403: the move would send the attached credential to another host, port or transport, which
    /// needs the bind right again, and the caller has neither `secret:use` nor `secret:read`.
    pub const GIT_HOST_CHANGE_REQUIRES_BIND: &str = "git_host_change_requires_bind";
    /// 403: the caller has `dbt:deploy` but the environment's access list does not name them.
    pub const DEPLOY_NOT_ALLOWED_IN_ENV: &str = "deploy_not_allowed_in_env";
    /// 403: the caller holds `dbt:design:write` but is not the design's author, an owner or a
    /// holder of `dbt:manage`.
    pub const DESIGN_NOT_EDITOR: &str = "design_not_editor";
    /// 403: the author or the submitter of a design tried to approve or reject it.
    pub const DESIGN_SELF_APPROVAL: &str = "design_self_approval";
    /// 404: no such design (`details.name`), also for a change request naming an unknown design.
    pub const DESIGN_NOT_FOUND: &str = "design_not_found";
    /// 404: the design has no such revision (`details.revision`).
    pub const DESIGN_REVISION_NOT_FOUND: &str = "design_revision_not_found";
    /// 409: a design with this name exists in the project (`details.name`).
    pub const DESIGN_EXISTS: &str = "design_exists";
    /// 409: `base_revision` is not the current one (`details.current_revision`, `current_sha`).
    pub const DESIGN_STALE: &str = "design_stale";
    /// 409: the action is not valid in the design's state (`details.from`, `action`).
    pub const DESIGN_BAD_STATE: &str = "design_bad_state";
    /// 409: change requests link the design (`details.change_requests`).
    pub const DESIGN_IN_USE: &str = "design_in_use";
    /// 409: the design belongs to another project (`details.design_project_id`).
    pub const DESIGN_PROJECT_MISMATCH: &str = "design_project_mismatch";
    /// 422: the name is not a slug, is `new` or is empty (`details.field`).
    pub const DESIGN_INVALID_NAME: &str = "design_invalid_name";
    /// 422: the title is empty or over 200 characters (`details.field`).
    pub const DESIGN_INVALID_TITLE: &str = "design_invalid_title";
    /// 422: the deadline is not a date (`details.field`).
    pub const DESIGN_DEADLINE_INVALID: &str = "design_deadline_invalid";
    /// 422: too many owners or pipelines, or a pipeline name that is empty or too long
    /// (`details.field`).
    pub const DESIGN_TOO_MANY_ITEMS: &str = "design_too_many_items";
    /// 422: an owner is not a member of the workspace (`details.user_ids`).
    pub const DESIGN_OWNER_INVALID: &str = "design_owner_invalid";
    /// 422: the body is over 262144 bytes (`details.max_bytes`).
    pub const DESIGN_BODY_TOO_LARGE: &str = "design_body_too_large";
    /// 422: submit with an empty body or the untouched template.
    pub const DESIGN_EMPTY: &str = "design_empty";
    /// 422: reject without a reason (`details.field`).
    pub const DESIGN_REASON_REQUIRED: &str = "design_reason_required";
    /// 422: an empty comment (`details.field`).
    pub const DESIGN_COMMENT_EMPTY: &str = "design_comment_empty";
    /// 422: a comment over its limit (`details.field`).
    pub const DESIGN_COMMENT_TOO_LONG: &str = "design_comment_too_long";
    /// 422: an external asset name does not match `^ext\.[a-z0-9_][a-z0-9_.]{0,126}$`
    /// (`details.field`).
    pub const ASSET_NAME_INVALID: &str = "asset_name_invalid";
    /// 409: an external asset with this name exists in the project.
    pub const ASSET_EXISTS: &str = "asset_exists";
    /// 404: no such external asset in the project (`ext.` names that are not declared).
    pub const ASSET_UNKNOWN: &str = "asset_unknown";
    /// 409: publish named an asset that is not external (no `ext.` prefix): pipelines publish
    /// those.
    pub const ASSET_NOT_EXTERNAL: &str = "asset_not_external";
    /// 422: the partition key is over 200 characters or has a control character
    /// (`details.field`).
    pub const PARTITION_KEY_INVALID: &str = "partition_key_invalid";
    /// 501: the route is declared but not implemented yet.
    pub const NOT_IMPLEMENTED: &str = "not_implemented";
    /// 503: dbt Studio is not enabled on this server (`dbt.launcher` / `dbt.job_executor` = none).
    pub const DBT_NOT_CONFIGURED: &str = "dbt_not_configured";
    /// 409: the stored dbt version has no image configured on this server (see `dbt.pod.image_*`).
    pub const DBT_VERSION_UNAVAILABLE: &str = "dbt_version_unavailable";
    /// 409: deleting an environment that jobs still run in or defer to.
    pub const ENVIRONMENT_HAS_JOBS: &str = "environment_has_jobs";
    /// 409: the environment, or one of the project's, uses an Airflow instance: unmap it first.
    pub const AIRFLOW_ENVIRONMENT_MAPPED: &str = "airflow_environment_mapped";
    /// 409: the project already has a production environment.
    pub const PRODUCTION_ENVIRONMENT_EXISTS: &str = "production_environment_exists";
    /// 409: deleting a job that other jobs defer to.
    pub const JOB_IS_DEFERRED_TO: &str = "job_is_deferred_to";
    /// 409: a run was not started because the job already has an active run.
    pub const JOB_OVERLAP_SKIPPED: &str = "job_overlap_skipped";
    /// 409: the environment has no successful run to defer to.
    pub const NO_DEFERRAL_STATE: &str = "no_deferral_state";
    /// 422: the run-as principal is not one egret manages for this workspace.
    pub const RUN_AS_NOT_ALLOWED: &str = "run_as_not_allowed";
    /// 409: the environment already has a deployment that is `deploying`, `pending_approval` or
    /// `approved` and waiting (one at a time per environment).
    pub const DEPLOY_IN_PROGRESS: &str = "deploy_in_progress";
    pub const WAP_ADOPTION_REQUIRED: &str = "wap_adoption_required";
    pub const WAP_MACRO_CONFLICT: &str = "wap_macro_conflict";
    pub const WAP_CATALOG_MISMATCH: &str = "wap_catalog_mismatch";
    pub const WAP_UNSUPPORTED_ENGINE: &str = "wap_unsupported_engine";
    /// 409: the environment does not have write-audit-publish turned on.
    pub const WAP_NOT_ENABLED: &str = "wap_not_enabled";
    /// 409: the environment has no release pinned, so there is no current release to rerun.
    pub const WAP_NO_CURRENT_RELEASE: &str = "wap_no_current_release";
    /// 409: a run that builds models is refused in a write-audit-publish environment.
    pub const WAP_BUILD_REFUSED: &str = "wap_build_refused";
    /// 403: only the owner of the redeploy schedule may change it; take it over first.
    pub const SCHEDULE_NOT_OWNER: &str = "schedule_not_owner";
    /// 409: the redeploy schedule is not waiting for approval (already approved, or not needed).
    pub const SCHEDULE_NOT_WAITING_APPROVAL: &str = "schedule_not_waiting_approval";
    /// 409: the release or timing is not the one the approver was shown.
    pub const SCHEDULE_CHANGED: &str = "schedule_changed";
    /// 409: the schedule is running under an owner who may deploy, so nobody takes it over.
    pub const SCHEDULE_NOT_PAUSED: &str = "schedule_not_paused";
    /// 409: a run that builds models is still running, so safe publish cannot be turned on yet.
    pub const WAP_BUILD_RUNNING: &str = "wap_build_running";
    pub const RELEASE_DATA_GONE: &str = "release_data_gone";
    /// 423: the environment is inside a freeze window; a rollback is still allowed.
    pub const FREEZE_WINDOW: &str = "freeze_window";
    /// 403: the approver is the requester or an author of the release's commits.
    pub const SELF_APPROVAL: &str = "self_approval";
    /// 409: the commit already has a release.
    pub const RELEASE_EXISTS: &str = "release_exists";
    /// 409: the environment has no release pinned (jobs run on the branch head).
    pub const NOT_PINNED: &str = "not_pinned";
    /// 400: the request is well formed but a value is missing or out of range; the message says
    /// what to fix.
    pub const VALIDATION: &str = "validation";
    /// 422: the commit is not on the project's default branch, or the repository does not have it
    /// (a single-branch clone cannot tell the two apart).
    pub const COMMIT_NOT_ON_DEFAULT_BRANCH: &str = "commit_not_on_default_branch";
    /// 403: the environment's promotion policy does not allow this action.
    pub const POLICY_FORBIDS: &str = "policy_forbids";
    /// 409: the project has no git host connection.
    pub const GIT_HOST_NOT_CONNECTED: &str = "git_host_not_connected";
    /// 422: the git host rejected the token or the token lacks permissions.
    pub const GIT_HOST_UNAUTHORIZED: &str = "git_host_unauthorized";
    /// 502: the git host cannot be reached or egress blocks it.
    pub const GIT_HOST_UNREACHABLE: &str = "git_host_unreachable";
    /// 502: the git host answered with another error.
    pub const GIT_HOST_ERROR: &str = "git_host_error";
    /// 422: the branch is not on the remote.
    pub const BRANCH_NOT_ON_REMOTE: &str = "branch_not_on_remote";
    /// 422: base and head are the same branch.
    pub const BASE_EQUALS_HEAD: &str = "base_equals_head";
    pub const BRANCH_WITHOUT_COMMITS: &str = "branch_without_commits";
    /// 409: an open change request already exists for the head.
    pub const CHANGE_REQUEST_EXISTS: &str = "change_request_exists";
    pub const PROJECT_REPOSITORY_IN_USE: &str = "project_repository_in_use";
    /// 404: no such change request.
    pub const CHANGE_REQUEST_NOT_FOUND: &str = "change_request_not_found";
    /// 409: the change request is merged.
    pub const CHANGE_REQUEST_MERGED: &str = "change_request_merged";
    /// 409: the project has no CI environment.
    pub const CI_NOT_CONFIGURED: &str = "ci_not_configured";
    /// 409: a CI run is already active on this head.
    pub const CI_IN_PROGRESS: &str = "ci_in_progress";
    /// 409: CI has not finished on the current head.
    pub const CI_NOT_READY: &str = "ci_not_ready";
    /// 404: the impact check has not run yet.
    pub const PLAN_NOT_READY: &str = "plan_not_ready";
    /// 404: the model is not in the CI run's build.
    pub const MODEL_NOT_BUILT: &str = "model_not_built";
    /// 403: the caller may not read the model, or masking or a row filter could apply.
    pub const PREVIEW_FORBIDDEN: &str = "preview_forbidden";
    /// 504: the engine did not answer the preview in time.
    pub const PREVIEW_TIMEOUT: &str = "preview_timeout";
    /// 409: the engine refused or failed the preview read.
    pub const PREVIEW_FAILED: &str = "preview_failed";
    /// 409: the defer environment has no release.
    pub const NO_BASELINE_RELEASE: &str = "no_baseline_release";
    /// 409: the gate is not satisfied; the body is the gate's `requirements`.
    pub const GATE_NOT_SATISFIED: &str = "gate_not_satisfied";
    /// 409: the head changed since the caller looked, or the host says so.
    pub const MERGE_HEAD_CHANGED: &str = "merge_head_changed";
    /// 409: the host cannot merge it (conflicts).
    pub const MERGE_CONFLICT: &str = "merge_conflict";
    /// 409: branch protection or a ruleset on the host refused the merge.
    pub const MERGE_BLOCKED_BY_HOST: &str = "merge_blocked_by_host";
    /// 422: the method is outside the policy or the repository does not allow it.
    pub const MERGE_METHOD_NOT_ALLOWED: &str = "merge_method_not_allowed";
    /// 409: another merge of this change request is running.
    pub const MERGE_IN_PROGRESS: &str = "merge_in_progress";
    /// 409: the title or description changed on the host since the caller read it.
    pub const CHANGE_REQUEST_TEXT_STALE: &str = "change_request_text_stale";
    /// 409: the change request is merged or closed.
    pub const CHANGE_REQUEST_NOT_OPEN: &str = "change_request_not_open";
    /// 409: the review was sent for an older head.
    pub const REVIEW_HEAD_CHANGED: &str = "review_head_changed";
    /// 403: the author reviews their own change request.
    pub const SELF_REVIEW: &str = "self_review";
    /// 404: no such review.
    pub const REVIEW_NOT_FOUND: &str = "review_not_found";
    /// 403: the workspace floor does not allow override, or the caller lacks `dbt:gate:override`.
    pub const OVERRIDE_DISABLED: &str = "override_disabled";
    /// 403: the author overrides their own change request.
    pub const SELF_OVERRIDE: &str = "self_override";
    /// 400: an override needs a reason of at least 10 characters.
    pub const OVERRIDE_REASON_REQUIRED: &str = "override_reason_required";
    /// 422: `egret.yml` is invalid (on reload; the gate keeps using the last valid one).
    pub const POLICY_INVALID: &str = "policy_invalid";
    /// 422: a value is below the workspace floor.
    pub const POLICY_BELOW_FLOOR: &str = "policy_below_floor";
    /// 404: the path is not part of the change request.
    pub const FILE_NOT_IN_DIFF: &str = "file_not_in_diff";
    /// 422: a class cannot be lowered.
    pub const CLASSIFICATION_DOWNGRADE: &str = "classification_downgrade";
    // P4.4 pipelines, runs, backfills and pools.
    /// 404: no such pipeline at this ref, or not in this workspace.
    pub const PIPELINE_NOT_FOUND: &str = "pipeline_not_found";
    /// 409: the environment has no release that contains this pipeline.
    pub const PIPELINE_NOT_DEPLOYED: &str = "pipeline_not_deployed";
    /// 409: the pipeline in the release does not validate, so it cannot run.
    pub const PIPELINE_INVALID: &str = "pipeline_invalid";
    /// 409: the pipeline is already running and `on_overlap` is `skip`.
    pub const PIPELINE_OVERLAP_SKIPPED: &str = "pipeline_overlap_skipped";
    /// 422: the pipeline is partitioned: say which partition.
    pub const PARTITION_REQUIRED: &str = "partition_required";
    /// 422: the pipeline has no partition, so none can be given.
    pub const PARTITION_NOT_SUPPORTED: &str = "partition_not_supported";
    /// 422: the partition key is malformed, before `start` or in the future.
    pub const PARTITION_INVALID: &str = "partition_invalid";
    /// 422: a backfill's `select_override` is not a selector the runner accepts.
    pub const SELECT_OVERRIDE_INVALID: &str = "select_override_invalid";
    /// 409: the partition already has an active run.
    pub const PARTITION_RUNNING: &str = "partition_running";
    /// 422: a production full refresh or backfill needs `confirm` to equal the pipeline name.
    pub const CONFIRMATION_REQUIRED: &str = "confirmation_required";
    /// 422: `vars` names a key the pipeline does not declare in `inputs`, or is over 16 KB.
    pub const INVALID_VARS: &str = "invalid_vars";
    /// 409: `from=failed` is not possible (another release, or no `run_results.json`); rerun from the start instead.
    pub const RETRY_UNAVAILABLE: &str = "retry_unavailable";
    /// 409: the run is still queued or running.
    pub const RUN_NOT_FINISHED: &str = "run_not_finished";
    /// 409: a CI run, or a successful run with `from=failed`, cannot be rerun.
    pub const RUN_NOT_RERUNNABLE: &str = "run_not_rerunnable";
    /// 422: more than 366 partitions in a backfill, or more than 400 keys in a listing.
    pub const RANGE_TOO_LARGE: &str = "range_too_large";
    /// 422: every partition of the range is skipped or blocked; no empty backfill is created.
    pub const NOTHING_TO_BUILD: &str = "nothing_to_build";
    /// 422: the plan token is not valid for this caller or pipeline.
    pub const PLAN_TOKEN_INVALID: &str = "plan_token_invalid";
    /// 422: the request differs from the plan the token was issued for.
    pub const PLAN_MISMATCH: &str = "plan_mismatch";
    /// 409: the plan token is older than 15 minutes.
    pub const PLAN_EXPIRED: &str = "plan_expired";
    /// 409: the release or a partition changed since the plan; preview again.
    pub const PLAN_STALE: &str = "plan_stale";
    /// 409: the plan token already started a backfill (even one that has finished).
    pub const PLAN_TOKEN_USED: &str = "plan_token_used";
    pub const ENGINE_RUNTIME_REQUIRED: &str = "engine_runtime_required";
    /// 422: `max_parallel` is above the slots of the pool for this environment type.
    pub const MAX_PARALLEL_EXCEEDS_POOL: &str = "max_parallel_exceeds_pool";
    /// 409: an active backfill of the same pipeline and environment covers part of this range.
    pub const BACKFILL_OVERLAP: &str = "backfill_overlap";
    /// 409: the backfill has finished or was cancelled.
    pub const BACKFILL_NOT_ACTIVE: &str = "backfill_not_active";
    /// 409: the environment moved to another release since the backfill was planned.
    pub const BACKFILL_RELEASE_CHANGED: &str = "backfill_release_changed";
    /// 409: the backfill waits for approval; only cancel or reject apply.
    pub const BACKFILL_AWAITING_APPROVAL: &str = "backfill_awaiting_approval";
    /// 409: approve or reject on a backfill that is not waiting for approval.
    pub const BACKFILL_NOT_AWAITING_APPROVAL: &str = "backfill_not_awaiting_approval";
    /// 422: the pipeline names a pool the workspace does not have.
    pub const POOL_UNKNOWN: &str = "pool_unknown";
    /// 409: a pool with this name already exists in the workspace.
    pub const POOL_EXISTS: &str = "pool_exists";
    /// 409: pipelines still reference the pool, so it cannot be deleted.
    pub const POOL_IN_USE: &str = "pool_in_use";
    /// 404: no such pool in the workspace.
    pub const POOL_NOT_FOUND: &str = "pool_not_found";
    /// 422: slots must be integers of at least 1.
    pub const SLOTS_INVALID: &str = "slots_invalid";
    /// 400: the cursor is not one this endpoint issued.
    pub const INVALID_CURSOR: &str = "invalid_cursor";
    /// 400: `kind=adhoc` is not available yet.
    pub const KIND_NOT_SUPPORTED: &str = "kind_not_supported";
    /// 422: the YAML of a pipeline does not parse.
    pub const YAML_SYNTAX: &str = "yaml_syntax";
    /// 422: the selector of a selector preview is not valid, or uses a method the preview does
    /// not count.
    pub const SELECTOR_INVALID: &str = "selector_invalid";
    /// 409: no manifest exists for this ref yet (CI `parse` has not run).
    pub const MANIFEST_UNAVAILABLE: &str = "manifest_unavailable";
    // P4.5 Health, Catalog, freshness and data diff.
    /// 404: the node is not in the release and has no history.
    pub const NODE_NOT_FOUND: &str = "node_not_found";
    /// 422: `day` is in the future or not `YYYY-MM-DD`.
    pub const DAY_INVALID: &str = "day_invalid";
    /// 422: `days` is outside 1 to 180.
    pub const DAYS_OUT_OF_RANGE: &str = "days_out_of_range";
    /// 409: a node chosen for a freshness check has no policy.
    pub const FRESHNESS_NOT_CONFIGURED: &str = "freshness_not_configured";
    /// 409: a freshness check is already running in the environment.
    pub const FRESHNESS_CHECK_RUNNING: &str = "freshness_check_running";
    /// 404: the change request has no data diff result yet.
    pub const DATA_DIFF_NOT_FOUND: &str = "data_diff_not_found";
    /// 409: the data diff is still running.
    pub const DATA_DIFF_RUNNING: &str = "data_diff_running";
    /// 409: a Studio preview read a model whose upstream models are not built in the personal
    /// schema; `details.missing` lists them and `details.build_select` is the selector that
    /// builds them (`POST …/session/build-upstream` takes the same list).
    pub const UPSTREAM_NOT_BUILT: &str = "upstream_not_built";
    // Slice A10 (planning): codes of spec section 9.4.
    /// 400: a malformed request body, path or query on a planning route.
    pub const INVALID_INPUT: &str = "invalid_input";
    /// 400: the search text is malformed (`details.term`).
    pub const PLAN_SEARCH_INVALID: &str = "plan_search_invalid";
    /// 503: the search took longer than its 5 s limit; try again.
    pub const PLAN_SEARCH_TIMEOUT: &str = "plan_search_timeout";
    /// 403: editing another person's comment, or deleting without the right.
    pub const PLAN_NOT_AUTHOR: &str = "plan_not_author";
    /// 409: `text_version` is old (`details.current` has title, description and version).
    pub const PLAN_ISSUE_STALE: &str = "plan_issue_stale";
    /// 409: the new parent is the issue itself or one of its descendants.
    pub const PLAN_PARENT_CYCLE: &str = "plan_parent_cycle";
    /// 409: the tree would go deeper than 8 levels.
    pub const PLAN_DEPTH_LIMIT: &str = "plan_depth_limit";
    /// 409: the parent would have more than 100 sub-issues.
    pub const PLAN_CHILDREN_LIMIT: &str = "plan_children_limit";
    /// 409: a label with this name exists in the workspace (any case).
    pub const PLAN_LABEL_EXISTS: &str = "plan_label_exists";
    /// 409: a milestone with this title exists in the workspace (any case).
    pub const PLAN_MILESTONE_EXISTS: &str = "plan_milestone_exists";
    /// 409: a branch with this name exists for the issue.
    pub const PLAN_BRANCH_EXISTS: &str = "plan_branch_exists";
    /// 409: a limit of the slice was reached (20,000 issues, 200 labels or milestones, 10
    /// pull requests per issue, 10 assignees, 20 labels).
    pub const PLAN_LIMIT_REACHED: &str = "plan_limit_reached";
    /// 409: removing a link that the description of the pull request makes.
    pub const PLAN_LINK_FROM_DESCRIPTION: &str = "plan_link_from_description";
    /// 422: unknown, deleted or in another workspace parent (`details` has nothing more).
    pub const PLAN_PARENT_NOT_FOUND: &str = "plan_parent_not_found";
    /// 422: unknown, deleted or in another workspace label.
    pub const PLAN_LABEL_NOT_FOUND: &str = "plan_label_not_found";
    /// 422: unknown, deleted or in another workspace milestone.
    pub const PLAN_MILESTONE_NOT_FOUND: &str = "plan_milestone_not_found";
    /// 422: an assignee or mention who is unknown or cannot read plans.
    pub const PLAN_PERSON_NOT_ALLOWED: &str = "plan_person_not_allowed";
    /// 422: a branch without a GitHub connection.
    pub const PLAN_NO_GIT_HOST: &str = "plan_no_git_host";
    /// 422: text is over its limit (`details.field`, `details.max`).
    pub const PLAN_TEXT_TOO_LONG: &str = "plan_text_too_long";
    /// 422: more than the limit of items (`details.field`, `details.max`).
    pub const PLAN_TOO_MANY: &str = "plan_too_many";
}

/// Codes that start the one-line `summary` of a failed or errored CI check (and the run's
/// `error`), as `<code>: <what happened>. Fix: <what to do>`. The same convention as
/// `grant_not_effective`; the text after the colon is for people, the code is stable.
pub mod ci_codes {
    /// The CI catalog is not attached to the CI engine.
    pub const CI_CATALOG_NOT_ATTACHED: &str = "ci_catalog_not_attached";
    /// The CI environment's run-as service account does not exist on the engine.
    pub const CI_RUN_AS_MISSING: &str = "ci_run_as_missing";
    /// The engine cannot fence a CI schema (no Ranger-enforced access control, external engine,
    /// or a catalog shared with an engine that cannot confirm the deny).
    pub const CI_ENGINE_NOT_FENCEABLE: &str = "ci_engine_not_fenceable";
    /// The engine does not belong to the workspace of the CI environment.
    pub const CI_ENGINE_WRONG_WORKSPACE: &str = "ci_engine_wrong_workspace";
    /// The fence was written but the engine has not loaded it in time.
    pub const GRANT_NOT_EFFECTIVE: &str = "grant_not_effective";
    /// Any other failure of the fence; the build did not run.
    pub const CI_SCHEMA_NOT_FENCED: &str = "ci_schema_not_fenced";
    /// The project has no CI environment.
    pub const CI_ENVIRONMENT_MISSING: &str = "ci_environment_missing";
    /// The CI session could not be started.
    pub const CI_SESSION_START_FAILED: &str = "ci_session_start_failed";
    /// The baseline release's state could not be staged into the CI session.
    pub const CI_BASELINE_UNAVAILABLE: &str = "ci_baseline_unavailable";
    /// A step or the whole run hit its time limit.
    pub const CI_TIMED_OUT: &str = "ci_timed_out";
    /// The data-diff check has no engine to read from.
    pub const CI_ENGINE_UNREADABLE: &str = "ci_engine_unreadable";
    /// The head or baseline manifest could not be parsed.
    pub const CI_MANIFEST_UNREADABLE: &str = "ci_manifest_unreadable";
}
