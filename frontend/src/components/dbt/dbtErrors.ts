import { ApiError } from "@/api/client";
import { errorText, isNetworkError, looksRaw, NETWORK_ERROR_TEXT } from "@/lib/errorText";

/**
 * The refusals the dbt API sends with a `code` (spec §6.1). The Studio reacts
 * to each differently, so the call sites ask for the kind, never for a status.
 */
export type DbtErrorKind =
  | "session_not_ready"
  | "session_busy"
  | "file_changed"
  | "protected_branch"
  | "path_exists"
  | "repo_host_blocked"
  | "personal_schema_unsupported"
  | "feature_disabled"
  | "subdirectory_not_found"
  | "default_branch_not_found"
  | "not_implemented"
  | "dbt_not_configured"
  | "kind_not_supported"
  | "session_tls_failed"
  | "retry_unavailable"
  | "secret_name_taken"
  | "secret_in_use"
  | "secret_bind_forbidden"
  | "secret_not_found"
  | "git_secret_bind_forbidden"
  | "git_host_change_requires_bind"
  | "project_repository_in_use"
  | "environment_has_jobs"
  | "production_environment_exists"
  | "job_is_deferred_to"
  | "run_as_not_allowed"
  | "job_overlap_skipped"
  | "no_deferral_state"
  | "git_host_not_connected"
  | "git_host_unauthorized"
  | "git_host_unreachable"
  | "git_host_error"
  | "branch_not_on_remote"
  | "base_equals_head"
  | "branch_without_commits"
  | "change_request_exists"
  | "change_request_not_found"
  | "change_request_merged"
  | "ci_not_configured"
  | "ci_in_progress"
  | "ci_not_ready"
  | "plan_not_ready"
  | "model_not_built"
  | "upstream_not_built"
  | "preview_forbidden"
  | "preview_timeout"
  | "preview_failed"
  | "no_baseline_release"
  | "wap_adoption_required"
  | "grant_not_effective"
  | "wap_macro_conflict"
  | "wap_catalog_mismatch"
  | "wap_unsupported_engine"
  | "release_data_gone"
  | "gate_not_satisfied"
  | "merge_head_changed"
  | "merge_conflict"
  | "merge_blocked_by_host"
  | "merge_method_not_allowed"
  | "merge_in_progress"
  | "change_request_not_open"
  | "review_head_changed"
  | "change_request_text_stale"
  | "self_review"
  | "override_disabled"
  | "self_override"
  | "override_reason_required"
  | "file_not_in_diff"
  | "deploy_not_allowed_in_env"
  | "policy_invalid"
  | "deploy_in_progress"
  | "freeze_window"
  | "self_approval"
  | "schedule_changed"
  | "release_exists"
  | "not_pinned"
  | "policy_forbids"
  | "commit_not_on_default_branch"
  | "manifest_unavailable"
  | "selector_invalid"
  | "validation"
  | "invalid_input"
  | "invalid_cursor"
  | "plan_search_invalid"
  | "plan_not_author"
  | "plan_issue_stale"
  | "plan_parent_cycle"
  | "plan_depth_limit"
  | "plan_children_limit"
  | "plan_label_exists"
  | "plan_milestone_exists"
  | "plan_branch_exists"
  | "plan_limit_reached"
  | "plan_link_from_description"
  | "plan_parent_not_found"
  | "plan_label_not_found"
  | "plan_milestone_not_found"
  | "plan_person_not_allowed"
  | "plan_no_git_host"
  | "plan_text_too_long"
  | "plan_too_many"
  | "airflow_try_running"
  | "airflow_deploy_open"
  | "airflow_dag_busy"
  | "airflow_needs_approval"
  | "airflow_safe_publish"
  | "airflow_environment_mapped"
  | "airflow_pointer_held"
  | "airflow_not_ready"
  | "airflow_check_not_passed"
  | "airflow_dag_unknown"
  | "airflow_production_try"
  | "forbidden"
  | "not_found"
  | "other";

