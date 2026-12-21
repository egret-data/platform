import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { DBT_NOT_CONFIGURED_MESSAGE, KIND_NOT_SUPPORTED_TEXT, dbtErrorMessage } from "../dbtErrors";
import { pipelineErrorText } from "@/routes/dbt/pipelines/pipelineModel";

const FALLBACK = "Could not do that.";

describe("pipelineErrorText", () => {
  it("never prints a raw code or a 500 body as the message", () => {
    for (const m of ["plan_unknown_thing", "error", "", "partition_invalid"]) {
      expect(pipelineErrorText(new ApiError(500, m), FALLBACK)).toBe(SERVER_ERROR_TEXT);
    }
    expect(pipelineErrorText(new ApiError(500, '{"error":"pq: boom"}'), FALLBACK)).toBe(SERVER_ERROR_TEXT);
  });
  it("falls back for a code the UI does not know, even with prose from the server", () => {
    expect(pipelineErrorText(new ApiError(422, "Something internal happened at x.rs:12", "brand_new_code"), FALLBACK)).toBe(FALLBACK);
    expect(pipelineErrorText(new ApiError(422, "brand_new_code", "brand_new_code"), FALLBACK)).toBe(FALLBACK);
  });
  it("keeps a plain sentence from the server when it has no code on a 4xx", () => {
    expect(pipelineErrorText(new ApiError(422, "The store is down."), FALLBACK)).toBe("The store is down.");
  });
  it("keeps a readable 502 sentence", () => {
    expect(pipelineErrorText(new ApiError(502, "The engine did not answer."), FALLBACK)).toBe("The engine did not answer.");
  });
  it("names the permission on a 403, and never prints a raw code there either", () => {
    expect(pipelineErrorText(new ApiError(403, "You need the pipeline:manage permission."), FALLBACK)).toBe("You need the pipeline:manage permission.");
    expect(pipelineErrorText(new ApiError(403, "forbidden", "forbidden"), FALLBACK)).toBe("You do not have permission for this.");
    expect(pipelineErrorText(new ApiError(403, ""), FALLBACK)).toBe("You do not have permission for this.");
  });
  it("uses the words of a known code, and a route's own words when it gives them", () => {
    expect(pipelineErrorText(new ApiError(422, "x", "partition_invalid"), FALLBACK)).toBe("That day is outside the range this pipeline can run.");
    expect(pipelineErrorText(new ApiError(422, "x", "partition_invalid"), FALLBACK, { partition_invalid: "Mine." })).toBe("Mine.");
  });
  it("uses one sentence for the codes the run pages and the pipeline pages share", () => {
    expect(pipelineErrorText(new ApiError(400, "x", "kind_not_supported"), FALLBACK)).toBe(KIND_NOT_SUPPORTED_TEXT);
    expect(dbtErrorMessage(new ApiError(400, "x", "kind_not_supported"), FALLBACK)).toBe(KIND_NOT_SUPPORTED_TEXT);
    expect(pipelineErrorText(new ApiError(503, "x", "dbt_not_configured"), FALLBACK)).toBe(DBT_NOT_CONFIGURED_MESSAGE);
    expect(dbtErrorMessage(new ApiError(503, "x", "dbt_not_configured"), FALLBACK)).toBe(DBT_NOT_CONFIGURED_MESSAGE);
  });
});
