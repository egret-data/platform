import type { apiFetch } from "@/api/client";

/**
 * Stand in for `apiFetch` in a component test: `fn` answers each request with the JSON body it would get, or
 * throws an `ApiError` for a failure. The generated client reaches the network through `apiFetch`, so a test
 * that mocks it exercises the real orval functions and hooks.
 */
export function jsonFetch(fn: (path: string, init?: RequestInit) => unknown | Promise<unknown>): typeof apiFetch {
  return (async (path: string, init?: RequestInit) => {
    const body = await fn(path, init);
    return new Response(body === undefined ? null : JSON.stringify(body), { status: body === undefined ? 204 : 200, headers: { "content-type": "application/json" } });
  }) as typeof apiFetch;
}