export function dbtErrorKind(error: unknown): DbtErrorKind {
  if (!(error instanceof ApiError)) return "other";
  switch (error.code) {
    case "session_not_ready":
    case "session_busy":
    case "file_changed":
    case "protected_branch":
    case "path_exists":
    case "repo_host_blocked":
    case "personal_schema_unsupported":
    case "feature_disabled":
    case "subdirectory_not_found":
    case "default_branch_not_found":
    case "not_implemented":
    case "dbt_not_configured":
    case "kind_not_supported":
    case "session_tls_failed":
    case "retry_unavailable":
    case "secret_name_taken":
    case "secret_in_use":
    case "secret_bind_forbidden":
    case "secret_not_found":
    case "git_secret_bind_forbidden":
    case "git_host_change_requires_bind":
    case "project_repository_in_use":
    case "environment_has_jobs":
    case "production_environment_exists":
    case "job_is_deferred_to":
    case "run_as_not_allowed":
    case "job_overlap_skipped":
    case "no_deferral_state":
    case "deploy_in_progress":
    case "freeze_window":
    case "self_approval":
    case "schedule_changed":
    case "release_exists":
    case "not_pinned":
    case "policy_forbids":
    case "commit_not_on_default_branch":
    case "manifest_unavailable":
    case "selector_invalid":
    case "validation":
    case "git_host_not_connected":
    case "git_host_unauthorized":
    case "git_host_unreachable":
    case "git_host_error":
    case "branch_not_on_remote":
    case "base_equals_head":
    case "branch_without_commits":
    case "change_request_exists":
    case "change_request_not_found":
    case "change_request_merged":
    case "ci_not_configured":
    case "ci_in_progress":
    case "ci_not_ready":
    case "plan_not_ready":
    case "model_not_built":
    case "upstream_not_built":
    case "preview_forbidden":
    case "preview_timeout":
    case "preview_failed":
    case "no_baseline_release":
    case "wap_adoption_required":
    case "grant_not_effective":
    case "wap_macro_conflict":
    case "wap_catalog_mismatch":
    case "wap_unsupported_engine":
    case "release_data_gone":
    case "gate_not_satisfied":
    case "merge_head_changed":
    case "merge_conflict":
    case "merge_blocked_by_host":
    case "merge_method_not_allowed":
    case "merge_in_progress":
    case "change_request_not_open":
    case "review_head_changed":
    case "change_request_text_stale":
    case "self_review":
    case "override_disabled":
    case "self_override":
    case "override_reason_required":
    case "file_not_in_diff":
    case "deploy_not_allowed_in_env":
    case "policy_invalid":
    case "invalid_input":
    case "invalid_cursor":
    case "plan_search_invalid":
    case "plan_not_author":
    case "plan_issue_stale":
    case "plan_parent_cycle":
    case "plan_depth_limit":
    case "plan_children_limit":
    case "plan_label_exists":
    case "plan_milestone_exists":
    case "plan_branch_exists":
    case "plan_limit_reached":
    case "plan_link_from_description":
    case "plan_parent_not_found":
    case "plan_label_not_found":
    case "plan_milestone_not_found":
    case "plan_person_not_allowed":
    case "plan_no_git_host":
    case "plan_text_too_long":
    case "plan_too_many":
    case "airflow_try_running":
    case "airflow_deploy_open":
    case "airflow_dag_busy":
    case "airflow_needs_approval":
    case "airflow_safe_publish":
    case "airflow_environment_mapped":
    case "airflow_pointer_held":
    case "airflow_not_ready":
    case "airflow_check_not_passed":
    case "airflow_dag_unknown":
    case "airflow_production_try":
      return error.code;
  }
  // A bad preview `limit` is a plain 400 without a code ("limit must be between 1 and 100").
  if (error.status === 400 && /\blimit\b/i.test(error.message)) return "validation";
  if (error.status === 403) return "forbidden";
  if (error.status === 404) return "not_found";
  // A 501 with no code is still "not built yet".
  if (error.status === 501) return "not_implemented";
  return "other";
}

