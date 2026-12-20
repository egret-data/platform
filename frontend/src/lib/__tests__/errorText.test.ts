import { expect, test } from "vitest";
import { ApiError } from "@/api/client";
import { errorText, SERVER_ERROR_TEXT } from "@/lib/errorText";

test("a 403 with an empty or bare 'forbidden' message gets the plain sentence", () => {
  for (const m of ["", "  ", "forbidden", "Forbidden", "FORBIDDEN"]) {
    expect(errorText(new ApiError(403, m))).toMatch(/permission/);
  }
});

test("a 403 keeps a specific reason from the server", () => {
  expect(errorText(new ApiError(403, "requires ws_admin"))).toBe("requires ws_admin");
});

test("a 5xx never echoes the response body: one sentence, plus the request id when the API sent one", () => {
  for (const e of [
    new ApiError(500, "boom (simulated)"),
    new ApiError(500, "the database is unavailable"),
    new ApiError(502, "<html><body>Bad Gateway</body></html>"),
    new ApiError(503, ""),
  ]) {
    expect(errorText(e)).toBe(SERVER_ERROR_TEXT);
  }
  expect(errorText(new ApiError(500, "boom", undefined, { request_id: "req-123" }))).toBe(
    `${SERVER_ERROR_TEXT} (Request id: req-123)`,
  );
  expect(errorText(new ApiError(503, "boom", undefined, undefined, "rid-9"))).toContain("rid-9");
  expect(errorText(new ApiError(500, "boom (simulated)"))).not.toContain("boom");
});

test("a 4xx keeps the server's short sentence, with no 'Error:' prefix", () => {
  expect(errorText(new ApiError(409, "A dataset with this name exists."))).toBe("A dataset with this name exists.");
  expect(errorText(new ApiError(404, "catalog not found"))).toBe("catalog not found");
});

test("a 4xx raw body (HTML, JSON, stack trace, SQL, bare status text) falls back to the caller's sentence", () => {
  for (const m of [
    "<html><body>Bad Gateway</body></html>",
    '{"error":"x"}',
    "at Object.foo (/app/x.js:1:2)",
    "SELECT * FROM secrets WHERE id = 1",
    "Bad Request",
  ]) {
    expect(errorText(new ApiError(400, m), "Could not load this page.")).toBe("Could not load this page.");
  }
});

test("unknown values fall back", () => {
  expect(errorText(undefined)).toBe("Something went wrong. Try again.");
  expect(errorText({}, "x")).toBe("x");
});

test("a request that never got an answer says so, not the browser's 'Failed to fetch'", () => {
  for (const m of ["Failed to fetch", "NetworkError when attempting to fetch resource.", "Load failed"]) {
    expect(errorText(new TypeError(m))).toMatch(/Could not reach the server/);
  }
  expect(errorText(new TypeError("x is not a function"), "fallback")).toBe("x is not a function");
});
