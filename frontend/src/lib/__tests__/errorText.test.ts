import { expect, test } from "vitest";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";

test("403 and 5xx get plain words, not the raw status text", () => {
  expect(errorText(new ApiError(403, "Forbidden"))).toMatch(/permission/);
  expect(errorText(new ApiError(500, ""))).toMatch(/server had a problem/);
});
test("a 4xx or 5xx keeps the server's sentence, with no 'Error:' prefix", () => {
  expect(errorText(new ApiError(409, "A dataset with this name exists."))).toBe("A dataset with this name exists.");
  expect(errorText(new ApiError(500, "the database is unavailable"))).toBe("the database is unavailable");
});
test("unknown values fall back", () => {
  expect(errorText(undefined)).toBe("Something went wrong. Try again.");
  expect(errorText({}, "x")).toBe("x");
});

test("a 403 keeps a specific reason from the server", () => {
  expect(errorText(new ApiError(403, "requires ws_admin"))).toBe("requires ws_admin");
});
test("a 403 with an empty or bare 'forbidden' message gets the plain sentence", () => {
  for (const m of ["", "  ", "forbidden", "Forbidden", "FORBIDDEN"]) {
    expect(errorText(new ApiError(403, m))).toMatch(/permission/);
  }
});

test("a request that never got an answer says so, not the browser's 'Failed to fetch'", () => {
  for (const m of ["Failed to fetch", "NetworkError when attempting to fetch resource.", "Load failed"]) {
    expect(errorText(new TypeError(m))).toMatch(/Could not reach the server/);
  }
  expect(errorText(new TypeError("x is not a function"), "fallback")).toBe("x is not a function");
});