/** One sentence for a rerun the run kind does not allow, shared by the run pages and the pipeline pages. */
export const KIND_NOT_SUPPORTED_TEXT = "This kind of run cannot be rerun from here.";
/** 409 `engine_runtime_required`: Run now or a rerun of a pipeline with steps that only Egret's pipeline engine runs, in an environment where it is off. */
export const ENGINE_RUNTIME_REQUIRED_TEXT = "This pipeline has steps that only Egret's pipeline engine runs, and this environment does not use it. Switch Egret's pipeline engine on in the environment's settings, then run again.";
export const DBT_NOT_CONFIGURED_MESSAGE = "dbt Studio is not switched on for this server. An administrator needs to configure the part that runs dbt sessions.";
export const SESSION_TLS_FAILED_MESSAGE = "Could not make a secure connection to the dbt session. Reopen the session; if it still fails, ask an administrator to check the secure connection between Egret and the dbt session.";
export const PERSONAL_SCHEMA_UNSUPPORTED_TEXT = "This engine cannot give you a personal schema. Choose a Trino engine that Ranger controls.";
export const WAP_UNSUPPORTED_ENGINE_TEXT = "Write-audit-publish (safe publish) is not available on StarRocks projects: StarRocks cannot move a table into another schema.";

/** Retrying cannot help while the server has no dbt runner: the screen hides the retry button for it. */
export function isDbtNotConfigured(error: unknown): boolean {
  return dbtErrorKind(error) === "dbt_not_configured";
}

export const GRANT_NOT_EFFECTIVE_MESSAGE = "The engine has not loaded the access rules for the new release yet, so the build did not start. Try again in a minute.";

/** A failed deployment's `timeline.error` starts with a code (`grant_not_effective: …`); say it in words, keep other text. */
export function deploymentFailureText(error: string): string {
  return /^grant_not_effective\b/.test(error) ? GRANT_NOT_EFFECTIVE_MESSAGE : error;
}

export const PREVIEW_MAX_ROWS = 100;
export const PREVIEW_LIMIT_MESSAGE = `Choose a number of rows between 1 and ${PREVIEW_MAX_ROWS}.`;

/**
 * The preview route answers a plain 404 (no change-request or model code) while `dbt.preview_enabled` is off.
 * That is a switched-off feature, not a failure, so the screen hides the tab instead of showing an error.
 */
export function isPreviewSwitchedOff(error: unknown): boolean {
  return error instanceof ApiError && error.status === 404 && error.code !== "change_request_not_found" && error.code !== "model_not_built";
}

/** The server's own sentence, unless it is empty or raw. */
function serverText(error: unknown): string | null {
  const text = error instanceof Error ? error.message.trim() : "";
  return text && !looksRaw(text, { allowLong: true }) ? text : null;
}

/**
 * A 409 without a code words its reason for the reader, after `conflict: ` (a repository that was made
 * again is one), and it can be longer than `errorText` lets through. Lower-case reasons are left to `errorText`.
 */
export function conflictSentence(error: unknown): string | null {
  if (!(error instanceof ApiError) || error.status !== 409 || error.code) return null;
  const said = /^conflict: ([A-Z].*)$/.exec(serverText(error) ?? "")?.[1];
  return said && !looksRaw(said, { allowLong: true }) ? said : null;
}

/** A bare "forbidden" says nothing; a sentence the server wrote is kept. */
function forbiddenText(error: unknown): string {
  const text = serverText(error);
  if (text && !/^(forbidden|403|access denied|permission denied)\.?$/i.test(text)) return text;
  return "You are not allowed to do this. You may lack the permission, or the rules do not let you act on a deployment you requested or whose commits you wrote. Ask someone else, or a workspace admin.";
}

