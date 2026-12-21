import { apiFetch, ApiError, UnauthorizedError, readCookie, csrfToken } from "@/api/client";
import { queryClient } from "@/api/queryClient";
import { afterEach, expect, test, vi } from "vitest";

afterEach(() => vi.restoreAllMocks());

test("attaches X-Egret-CSRF on mutating requests from the cookie", async () => {
  document.cookie = "egret_csrf=tok123";
  const spy = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { status: 200 }));
  await apiFetch("/x", { method: "POST" });
  const headers = (spy.mock.calls[0][1] as RequestInit).headers as Headers;
  expect(headers.get("X-Egret-CSRF")).toBe("tok123");
});

test("prefers the __Host- CSRF cookie a secure deployment issues over the plain name", async () => {
  // A cookie a sibling host tossed under the plain name must not win once the
  // __Host- one exists.
  // jsdom, like a browser, refuses to store a `__Host-` cookie on an http page, so the
  // jar is stubbed rather than written.
  vi.spyOn(document, "cookie", "get").mockReturnValue("egret_csrf=tossed; __Host-egret_csrf=real");
  expect(csrfToken()).toBe("real");
  const spy = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { status: 200 }));
  await apiFetch("/x", { method: "POST" });
  const headers = (spy.mock.calls[0][1] as RequestInit).headers as Headers;
  expect(headers.get("X-Egret-CSRF")).toBe("real");
});

test("falls back to the plain CSRF cookie when there is no __Host- one", () => {
  document.cookie = "egret_csrf=plain";
  expect(csrfToken()).toBe("plain");
});

test("does not attach CSRF on GET", async () => {
  document.cookie = "egret_csrf=tok123";
  const spy = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { status: 200 }));
  await apiFetch("/x");
  const headers = (spy.mock.calls[0][1] as RequestInit).headers as Headers;
  expect(headers.get("X-Egret-CSRF")).toBeNull();
});

test("throws UnauthorizedError on 401", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("", { status: 401 }));
  await expect(apiFetch("/x")).rejects.toBeInstanceOf(UnauthorizedError);
});

test("readCookie parses a value", () => {
  document.cookie = "egret_csrf=abc";
  expect(readCookie("egret_csrf")).toBe("abc");
});

test("ApiError carries the response body's code", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify({ error: "feature disabled: notebooks", code: "feature_disabled" }), {
      status: 403,
    }),
  );
  await expect(apiFetch("/x")).rejects.toMatchObject({
    status: 403,
    message: "feature disabled: notebooks",
    code: "feature_disabled",
  });
});

test("a feature_disabled 403 invalidates+refetches my-workspaces (awaited) so the nav/guard can catch up", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify({ error: "feature disabled: notebooks", code: "feature_disabled" }), {
      status: 403,
    }),
  );
  const spy = vi.spyOn(queryClient, "invalidateQueries");
  await expect(apiFetch("/x")).rejects.toBeInstanceOf(ApiError);
  // refetchType: "all" so an inactive my-workspaces query still refetches
  // immediately rather than only being marked stale.
  expect(spy).toHaveBeenCalledWith({ queryKey: ["my-workspaces"], refetchType: "all" });
});

test("the feature_disabled invalidation is awaited before the 403 rejects", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify({ error: "feature disabled: notebooks", code: "feature_disabled" }), {
      status: 403,
    }),
  );
  let invalidateResolved = false;
  vi.spyOn(queryClient, "invalidateQueries").mockImplementation(async () => {
    await Promise.resolve();
    invalidateResolved = true;
  });
  await expect(apiFetch("/x")).rejects.toBeInstanceOf(ApiError);
  expect(invalidateResolved).toBe(true);
});

test("a generic 403 does not invalidate my-workspaces", async () => {
  vi.spyOn(globalThis, "fetch").mockResolvedValue(
    new Response(JSON.stringify({ error: "nope" }), { status: 403 }),
  );
  const spy = vi.spyOn(queryClient, "invalidateQueries");
  await expect(apiFetch("/x")).rejects.toBeInstanceOf(ApiError);
  expect(spy).not.toHaveBeenCalled();
});

test("ApiError.from reads the x-request-id response header", async () => {
  const err = await ApiError.from(
    new Response(JSON.stringify({ error: "boom" }), {
      status: 500,
      headers: { "x-request-id": "req-header-1" },
    }),
  );
  expect(err.message).toBe("boom");
  expect(err.requestId).toBe("req-header-1");
});

test("ApiError.from reads x-request-id from a non-JSON response", async () => {
  const err = await ApiError.from(
    new Response("bad gateway", { status: 502, headers: { "x-request-id": "req-header-2" } }),
  );
  expect(err.requestId).toBe("req-header-2");
});

test("ApiError.from reads the message from an object error body (dataapi body)", async () => {
  const err = await ApiError.from(
    new Response(
      JSON.stringify({ error: { code: "row_limit_exceeded", message: "Row limit exceeded", request_id: "req-obj-1" } }),
      { status: 400, statusText: "Bad Request" },
    ),
  );
  expect(err.message).toBe("Row limit exceeded");
  expect(err.requestId).toBe("req-obj-1");
});

test("ApiError.from falls back to the body's request_id when no header is sent", async () => {
  const err = await ApiError.from(
    new Response(JSON.stringify({ error: "boom", request_id: "req-body-3" }), { status: 500 }),
  );
  expect(err.requestId).toBe("req-body-3");
});
