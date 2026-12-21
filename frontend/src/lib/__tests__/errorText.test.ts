import { expect, test } from "vitest";
import { ApiError } from "@/api/client";
import { errorText, looksRaw, SERVER_ERROR_TEXT } from "@/lib/errorText";

test("a 403 with an empty or bare 'forbidden' message gets the plain sentence", () => {
  for (const m of ["", "  ", "forbidden", "Forbidden", "FORBIDDEN"]) {
    expect(errorText(new ApiError(403, m))).toMatch(/permission/);
  }
});

test("a 403 keeps a specific reason from the server", () => {
  expect(errorText(new ApiError(403, "requires ws_admin"))).toBe("requires ws_admin");
});

test("a 4xx sentence that mentions an API route or a quoted namespace-file name stays visible", () => {
  for (const m of [
    "engine {} is provisioned: update it with PUT /api/control-plane/engines/{id}",
    "a user is explained by POST /perm/explain; this route takes a group or a role",
    "namespace file '/fu/nope.txt' does not exist in namespace 'w9b.fn'",
  ]) {
    expect(looksRaw(m)).toBe(false);
    expect(errorText(new ApiError(400, m), "fallback")).toBe(m);
  }
});

test("filesystem paths stay raw even after an HTTP verb or inside quotes", () => {
  for (const m of [
    "Cannot open '/srv/egret/warehouse/orders.csv' for reading",
    'failed to read "/var/lib/egret/data/x.parquet" from disk',
    "error: POST /var/lib/egret/secret/key.pem refused",
    ...["srv", "var", "etc", "home", "tmp", "usr", "opt", "root", "data", "mnt"].map(
      (root) => `Cannot open '/${root}/egret/file.csv' for reading`,
    ),
    "failed to read 'C:\\egret\\config.yaml' from disk",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
});

test("any absolute path is raw except API routes, whichever root it starts under", () => {
  for (const m of [
    "Cannot open '/app/egret/file.csv' for reading",
    "failed to read '/egret/data/orders.parquet' from disk",
    "cannot read /workspace/orders/model.sql",
    "Cannot open /warehouse/orders/part-000.parquet",
    "Cannot open '/srv/egret/warehouse/orders.csv' for reading",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
  for (const m of [
    "/api/v1/workspaces",
    "GET /api/v1/workspaces",
    "PUT /api/control-plane/engines/{id}",
    "POST /perm/explain",
  ]) {
    expect(looksRaw(m)).toBe(false);
  }
});

test("a traversal disguised under an API prefix stays raw", () => {
  for (const m of [
    "failed reading /api/../etc/passwd",
    "Cannot open /api/../../var/lib/egret/secret.key",
    "open /data-api/../root/.ssh/id_rsa",
    "failed reading /api/%2e%2e/etc/passwd",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
  for (const m of [
    "engine {} is provisioned: update it with PUT /api/control-plane/engines/{id}",
    "a user is explained by POST /perm/explain; this route takes a group or a role",
  ]) {
    expect(looksRaw(m)).toBe(false);
    expect(errorText(new ApiError(400, m), "fallback")).toBe(m);
  }
});

test("a trailing ellipsis is not path traversal; traversal segments and %2e stay raw", () => {
  for (const m of ["Loading...", "wait...", "a...b", "Loading results from GET /api/v1/jobs...", "GET /api/v1/jobs/..."]) {
    expect(looksRaw(m)).toBe(false);
    expect(errorText(new ApiError(400, m), "fallback")).toBe(m);
  }
  for (const m of ["../etc/passwd", "a/../b", "..", "%2e%2e/x", "%2E"]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
});

test("traversal after a space, quote, =, ( or : stays raw", () => {
  for (const m of [
    "see ../etc/passwd",
    "open ../secret",
    "x=../y",
    "bad (../x)",
    "cannot open '../secret'",
    'cannot open "../secret"',
    "path:../etc/passwd",
    "..\\..\\win",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
});

test("a message is raw past 160 chars unless allowLong is set", () => {
  const longValid =
    "The column could not be found in this dataset because it was removed in a later revision; refresh the page and choose another column that still exists in the schema.";
  expect(longValid.length).toBeGreaterThan(160);
  expect(looksRaw("A".repeat(160))).toBe(false);
  expect(looksRaw("A".repeat(161))).toBe(true);
  expect(looksRaw(longValid)).toBe(true);
  expect(looksRaw(longValid, { allowLong: true })).toBe(false);
  expect(looksRaw("A".repeat(500), { allowLong: true })).toBe(false);
  expect(looksRaw(`${"A".repeat(200)} /srv/egret/secret.key`, { allowLong: true })).toBe(true);
  expect(errorText(new ApiError(400, "A".repeat(161)), "fallback")).toBe("fallback");
});

test("a SQL statement after a prefix label is still raw", () => {
  for (const m of [
    "failed: SELECT * FROM b",
    "query failed: SELECT id FROM orders WHERE id = 1",
    "boom; DELETE FROM users WHERE id = 1",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
});

test("real filesystem leaks stay raw", () => {
  for (const m of [
    "No such file /srv/egret/data/x.parquet",
    "Cannot open /srv/egret/warehouse/orders.csv",
    "/srv/egret/warehouse/orders.csv",
    "C:\\Program Files\\egret\\config.yaml",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "fallback")).toBe("fallback");
  }
});

test("errorText reads a nested body.error.request_id for the request id", () => {
  expect(
    errorText(
      new ApiError(500, "boom", undefined, {
        error: { code: "internal", message: "boom", request_id: "req-nested-1" },
      }),
    ),
  ).toBe(`${SERVER_ERROR_TEXT} (Request id: req-nested-1)`);
});

test("a 403 with a raw message falls back to the plain permission sentence", () => {
  for (const m of [
    "<html><body>Forbidden</body></html>",
    '{"error":"forbidden"}',
    "SELECT * FROM users",
    "at Object.foo (/app/x.js:1:2)",
    "Cannot read /srv/egret/secret.key",
    'ERROR: duplicate key value violates unique constraint "users_pkey"',
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(403, m))).toMatch(/permission/);
  }
});

test("a 500 never echoes the response body: one sentence, plus the request id when the API sent one", () => {
  for (const e of [
    new ApiError(500, "boom (simulated)"),
    new ApiError(500, "the database is unavailable"),
    new ApiError(500, "<html><body>Internal Server Error</body></html>"),
    new ApiError(500, ""),
  ]) {
    expect(errorText(e)).toBe(SERVER_ERROR_TEXT);
  }
  expect(errorText(new ApiError(500, "boom", undefined, { request_id: "req-123" }))).toBe(
    `${SERVER_ERROR_TEXT} (Request id: req-123)`,
  );
  expect(errorText(new ApiError(500, "boom", undefined, undefined, "rid-9"))).toBe(
    `${SERVER_ERROR_TEXT} (Request id: rid-9)`,
  );
  expect(errorText(new ApiError(500, "boom (simulated)"))).not.toContain("boom");
});

test("a 502/503/504 keeps a readable upstream sentence and appends the request id; raw text falls back", () => {
  for (const status of [502, 503, 504]) {
    expect(errorText(new ApiError(status, "warehouse unavailable"))).toBe("warehouse unavailable");
    expect(errorText(new ApiError(status, "warehouse unavailable", undefined, undefined, "rid-9"))).toBe(
      "warehouse unavailable (Request id: rid-9)",
    );
    expect(errorText(new ApiError(status, "<html><body>Bad Gateway</body></html>"))).toBe(SERVER_ERROR_TEXT);
    expect(errorText(new ApiError(status, ""))).toBe(SERVER_ERROR_TEXT);
  }
  expect(errorText(new ApiError(502, "bad gateway"))).toBe("bad gateway");
});

test("a 4xx keeps the server's short sentence, with no 'Error:' prefix", () => {
  expect(errorText(new ApiError(409, "A dataset with this name exists."))).toBe("A dataset with this name exists.");
  expect(errorText(new ApiError(404, "catalog not found"))).toBe("catalog not found");
});

test("a 4xx sentence that merely contains SQL words or starts with 'At' stays visible", () => {
  for (const m of [
    "At least one column is required",
    "At most 5 owners allowed",
    "Select at least one column from the list",
    "Create table failed: name taken",
    "At least one format version is required",
  ]) {
    expect(looksRaw(m)).toBe(false);
    expect(errorText(new ApiError(400, m), "fallback")).toBe(m);
  }
});

test("real stack frames and statement-shaped SQL are raw", () => {
  for (const m of [
    "at Object.foo (/app/x.js:1:2)",
    "at x.y(File.java:12)",
    "at fn (C:\\egret\\app.js:12:3)",
    "TypeError: x\n    at Object.foo (/app/x.js:1:2)",
    "Traceback (most recent call last)",
    'File "x.py", line 12',
    "SELECT * FROM users WHERE id = 1",
    "SELECT 1",
    "INSERT INTO users VALUES (1)",
    "UPDATE users SET name = 'x' WHERE id = 1",
    "DELETE FROM users WHERE id = 1",
    "CREATE TABLE foo (id int)",
    "DROP TABLE foo",
    "WITH x AS (SELECT 1) SELECT * FROM x",
    "GRANT SELECT ON orders TO analyst",
  ]) {
    expect(looksRaw(m)).toBe(true);
  }
});

test("a 4xx raw body (HTML, JSON, stack trace, SQL, path, Postgres driver error) falls back to the caller's sentence", () => {
  for (const m of [
    "<html><body>Bad Gateway</body></html>",
    '{"error":"x"}',
    "at Object.foo (/app/x.js:1:2)",
    "SELECT * FROM secrets WHERE id = 1",
    "Cannot open /srv/egret/warehouse/orders.csv",
    "/srv/egret/warehouse/orders.csv",
    "C:\\Program Files\\egret\\config.yaml",
    'ERROR: duplicate key value violates unique constraint "orders_pkey"',
    'SQLSTATE 23505: duplicate key value violates unique constraint "orders_pkey"',
    "SELECT 1",
  ]) {
    expect(looksRaw(m)).toBe(true);
    expect(errorText(new ApiError(400, m), "Could not load this page.")).toBe("Could not load this page.");
  }
  expect(errorText(new ApiError(400, "Bad Request"), "Could not load this page.")).toBe("Could not load this page.");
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