/** What to tell the user, in words that say what to do (FE-COPY-2). */
export function dbtErrorMessage(error: unknown, fallback: string): string {
  if (isNetworkError(error)) return NETWORK_ERROR_TEXT;
  if (error instanceof ApiError && error.code === "engine_runtime_required") return ENGINE_RUNTIME_REQUIRED_TEXT;
  if (error instanceof ApiError && error.code === "airflow_environment_mapped") {
    return `${serverText(error) ?? "This environment uses an Airflow instance."} Set it to "Not connected" in Workspace settings → Airflow, then try again.`;
  }
  switch (dbtErrorKind(error)) {
    case "session_not_ready":
      return "The session is still starting. It will be ready in a moment; then try again.";
    case "session_busy":
      return "The session is busy with another command. Wait for it to finish, then try again.";
    case "file_changed":
      return "This file changed on the server after you opened it. Reload it, or overwrite it with your version.";
    case "protected_branch":
      return "This branch is protected, so you cannot commit to it. Create a new branch and commit there.";
    case "path_exists":
      return "Something with that name already exists there. Choose another name, or open the existing file.";
    case "repo_host_blocked":
      return "This repository address points to an internal network, which dbt Studio does not allow. Use the repository's public HTTPS or SSH address.";
    case "personal_schema_unsupported":
      return PERSONAL_SCHEMA_UNSUPPORTED_TEXT;
    case "not_implemented":
      return "This part of dbt Studio is not available on this server yet.";
    case "dbt_not_configured":
      return DBT_NOT_CONFIGURED_MESSAGE;
    case "kind_not_supported":
      return KIND_NOT_SUPPORTED_TEXT;
    case "session_tls_failed":
      return SESSION_TLS_FAILED_MESSAGE;
    case "subdirectory_not_found":
      return serverText(error) ?? SESSION_FAILURES.subdirectory_not_found.what;
    case "default_branch_not_found":
      return SESSION_FAILURES.default_branch_not_found.what;
    case "secret_name_taken":
      return "A secret with this name already exists in this workspace. Choose another name.";
    case "secret_in_use":
      return "A project still uses this git secret. Detach it from the project, or choose another secret there, then delete it.";
    case "project_repository_in_use":
      return "This project already has pull requests. Create a new dbt project for another repository.";
    case "git_secret_bind_forbidden":
      return "You can manage dbt projects, but not use workspace secrets (secret:use), so a git secret cannot be created or deleted. Ask a workspace admin to grant it.";
    case "feature_disabled":
      return "dbt Studio is switched off for this workspace.";
    case "environment_has_jobs":
      return "Jobs still run in, or defer to, this environment. Delete those jobs or move them to another environment first.";
    case "production_environment_exists":
      return "This project already has a production environment, and it can have only one. Choose staging, or edit the existing one.";
    case "job_is_deferred_to":
      return "Another job defers to this job. Remove that deferral first.";
    case "run_as_not_allowed":
      return "That run-as principal is not one egret manages for this environment. Keep the default.";
    case "job_overlap_skipped":
      return "This job already has a run in progress, and it is set to skip an overlapping run. Wait for it to finish.";
    case "no_deferral_state":
      return "There is no successful production run yet, so there is no state to defer to. Run a production job first.";
    case "deploy_in_progress":
      // The server names the blocking deployment and, for an approved one, when it goes live.
      return serverText(error) ?? "This environment already has a deployment waiting for approval or running. Approve, reject or cancel it, or wait for it to finish, then deploy again.";
    case "commit_not_on_default_branch":
      return "This commit is not on the project's default branch, so it cannot become a release. Merge it into the default branch first, or choose a commit that is already there.";
    case "validation":
      // The preview row count is the one field here that the server bounds by name.
      if (/\blimit\b/i.test(serverText(error) ?? "")) return PREVIEW_LIMIT_MESSAGE;
      return serverText(error) ?? "Some of the input is not valid. Check the form and try again.";
    case "freeze_window":
      return "This environment is in a freeze window, so releases cannot be promoted right now. Wait for the window to end, or roll back to an earlier release instead.";
    case "self_approval":
      return "You requested this deployment or wrote commits in the release, so you cannot approve or reject it. Ask another approver.";
    case "policy_forbids":
      return "The environment's promotion policy, or the workspace minimum behind it, does not allow this. Check the policy, or ask a workspace admin.";
    case "release_exists":
      return "This commit already has a release. Open the existing release instead.";
    case "not_pinned":
      return "This environment has no release pinned yet, so there is nothing to roll back. Deploy a release first.";
    case "preview_forbidden":
      // 403 means the caller cannot read the published table; masks and row filters are not the reason.
      return "You don't have read access to this model's published table.";
    case "preview_timeout":
      return "The preview took longer than 30 seconds. Try fewer rows.";
    case "preview_failed":
      return "The engine could not run the preview.";
    case "git_host_not_connected":
      return "This project is not connected to a Git host yet, so pull requests are not available. Connect it in the project's Git connection settings.";
    case "git_host_unauthorized":
      return "The Git host refused the token. Check that the secret holds a valid token with access to this repository (contents, pull requests and commit statuses), then save again.";
    case "git_host_unreachable":
      return "Egret could not reach the Git host. Check the API address, and that the workspace's network rules allow it, then try again.";
    case "git_host_error":
      return "The Git host answered with an error. Try again in a moment; if it keeps failing, check the host's status page.";
    case "branch_not_on_remote":
      return "This branch is not on the remote repository yet. Push it first, then create the pull request.";
    case "branch_without_commits":
      return "Push a commit to this branch first, then create the pull request.";
    case "base_equals_head":
      return "The branch and the base branch are the same, so there is nothing to merge. Choose a different base branch.";
    case "change_request_exists":
      return "This branch already has an open pull request. Open that one instead of creating another.";
    case "change_request_not_found":
      return "This pull request does not exist, or it was removed on the Git host.";
    case "change_request_merged":
      return "This pull request is already merged, so it cannot be edited or reopened. Start a new one from a new branch.";
    case "ci_not_configured":
      return "CI has no environment to run in yet. A project manager needs to choose one in the CI settings, then run the checks again.";
    case "ci_in_progress":
      return "CI is already running on this commit. Wait for it to finish, or cancel it and run again.";
    case "ci_not_ready":
      return "The checks have not finished yet, so this is not available. Wait for CI to pass on the latest commit.";
    case "plan_not_ready":
      return "The plan is ready after CI passes. It is built from the checks of the latest run, so wait for CI to finish on this commit.";
    case "gate_not_satisfied":
      return "The merge rules are not met yet. The list above shows what is missing.";
    case "merge_head_changed":
      return "New commits were pushed while you were on this page. Reload to see them; reviews and checks start again on the new commit.";
    case "merge_conflict":
      return "This branch has conflicts with the base branch. Resolve them on the Git host, then try again.";
    case "merge_blocked_by_host":
      return "The Git host refused the merge because of its branch protection. Check the rules on the host, or ask a repository admin.";
    case "merge_method_not_allowed":
      return "This merge method is not allowed here. Choose one of the methods in the list.";
    case "merge_in_progress":
      return "A merge of this pull request is already running. Wait a moment and reload.";
    case "change_request_not_open":
      return "This pull request is merged or closed, so it cannot be reviewed or merged.";
    case "change_request_text_stale":
      return "The title or description changed since you opened it. Reload and try again.";
    case "review_head_changed":
      return "The branch has new commits since you opened the page. Reload, look at the new changes, then review again.";
    case "self_review":
      return "You wrote this change, so you cannot approve it or request changes. You can still leave a comment.";
    case "override_disabled":
      return "This workspace does not allow merging past unmet rules, or you do not have the dbt:gate:override permission. Meet the rules, or ask an admin.";
    case "self_override":
      return "You cannot override the rules on your own pull request. Ask another admin.";
    case "override_reason_required":
      return "Write a reason of at least 10 characters. It is saved in the audit log.";
    case "file_not_in_diff":
      return "This file is not part of the pull request any more. Reload the file list.";
    case "deploy_not_allowed_in_env":
      return "You do not have deploy access to this environment. Ask someone who manages its access list.";
    case "policy_invalid":
      return "The policy file has errors, so the last valid one stays in use. Fix egret.yml and reload.";
    case "model_not_built":
      return "This model was not built by CI, because the change does not touch it or anything upstream of it. Choose a model that is listed as changed.";
    case "no_baseline_release":
      return "There is no release to compare with yet, so CI cannot run a slim build. Create and deploy a release first, or let CI run a full build in the CI settings.";
    case "grant_not_effective":
      return GRANT_NOT_EFFECTIVE_MESSAGE;
    case "wap_macro_conflict":
      return "This project overrides generate_schema_name; safe publish can't be enabled.";
    case "wap_catalog_mismatch":
      return "The environment's catalog is not attached to the engine under that name. Safe publish needs the same catalog name on every engine.";
    case "wap_unsupported_engine":
      return WAP_UNSUPPORTED_ENGINE_TEXT;
    case "release_data_gone":
      return "The data of this release was already removed (only the active release and the 2 before it are kept), so you can't roll back to it. Deploy it again instead.";
    case "wap_adoption_required":
      return "This environment was switched to safe publish but its existing tables have not been moved yet. Confirm the one-time switch to deploy.";
    case "invalid_input":
      return serverText(error) ?? "Some of what was sent is not valid. Check the fields and try again.";
    case "invalid_cursor":
      // Existing Runs, Health, pipeline and design pages showed the server's own "invalid cursor".
      return serverText(error) ?? "This page link is not valid any more. Clear the filters and start again from the first page.";
    case "plan_search_invalid":
      return "The search text has a term with a value that is not recognised. Remove that term, or check the values it accepts, then search again.";
    case "plan_not_author":
      return "Only the author of this comment or issue, or someone with the dbt:manage permission, can do that. Ask them or a workspace admin to change it.";
    case "plan_issue_stale":
      return "Someone changed this issue's title or description after you opened it. Reload, compare both texts, then keep yours or theirs.";
    case "plan_parent_cycle":
      return "An issue cannot become a sub-issue of itself or of one of its own sub-issues. Choose a different parent.";
    case "plan_depth_limit":
      return "Sub-issues can be nested at most 8 levels deep. Choose a parent higher up the tree.";
    case "plan_children_limit":
      return "An issue can have at most 100 sub-issues. Remove one, or make this a top-level issue.";
    case "plan_label_exists":
      return "A label with this name already exists in this workspace. Choose another name, or use the existing label.";
    case "plan_milestone_exists":
      return "A milestone with this title already exists in this workspace. Choose another title.";
    case "plan_branch_exists":
      return "A branch with this name already exists. Choose another name.";
    case "plan_limit_reached":
      return "A limit of issues, comments, labels, milestones or links was reached. Remove one you no longer need, then try again.";
    case "plan_link_from_description":
      return "This link comes from the Closes EG-… text in the pull request description. Edit the description to remove the link.";
    case "plan_parent_not_found":
      return "The parent issue does not exist in this workspace. Choose another parent.";
    case "plan_label_not_found":
      return "That label no longer exists in this workspace. Reload the labels and choose again.";
    case "plan_milestone_not_found":
      return "That milestone no longer exists in this workspace. Reload the milestones and choose again.";
    case "plan_person_not_allowed":
      return "That person does not exist or cannot read plans in this workspace. Choose someone else.";
    case "plan_no_git_host":
      return "This dbt project is not connected to GitHub, so a branch cannot be created. Connect it in the project's Git connection settings first.";
    case "plan_text_too_long":
      return "This text is longer than its limit. Shorten it and try again.";
    case "plan_too_many":
      return "There are too many items. Remove one you no longer need, then try again.";
    case "forbidden":
      return forbiddenText(error);
    default:
      // Uncoded failures: a 4xx sentence the server worded stays, a 5xx never shows the raw
      // response body (KI-434), and raw HTML/SQL/stack text falls back to the caller's sentence.
      return conflictSentence(error) ?? (error instanceof Error ? errorText(error, fallback) : fallback);
  }
}

