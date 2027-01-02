import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { dbtErrorKind, dbtErrorMessage, isDbtNotConfigured, selectorPreviewProblem, sessionFailure, sessionWarning } from "../dbtErrors";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";

describe("dbtErrorKind", () => {
  it("reads the code the contract defines", () => {
    expect(dbtErrorKind(new ApiError(409, "x", "session_not_ready"))).toBe("session_not_ready");
    expect(dbtErrorKind(new ApiError(409, "x", "file_changed"))).toBe("file_changed");
    expect(dbtErrorKind(new ApiError(422, "x", "protected_branch"))).toBe("protected_branch");
    expect(dbtErrorKind(new ApiError(422, "x", "personal_schema_unsupported"))).toBe("personal_schema_unsupported");
    expect(dbtErrorKind(new ApiError(409, "x", "path_exists"))).toBe("path_exists");
    expect(dbtErrorKind(new ApiError(422, "x", "repo_host_blocked"))).toBe("repo_host_blocked");
  });
  it("tells every 409 and 422 refusal apart by code", () => {
    const kinds = [
      new ApiError(409, "x", "session_not_ready"),
      new ApiError(409, "x", "file_changed"),
      new ApiError(409, "x", "path_exists"),
      new ApiError(422, "x", "protected_branch"),
      new ApiError(422, "x", "repo_host_blocked"),
    ].map(dbtErrorKind);
    expect(new Set(kinds).size).toBe(5);
  });
  it("tells the two 409s apart by code, not by status", () => {
    expect(dbtErrorKind(new ApiError(409, "x", "session_not_ready"))).not.toBe(dbtErrorKind(new ApiError(409, "x", "file_changed")));
    expect(dbtErrorKind(new ApiError(409, "x"))).toBe("other");
  });
  it("falls back to the status for 403, 404 and a code-less 501", () => {
    expect(dbtErrorKind(new ApiError(403, "x"))).toBe("forbidden");
    expect(dbtErrorKind(new ApiError(404, "x"))).toBe("not_found");
    expect(dbtErrorKind(new ApiError(501, "x"))).toBe("not_implemented");
    expect(dbtErrorKind(new Error("boom"))).toBe("other");
  });
});

describe("dbtErrorMessage", () => {
  it("says to create a new project when the repository cannot change", () => {
    expect(dbtErrorMessage(new ApiError(409, "refused", "project_repository_in_use"), "fallback")).toBe(
      "This project already has pull requests. Create a new dbt project for another repository.",
    );
  });
  it("says what to do for a protected branch", () => {
    expect(dbtErrorMessage(new ApiError(422, "refused", "protected_branch"), "fallback")).toMatch(/Create a new branch/);
  });
  it("says what to do for each new refusal", () => {
    expect(dbtErrorMessage(new ApiError(409, "x", "path_exists"), "f")).toMatch(/already exists/);
    expect(dbtErrorMessage(new ApiError(422, "x", "repo_host_blocked"), "f")).toMatch(/internal network/);
    expect(dbtErrorMessage(new ApiError(409, "x", "session_not_ready"), "f")).toMatch(/try again/);
  });
  it("keeps the server's subdirectory words, naming the path and branch, and falls back without them", () => {
    const msg = "the project subdirectory is not in the repository (subdirectory 'nope/dir', branch 'trunk')";
    expect(dbtErrorMessage(new ApiError(422, msg, "subdirectory_not_found"), "f")).toBe(msg);
    expect(dbtErrorMessage(new ApiError(422, "", "subdirectory_not_found"), "f")).toMatch(/Subdirectory does not exist/);
  });
  it("uses the server's words for an uncoded 4xx, the shared sentence for a 5xx, then the fallback", () => {
    expect(dbtErrorMessage(new ApiError(409, "that name is taken"), "fallback")).toBe("that name is taken");
    expect(dbtErrorMessage(new ApiError(500, "disk full"), "fallback")).toBe(SERVER_ERROR_TEXT);
    expect(dbtErrorMessage("nope", "fallback")).toBe("fallback");
  });
  it("drops raw server text through looksRaw before showing it", () => {
    expect(dbtErrorMessage(new ApiError(400, "SELECT * FROM internal.secrets", "validation"), "fallback")).toMatch(/not valid/);
    expect(dbtErrorMessage(new ApiError(409, "Cannot open /app/egret/secret.key", "deploy_in_progress"), "fallback")).toMatch(/deployment/);
    expect(dbtErrorMessage(new ApiError(400, "limit must be between 1 and 100", "validation"), "fallback")).toMatch(/between 1 and 100/);
  });
});

