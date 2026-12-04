import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { dbtErrorKind, dbtErrorMessage } from "../dbtErrors";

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
  it("says what to do for a protected branch", () => {
    expect(dbtErrorMessage(new ApiError(422, "refused", "protected_branch"), "fallback")).toMatch(/Create a new branch/);
  });
  it("says what to do for each new refusal", () => {
    expect(dbtErrorMessage(new ApiError(409, "x", "path_exists"), "f")).toMatch(/already exists/);
    expect(dbtErrorMessage(new ApiError(422, "x", "repo_host_blocked"), "f")).toMatch(/internal network/);
    expect(dbtErrorMessage(new ApiError(409, "x", "session_not_ready"), "f")).toMatch(/try again/);
  });
  it("uses the server's words for an uncoded error, then the fallback", () => {
    expect(dbtErrorMessage(new ApiError(500, "disk full"), "fallback")).toBe("disk full");
    expect(dbtErrorMessage("nope", "fallback")).toBe("fallback");
  });
});