/** Attaching a git secret needs a bind right on top of `dbt:manage`: `secret:use` in the workspace, or the Platform `secret:read`. */
export const GIT_SECRET_FORBIDDEN =
  "You do not have permission to attach workspace secrets (secret:use in this workspace, or the Platform secret:read), so a git secret cannot be attached. Ask a workspace admin to grant it, or choose \"None\" for a public repository.";

/** Moving a repository that has a credential to another host would present that credential to the new host. */
export const GIT_HOST_CHANGE_FORBIDDEN =
  "This project has a git secret attached, and changing the repository to a different host would send that secret to the new host. That needs secret:use in this workspace (or the Platform secret:read). Ask a workspace admin to grant it, keep the current host, or detach the git secret first.";

/** Shown in place of the picker when the user holds neither bind right. */
export const GIT_SECRET_LOCKED =
  "Attaching a git secret needs secret:use in this workspace (or the Platform secret:read). Ask a workspace admin to grant it. You can still save the project without one.";

/** The reasons a session can fail after it opened, named by the code its `error` starts with. */
export const SESSION_FAILURES = {
  subdirectory_not_found: {
    title: "The project folder is not in the repository",
    what: "The project's Subdirectory does not exist in the repository on this branch.",
    fix: "Correct the Subdirectory in the project settings, then start the session again.",
    setting: "Subdirectory",
  },
  default_branch_not_found: {
    title: "The default branch is not in the repository",
    what: "The project's Default branch does not exist in the repository.",
    fix: "Correct the Default branch in the project settings, then start the session again.",
    setting: "Default branch",
  },
} as const;

