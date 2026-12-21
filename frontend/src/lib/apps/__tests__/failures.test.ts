import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { describeFailure } from "@/lib/apps/failures";

describe("describeFailure", () => {
  it("never shows a raw 500 body", () => {
    const f = describeFailure(new ApiError(500, '{"error":"pq: boom"}'));
    expect(f.message).toBe(SERVER_ERROR_TEXT);
  });

  it("keeps a readable 502 sentence", () => {
    const f = describeFailure(new ApiError(502, "apps origin did not answer"));
    expect(f.message).toBe("apps origin did not answer");
  });

  it("keeps the server's 409 sentence", () => {
    const f = describeFailure(new ApiError(409, "conflict: app is trashed"), "run");
    expect(f.message).toBe("conflict: app is trashed");
  });

  it("keeps the 403 and 404 panels unchanged", () => {
    expect(describeFailure(new ApiError(403, "forbidden"), "run").title).toBe("You can't open this app");
    expect(describeFailure(new ApiError(404, "not found")).title).toBe("App not found");
  });
});
