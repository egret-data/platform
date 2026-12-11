import { expect, test } from "vitest";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";

test("403 and 5xx get plain words, not the raw status text", () => {
  expect(errorText(new ApiError(403, "Forbidden"))).toMatch(/permission/);
  expect(errorText(new ApiError(500, "Internal Server Error"))).toMatch(/server had a problem/);
});
test("a 4xx keeps the server's sentence, with no 'Error:' prefix", () => {
  expect(errorText(new ApiError(409, "A dataset with this name exists."))).toBe("A dataset with this name exists.");
});
test("unknown values fall back", () => {
  expect(errorText(undefined)).toBe("Something went wrong. Try again.");
  expect(errorText({}, "x")).toBe("x");
});