export type SessionFailureCode = keyof typeof SESSION_FAILURES;

/** `error` of a failed session is `<code>: <reason>` for the reasons above; anything else is shown as is. */
export function sessionFailure(error: string | null | undefined): { code: SessionFailureCode; detail: string } | null {
  const m = /^(subdirectory_not_found|default_branch_not_found)\b[:\s-]*(.*)$/s.exec(error ?? "");
  return m ? { code: m[1] as SessionFailureCode, detail: m[2].trim() } : null;
}

/**
 * `warning` of a `ready` session is `<code>: <detail>`. Only `default_branch_pending` is known: the default
 * branch changed but files in the working copy stop the checkout, so the session stays on its old branch.
 * A code we do not know is shown as the server wrote it.
 */
export function sessionWarning(warning: string | null | undefined): { code: string | null; detail: string } | null {
  const w = (warning ?? "").trim();
  if (!w) return null;
  const m = /^(default_branch_pending)\b[:\s-]*(.*)$/s.exec(w);
  return m ? { code: m[1], detail: m[2].trim() } : { code: null, detail: w };
}

/**
 * A push that failed after the commit went through. The server relays git's
 * stderr untouched, so say what it usually means: no (or the wrong) git
 * credential on the project. The raw text stays available as `detail`.
 */
