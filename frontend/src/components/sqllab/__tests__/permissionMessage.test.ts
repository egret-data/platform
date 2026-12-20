import { describe, expect, test } from "vitest";
import { ApiError } from "@/api/client";
import {
  isQueryRunForbidden,
  sqlLabRefusalMessage,
  SQL_LAB_PERMISSION_MESSAGE,
} from "@/components/sqllab/permissionMessage";

describe("SQL Lab refusal wording (KI-385)", () => {
  test("a bare 403 forbidden for a caller without query:run is the query:run permission refusal", () => {
    expect(isQueryRunForbidden(new ApiError(403, "forbidden"), false)).toBe(true);
    expect(sqlLabRefusalMessage(new ApiError(403, "forbidden"), "fallback", false)).toBe(SQL_LAB_PERMISSION_MESSAGE);
  });

  test("feature_disabled keeps its own message even when the text is forbidden", () => {
    const err = new ApiError(403, "forbidden", "feature_disabled");
    expect(isQueryRunForbidden(err, false)).toBe(false);
    expect(sqlLabRefusalMessage(err, "fallback", false)).toBe("fallback");
    const realistic = new ApiError(403, "feature disabled: SQL Lab", "feature_disabled");
    expect(isQueryRunForbidden(realistic, false)).toBe(false);
    expect(sqlLabRefusalMessage(realistic, "fallback", false)).toBe("feature disabled: SQL Lab");
  });

  test("a policy denial keeps its own message", () => {
    const err = new ApiError(403, "data access denied", "data_access_denied");
    expect(isQueryRunForbidden(err, false)).toBe(false);
    expect(sqlLabRefusalMessage(err, "fallback", false)).toBe("data access denied");
  });

  test("a caller who holds query:run is never told a 403 is the missing permission", () => {
    expect(isQueryRunForbidden(new ApiError(403, "forbidden"), true)).toBe(false);
    expect(sqlLabRefusalMessage(new ApiError(403, "forbidden"), "fallback", true)).toBe("fallback");
  });

  test("non-403 errors are not permission refusals", () => {
    expect(isQueryRunForbidden(new ApiError(502, "forbidden"), false)).toBe(false);
  });
});
