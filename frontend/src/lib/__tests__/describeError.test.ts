import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { describeError, looksRaw } from "@/lib/describeError";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";

describe("describeError (KI-400)", () => {
  it("never makes a 5xx body the sentence; it goes to details with the status and code", () => {
    const d = describeError(new ApiError(500, "pq: connection refused", "db_down"));
    expect(d.summary).toBe(SERVER_ERROR_TEXT);
    expect(d.details).toBe("HTTP 500 · code: db_down · pq: connection refused");
  });

  it("adds the request id to a 5xx sentence when the API sent one", () => {
    const d = describeError(new ApiError(500, "boom", undefined, { request_id: "req-7" }));
    expect(d.summary).toBe(`${SERVER_ERROR_TEXT} (Request id: req-7)`);
    expect(d.details).toBe("HTTP 500 · boom");
  });

  it("keeps a 4xx sentence the server worded for the reader, code in details", () => {
    const d = describeError(new ApiError(404, "catalog not found", "not_found"));
    expect(d).toEqual({ summary: "catalog not found", details: "HTTP 404 · code: not_found" });
  });

  it("hides a 4xx message that is raw JSON, HTML, a stack trace, SQL, multi-line or long", () => {
    for (const m of [
      '{"error":"x"}',
      '["a"]',
      "<html><body>Bad Gateway</body></html>",
      "at Object.foo (/app/x.js:1:2)",
      "SELECT * FROM users WHERE id = 1",
      "line one\nline two",
      "x".repeat(161),
    ]) {
      expect(looksRaw(m)).toBe(true);
      const d = describeError(new ApiError(400, m));
      expect(d.summary).toBe("");
      expect(d.details).toContain(m.trim());
    }
    expect(looksRaw("name already taken")).toBe(false);
  });

  it("treats a bare HTTP status phrase as no sentence, details kept", () => {
    const d = describeError(new ApiError(400, "Bad Request"));
    expect(d.summary).toBe("");
    expect(d.details).toBe("HTTP 400 · Bad Request");
  });

  it("says a dropped connection in plain words", () => {
    expect(describeError(new TypeError("Failed to fetch")).summary).toMatch(/Could not reach the server/);
  });

  it("never makes a raw JS Error message (no status) the sentence; it goes to details", () => {
    expect(describeError(new Error("Cannot read properties of undefined (reading 'x')"))).toEqual({
      summary: "Something went wrong.",
      details: "Cannot read properties of undefined (reading 'x')",
    });
    expect(describeError(new Error(""))).toEqual({ summary: "", details: undefined });
  });
});