export function pushFailure(error: unknown): { message: string; detail: string | null; credential?: false } {
  // The server refused the push itself (the repository was replaced): a git credential would not help.
  const said = conflictSentence(error);
  if (said) return { message: said, detail: null, credential: false };
  const kind = dbtErrorKind(error);
  if (kind !== "other") return { message: dbtErrorMessage(error, "The push failed."), detail: null };
  const raw = error instanceof Error ? error.message.trim() : "";
  return {
    message:
      "Your changes are committed, but pushing them to the remote failed. This usually means the project has no git credential, or the one attached cannot write to this repository. Attach a git credential with write access in the project settings, then try again.",
    detail: raw || null,
  };
}

export const MANIFEST_UNAVAILABLE_MESSAGE = "There is no manifest to count against yet. Build or deploy this project first, then the count appears here.";
export const SELECTOR_REF_INVALID_MESSAGE = "The release, branch or environment this count looks at is not valid.";

/**
 * What the selector count says when the preview call is refused. `select` or `exclude` means the server
 * named that box in a 422 and the text belongs next to it; `line` is a state of the project (no manifest),
 * of the call, or a 422 that names neither box, and goes on the count line.
 */
export function selectorPreviewProblem(error: unknown, fallback: (e: unknown) => string): { where: "select" | "exclude" | "line"; text: string } {
  const kind = dbtErrorKind(error);
  if (kind === "selector_invalid" && error instanceof ApiError) {
    const text = errorText(error, "That is not a dbt selector.");
    // The server parses both boxes and names the one it refused ("select: ...", "exclude has more than ..."). A
    // reason that names neither (a bad depth, `@` with `+`) cannot be tied to a box, so it goes on the count line.
    const named = /^(?:invalid selector:\s*)?((?:select|exclude)\b.*)$/s.exec(text);
    // The server says "invalid selector: exclude has ..."; under the box the prefix only repeats the label, so it goes.
    return named ? { where: named[1].startsWith("select") ? "select" : "exclude", text: named[1] } : { where: "line", text };
  }
  if (kind === "manifest_unavailable") return { where: "line", text: MANIFEST_UNAVAILABLE_MESSAGE };
  if (error instanceof ApiError && error.status === 400) return { where: "line", text: SELECTOR_REF_INVALID_MESSAGE };
  return { where: "line", text: fallback(error) };
}

/** 403 `secret_bind_forbidden`: the environment names secrets, and the person may not bind them. */
export const SECRET_BIND_FORBIDDEN_TEXT = "You need the secret:use permission in this workspace to attach secrets to an environment. Ask a workspace admin, or remove the secrets from this form.";

/** The variable names a 422 `secret_not_found` points at (`details.variables`); empty when the server named none. */
export function secretNotFoundVariables(error: unknown): string[] {
  if (!(error instanceof ApiError)) return [];
  const d = (error.body as { details?: { variables?: unknown } } | undefined)?.details;
  return Array.isArray(d?.variables) ? d.variables.filter((v): v is string => typeof v === "string") : [];
}

/** A read that reading again cannot mend: the thing is gone, or may no longer be read. */
export const isFinalReadError = (error: unknown) => error instanceof ApiError && (error.status === 403 || error.status === 404);
