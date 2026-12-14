import { describe, expect, it } from "vitest";
import { designErrorText } from "@/routes/pipelines/designs/designUi";

// The 19 codes of the Designs API (crates/egret-dbt-api, `codes::DESIGN_*`).
const CODES = [
  "design_not_editor", "design_self_approval", "design_not_found", "design_revision_not_found", "design_exists",
  "design_stale", "design_bad_state", "design_in_use", "design_project_mismatch", "design_invalid_name",
  "design_invalid_title", "design_deadline_invalid", "design_too_many_items", "design_owner_invalid",
  "design_body_too_large", "design_empty", "design_reason_required", "design_comment_empty", "design_comment_too_long",
];

describe("designErrorText", () => {
  it.each(CODES)("%s has its own sentence, not the server's raw text", (code) => {
    const text = designErrorText({ code, message: "RAW" }, "fallback");
    expect(text).not.toBe("RAW");
    expect(text).not.toBe("fallback");
  });
  it("keeps the server's message for an unknown code, then the fallback", () => {
    expect(designErrorText({ code: "x", message: " Boom " }, "fb")).toBe("Boom");
    expect(designErrorText(null, "fb")).toBe("fb");
  });
});

import { PIPELINE_STAGE_LABEL, PIPELINE_STAGE_TONE } from "@/routes/pipelines/designs/designUi";

describe("pipeline stage chip", () => {
  it("names every stage the API can send, with a word of its own", () => {
    expect(PIPELINE_STAGE_LABEL).toEqual({ designing: "In design", in_review: "In review", deployed: "Deployed", failing: "Failing" });
    expect(Object.keys(PIPELINE_STAGE_TONE).sort()).toEqual(Object.keys(PIPELINE_STAGE_LABEL).sort());
  });
});