describe("sessionFailure", () => {
  it("reads the code a failed session's error starts with", () => {
    expect(sessionFailure("subdirectory_not_found: the project subdirectory is not in the repository")).toEqual({
      code: "subdirectory_not_found",
      detail: "the project subdirectory is not in the repository",
    });
    expect(sessionFailure("default_branch_not_found: the default branch is not in the repository")?.code).toBe("default_branch_not_found");
  });
  it("leaves any other error, or none, to the plain screen", () => {
    expect(sessionFailure("Could not clone the repository.")).toBeNull();
    expect(sessionFailure("my_subdirectory_not_found: x")).toBeNull();
    expect(sessionFailure(null)).toBeNull();
    // working_copy_dirty is gone from the contract: it is an unknown error now.
    expect(sessionFailure("working_copy_dirty: x")).toBeNull();
  });
  it("knows both codes on the API errors", () => {
    expect(dbtErrorKind(new ApiError(422, "x", "subdirectory_not_found"))).toBe("subdirectory_not_found");
    expect(dbtErrorKind(new ApiError(422, "x", "default_branch_not_found"))).toBe("default_branch_not_found");
  });
});

describe("sessionWarning", () => {
  it("reads default_branch_pending and keeps the detail", () => {
    expect(sessionWarning("default_branch_pending: a.sql would be lost (+2 more)")).toEqual({ code: "default_branch_pending", detail: "a.sql would be lost (+2 more)" });
  });
  it("shows a code it does not know as written", () => {
    expect(sessionWarning("something_new: hi")).toEqual({ code: null, detail: "something_new: hi" });
  });
  it("is nothing when there is no warning", () => {
    expect(sessionWarning(null)).toBeNull();
    expect(sessionWarning(undefined)).toBeNull();
    expect(sessionWarning("  ")).toBeNull();
  });
});

describe("dbt_not_configured and session_tls_failed (503)", () => {
  it("reads both codes whatever the status", () => {
    expect(dbtErrorKind(new ApiError(503, "x", "dbt_not_configured"))).toBe("dbt_not_configured");
    expect(dbtErrorKind(new ApiError(503, "x", "session_tls_failed"))).toBe("session_tls_failed");
    expect(dbtErrorKind(new ApiError(503, "x"))).toBe("other");
  });
  it("says it in words, not in the server's text", () => {
    expect(dbtErrorMessage(new ApiError(503, "runner is None", "dbt_not_configured"), "f")).toMatch(/not switched on for this server.*administrator/);
    const tls = dbtErrorMessage(new ApiError(503, "rustls handshake", "session_tls_failed"), "f");
    expect(tls).toMatch(/Reopen the session/);
    expect(tls).toMatch(/secure connection between Egret and the dbt session/);
    expect(tls).not.toMatch(/\bCA\b/);
    expect(tls).not.toMatch(/rustls/);
  });
  it("tells the screen a retry is useless only for the first", () => {
    expect(isDbtNotConfigured(new ApiError(503, "x", "dbt_not_configured"))).toBe(true);
    expect(isDbtNotConfigured(new ApiError(503, "x", "session_tls_failed"))).toBe(false);
  });
});

describe("selectorPreviewProblem", () => {
  const other = () => "fallback";
  it("409 manifest_unavailable is a line about the project, in words", () => {
    const p = selectorPreviewProblem(new ApiError(409, "no manifest", "manifest_unavailable"), other);
    expect(p.where).toBe("line");
    expect(p.text).toMatch(/Build or deploy/);
  });
  it("422 selector_invalid belongs next to the box and keeps the server's reason", () => {
    expect(selectorPreviewProblem(new ApiError(422, "invalid selector: select: letters, digits and _ . : + @ * / , - and spaces only, none starting with `-`", "selector_invalid"), other)).toEqual({ where: "select", text: "select: letters, digits and _ . : + @ * / , - and spaces only, none starting with `-`" });
  });
  it("422 that names exclude belongs next to the Exclude box", () => {
    expect(selectorPreviewProblem(new ApiError(422, "invalid selector: exclude has more than 50 terms", "selector_invalid"), other)).toEqual({ where: "exclude", text: "exclude has more than 50 terms" });
  });
  it("422 that names neither box goes on the count line, not on a box", () => {
    expect(selectorPreviewProblem(new ApiError(422, "invalid selector: a depth is at most 20", "selector_invalid"), other)).toEqual({ where: "line", text: "invalid selector: a depth is at most 20" });
    expect(selectorPreviewProblem(new ApiError(422, "not supported in the preview: method `config:`", "selector_invalid"), other).where).toBe("line");
  });
  it("400 says the release or environment is not valid; anything else uses the fallback", () => {
    expect(selectorPreviewProblem(new ApiError(400, "bad ref"), other).text).toMatch(/not valid/);
    expect(selectorPreviewProblem(new ApiError(502, "x"), other)).toEqual({ where: "line", text: "fallback" });
  });
});

