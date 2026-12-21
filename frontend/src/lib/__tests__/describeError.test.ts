import { describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import { describeError, looksRaw } from "@/lib/describeError";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";

describe("describeError (KI-400)", () => {
  it("never makes a 500 body the sentence; it goes to details with the status and code", () => {
    const d = describeError(new ApiError(500, "pq: connection refused", "db_down"));
    expect(d.summary).toBe(SERVER_ERROR_TEXT);
    expect(d.details).toBe("HTTP 500 · code: db_down · pq: connection refused");
  });

  it("adds the request id to a 5xx sentence when the API sent one", () => {
    const d = describeError(new ApiError(500, "boom", undefined, { request_id: "req-7" }));
    expect(d.summary).toBe(`${SERVER_ERROR_TEXT} (Request id: req-7)`);
    expect(d.details).toBe("HTTP 500 · boom");
  });

  it("keeps a readable upstream 502/503/504 sentence and request id; raw text falls back to the shared sentence", () => {
    for (const status of [502, 503, 504]) {
      expect(describeError(new ApiError(status, "warehouse unavailable"))).toEqual({
        summary: "warehouse unavailable",
        details: `HTTP ${status}`,
      });
      expect(describeError(new ApiError(status, "warehouse unavailable", undefined, undefined, "req-9")).summary).toBe(
        "warehouse unavailable (Request id: req-9)",
      );
      expect(describeError(new ApiError(status, "<html>Bad Gateway</html>")).summary).toBe(SERVER_ERROR_TEXT);
    }
    expect(describeError(new ApiError(500, "warehouse unavailable"))).toEqual({
      summary: SERVER_ERROR_TEXT,
      details: "HTTP 500 · warehouse unavailable",
    });
  });

  it("keeps a 4xx sentence the server worded for the reader, code in details", () => {
    const d = describeError(new ApiError(404, "catalog not found", "not_found"));
    expect(d).toEqual({ summary: "catalog not found", details: "HTTP 404 · code: not_found" });
  });

  it("keeps a 4xx sentence that merely contains SQL words or starts with 'At'", () => {
    for (const m of [
      "At least one column is required",
      "At most 5 owners allowed",
      "Select at least one column from the list",
      "Create table failed: name taken",
      "At least one format version is required",
    ]) {
      expect(looksRaw(m)).toBe(false);
      expect(describeError(new ApiError(400, m))).toEqual({ summary: m, details: "HTTP 400" });
    }
  });

  it("hides a 4xx message that is raw JSON, HTML, a stack trace, SQL, a path, a Postgres error, multi-line or long", () => {
    for (const m of [
      '{"error":"x"}',
      '["a"]',
      "<html><body>Bad Gateway</body></html>",
      "at Object.foo (/app/x.js:1:2)",
      "at x.y(File.java:12)",
      "SELECT * FROM users WHERE id = 1",
      "SELECT 1",
      "Cannot open /srv/egret/warehouse/orders.csv",
      "C:\\Program Files\\egret\\config.yaml",
      'ERROR: duplicate key value violates unique constraint "orders_pkey"',
      'SQLSTATE 23505: duplicate key value violates unique constraint "orders_pkey"',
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
