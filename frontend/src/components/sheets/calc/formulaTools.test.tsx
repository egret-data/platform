import { type ReactNode } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "@/api/client";

import { FUNCTIONS_STALE_MS, isHelpUnavailable, useFormulaCheck, useFunctions } from "./formulaTools";

const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const doc = { name: "SUM", category: "math", syntax: "SUM(a)", summary: "Adds.", args: [], paths: ["data", "sheet"], notes: null, docs_anchor: "sum" };

function wrapperWith(client: QueryClient) {
  return ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}
const newClient = () => new QueryClient({ defaultOptions: { queries: { retry: false } } });

afterEach(() => vi.unstubAllGlobals());

describe("formula help from the generated client", () => {
  it("only 503 means help is off: a 501 is a plain failure now that the routes are built", () => {
    expect(isHelpUnavailable(new ApiError(503, "off"))).toBe(true);
    expect(isHelpUnavailable(new ApiError(501, "not built"))).toBe(false);
  });

  it("useFunctions reads the list once and keeps it for an hour across mounts", async () => {
    const fetchMock = vi.fn(async () => json(200, { items: [doc] }));
    vi.stubGlobal("fetch", fetchMock);
    const client = newClient();
    const first = renderHook(() => useFunctions("ws"), { wrapper: wrapperWith(client) });
    await waitFor(() => expect(first.result.current.functions).toHaveLength(1));
    first.unmount();
    const second = renderHook(() => useFunctions("ws"), { wrapper: wrapperWith(client) });
    expect(second.result.current.functions).toHaveLength(1);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(client.getQueryCache().getAll()[0]!.observers).toHaveLength(1);
    expect(FUNCTIONS_STALE_MS).toBeGreaterThanOrEqual(60 * 60_000);
  });

  it("useFormulaCheck posts the request and, after a 503, stays off without asking again", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(json(200, { ok: true, kind: "row", type: "n", refs: [], error: null }))
      .mockResolvedValueOnce(json(503, { error: "Sheets is off", code: "sheets_disabled" }));
    vi.stubGlobal("fetch", fetchMock);
    const { result } = renderHook(() => useFormulaCheck("ws", "wb"));
    const req = { tab: "t1", formula: "=1", at: null };
    await expect(result.current.check(req)).resolves.toMatchObject({ ok: true });
    await act(async () => { await expect(result.current.check(req)).rejects.toBeInstanceOf(ApiError); });
    expect(result.current.unavailable).toBe(true);
    await expect(result.current.check(req)).rejects.toThrow(/unavailable/);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });
});
