import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { dbtErrorKind, dbtErrorMessage, isPreviewSwitchedOff } from "../dbtErrors";
import { CHECK_ORDER, CHECK_TITLE, crActions, eventText, orderedChecks, safeHostUrl } from "@/routes/dbt/changes/crStatus";
import { statusLabel } from "@/routes/dbt/deploy/deployStatus";

const can = (o: Partial<Record<"edit" | "close" | "reopen" | "rerun_ci" | "preview", boolean>>) => ({ edit: false, close: false, reopen: false, rerun_ci: false, preview: false, ...o });

describe("crActions: the server's viewer_can decides, the status narrows it", () => {
  it("offers nothing the server did not allow", () => {
    expect(crActions({ status: "open", viewer_can: can({}) })).toEqual({ edit: false, close: false, reopen: false, rerun: false, preview: false });
  });
  it("close and re-run only on an open request; reopen only on a closed one", () => {
    const all = can({ edit: true, close: true, reopen: true, rerun_ci: true, preview: true });
    expect(crActions({ status: "open", viewer_can: all })).toMatchObject({ close: true, reopen: false, rerun: true });
    expect(crActions({ status: "closed", viewer_can: all })).toMatchObject({ close: false, reopen: true, rerun: false });
    expect(crActions({ status: "merged", viewer_can: all })).toMatchObject({ close: false, reopen: false, rerun: false });
  });
});

describe("safeHostUrl", () => {
  it("follows http(s) and nothing else", () => {
    expect(safeHostUrl("https://github.com/acme/shop/pull/3")).toBe("https://github.com/acme/shop/pull/3");
    expect(safeHostUrl("javascript:alert(1)")).toBeNull();
    expect(safeHostUrl("data:text/html,x")).toBeNull();
    expect(safeHostUrl("not a url")).toBeNull();
    expect(safeHostUrl(null)).toBeNull();
  });
});

describe("orderedChecks", () => {
  it("always lists the five checks in CI order, a missing one as queued", () => {
    const got = orderedChecks({ checks: [{ name: "tests", status: "passed" }, { name: "parse", status: "passed" }] });
    expect(got.map((c) => c.name)).toEqual([...CHECK_ORDER]);
    expect(got.map((c) => c.status)).toEqual(["passed", "queued", "queued", "queued", "passed"]);
  });
  it("puts DAGs load after impact, when the run has it", () => {
    const got = orderedChecks({ checks: [{ name: "dags-load", status: "passed" }, { name: "custom", status: "passed" }] });
    expect(got.map((c) => c.name)).toEqual(["parse", "lint", "impact", "dags-load", "slim-build", "tests", "custom"]);
    expect(CHECK_TITLE["dags-load"]).toBe("DAGs load");
  });
  it("adds no DAGs load to a run without it", () => {
    expect(orderedChecks({ checks: [] }).map((c) => c.name)).not.toContain("dags-load");
  });
  it("keeps a check this client does not know after the five", () => {
    expect(orderedChecks({ checks: [{ name: "custom", status: "failed" }] }).at(-1)?.name).toBe("custom");
  });
});

describe("eventText", () => {
  it("names a commit and humanizes an event it does not know", () => {
    expect(eventText({ kind: "head_updated", data: { sha: "a1b2c3d4e5f6" } })).toBe("New commit pushed (a1b2c3d)");
    expect(eventText({ kind: "brand_new_thing", data: {} })).toBe("Brand new thing");
  });
});

describe("every P4.2 error reads as a sentence, never as its code", () => {
  const codes = [
    "git_host_not_connected", "git_host_unauthorized", "git_host_unreachable", "git_host_error", "branch_not_on_remote", "base_equals_head", "branch_without_commits",
    "change_request_exists", "change_request_not_found", "change_request_merged", "ci_not_configured", "ci_in_progress", "ci_not_ready",
    "plan_not_ready", "model_not_built", "preview_forbidden", "preview_timeout", "preview_failed", "no_baseline_release", "wap_adoption_required", "grant_not_effective", "wap_macro_conflict", "wap_catalog_mismatch", "wap_unsupported_engine", "release_data_gone",
  ];
  it.each(codes)("%s", (code) => {
    const e = new ApiError(422, "server text", code);
    expect(dbtErrorKind(e)).toBe(code);
    const msg = dbtErrorMessage(e, "fallback");
    expect(msg).not.toContain(code);
    // `generate_schema_name` is the macro's own name, not a code.
    expect(msg.replace("generate_schema_name", "")).not.toContain("_");
    expect(msg.length).toBeGreaterThan(30);
  });
  it("says the plan is ready after CI passes", () => {
    expect(dbtErrorMessage(new ApiError(404, "plan not ready", "plan_not_ready"), "x")).toContain("The plan is ready after CI passes");
  });
  it("a bad preview limit is a plain 400 and reads as a row-count hint", () => {
    expect(dbtErrorMessage(new ApiError(400, "invalid input: limit must be between 1 and 100"), "x")).toBe("Choose a number of rows between 1 and 100.");
  });
  it("tells a switched-off preview from a missing change request or model", () => {
    expect(isPreviewSwitchedOff(new ApiError(404, "preview not found"))).toBe(true);
    expect(isPreviewSwitchedOff(new ApiError(404, "x", "model_not_built"))).toBe(false);
    expect(isPreviewSwitchedOff(new ApiError(404, "x", "change_request_not_found"))).toBe(false);
    expect(isPreviewSwitchedOff(new ApiError(403, "x", "preview_forbidden"))).toBe(false);
  });
  it("preview_forbidden means no read access to the published table, and says nothing about masks", () => {
    const msg = dbtErrorMessage(new ApiError(403, "no read on analytics.marts.orders", "preview_forbidden"), "x");
    expect(msg).toBe("You don't have read access to this model's published table.");
    expect(msg).not.toMatch(/mask|row filter/i);
  });
  it("preview_timeout and preview_failed read as their own sentences", () => {
    expect(dbtErrorMessage(new ApiError(504, "x", "preview_timeout"), "x")).toBe("The preview took longer than 30 seconds. Try fewer rows.");
    expect(dbtErrorMessage(new ApiError(409, "x", "preview_failed"), "x")).toBe("The engine could not run the preview.");
  });
});

describe("inbox status of a change request", () => {
  it("is a phrase, not the code", () => {
    expect(statusLabel("ci_failed")).toBe("CI failed");
    expect(statusLabel("merged")).toBe("Merged by someone else");
    expect(statusLabel("closed")).toBe("Closed by someone else");
  });
});