describe("planning codes", () => {
  const codes = [
    [400, "invalid_input"],
    [400, "invalid_cursor"],
    [400, "plan_search_invalid"],
    [403, "plan_not_author"],
    [409, "plan_issue_stale"],
    [409, "plan_parent_cycle"],
    [409, "plan_depth_limit"],
    [409, "plan_children_limit"],
    [409, "plan_label_exists"],
    [409, "plan_milestone_exists"],
    [409, "plan_branch_exists"],
    [409, "plan_limit_reached"],
    [409, "plan_link_from_description"],
    [422, "plan_parent_not_found"],
    [422, "plan_label_not_found"],
    [422, "plan_milestone_not_found"],
    [422, "plan_person_not_allowed"],
    [422, "plan_no_git_host"],
    [422, "plan_text_too_long"],
    [422, "plan_too_many"],
  ] as const;
  it("reads every planning code as itself and says what to do next", () => {
    for (const [status, code] of codes) {
      const error = new ApiError(status, "", code);
      expect(dbtErrorKind(error)).toBe(code);
      const sentence = dbtErrorMessage(error, "fallback");
      expect(sentence.length, code).toBeGreaterThan(20);
      expect(sentence, code).not.toBe("fallback");
    }
  });
  it("invalid_input keeps the server's own sentence when it has one", () => {
    expect(dbtErrorMessage(new ApiError(400, "engine_database_id: dbt supports Trino and StarRocks, not postgres", "invalid_input"), "f")).toBe(
      "engine_database_id: dbt supports Trino and StarRocks, not postgres",
    );
  });
  it("invalid_cursor keeps the old text on the existing pages", () => {
    expect(dbtErrorMessage(new ApiError(400, "invalid cursor", "invalid_cursor"), "f")).toBe("invalid cursor");
  });
  it("plan_not_author names comments and issues, and plan_limit_reached names comments", () => {
    expect(dbtErrorMessage(new ApiError(403, "", "plan_not_author"), "f")).toMatch(/comment or issue/);
    expect(dbtErrorMessage(new ApiError(409, "", "plan_limit_reached"), "f")).toMatch(/comments/);
  });
});

describe("an uncoded conflict worded for the reader", () => {
  const long = `The repository under this name is not the one this project is connected to. ${"Nothing is written. ".repeat(8)}`.trim();

  it("is shown however long it is", () => {
    expect(dbtErrorMessage(new ApiError(409, `conflict: ${long}`), "Could not merge.")).toBe(long);
  });

  it.each([
    ["a raw database message", "conflict: ERROR: duplicate key value violates unique constraint", 409, undefined],
    ["a coded refusal", `conflict: ${long}`, 409, "something_new"],
    ["another status", `conflict: ${long}`, 400, undefined],
  ])("keeps the fallback for %s", (_, message, status, code) => {
    expect(dbtErrorMessage(new ApiError(status, message, code), "Could not merge.")).toBe("Could not merge.");
  });
});

describe("the codes of releases and tries", () => {
  it.each([
    "airflow_try_running",
    "airflow_deploy_open",
    "airflow_dag_busy",
    "airflow_needs_approval",
    "airflow_safe_publish",
    "airflow_environment_mapped",
    "airflow_pointer_held",
    "airflow_not_ready",
    "airflow_check_not_passed",
    "airflow_dag_unknown",
    "airflow_production_try",
  ])("knows %s", (code) => {
    expect(dbtErrorKind(new ApiError(409, "no", code))).toBe(code);
  });
});
