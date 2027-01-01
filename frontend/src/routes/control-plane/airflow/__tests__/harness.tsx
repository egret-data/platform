// A fake of the API behind `apiFetch`, so the generated hooks run for real.
import { render } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import type { ReactNode } from "react";
import { vi } from "vitest";

import * as client from "@/api/client";
import { jsonFetch } from "@/test/jsonFetch";
import { AsUser, meWith } from "@/test/asUser";

export const ALL = ["airflow:read", "airflow:manage", "airflow:delete"];

export type Handler = unknown | ((body: unknown) => unknown);
export interface Call { key: string; body: unknown }

/** `routes` maps `"GET /path"` to a body, or a function that answers or throws. Change it mid-test to move the server on. */
export function fakeApi(routes: Record<string, Handler>) {
  const calls: Call[] = [];
  const fetched = jsonFetch((path, init) => {
    const key = `${(init?.method ?? "GET").toUpperCase()} ${path.split("?")[0]}`;
    const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
    calls.push({ key, body });
    if (!(key in routes)) throw new client.ApiError(404, "not mocked", "not_found");
    const h = routes[key];
    return typeof h === "function" ? (h as (b: unknown) => unknown)(body) : h;
  });
  vi.spyOn(client, "apiFetch").mockImplementation(fetched);
  // `apiJson` calls `apiFetch` inside its own module, which the spy above does not reach.
  vi.spyOn(client, "apiJson").mockImplementation((async (path: string, init?: RequestInit) => (await fetched(path, init)).json()) as typeof client.apiJson);
  return { routes, calls, count: (key: string) => calls.filter((c) => c.key === key).length };
}

export function fail(status: number, code: string, message: string) {
  return () => {
    throw new client.ApiError(status, message, code);
  };
}

export function renderAt(url: string, path: string, element: ReactNode, perms: string[] = ALL) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AsUser me={meWith(perms)}>
        <MemoryRouter initialEntries={[url]}>
          <Routes>
            <Route path={path} element={element} />
            <Route path="*" element={<p>elsewhere</p>} />
          </Routes>
        </MemoryRouter>
      </AsUser>
    </QueryClientProvider>,
  );
}
