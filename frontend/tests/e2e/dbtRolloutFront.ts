import type { Route } from "@playwright/test";
import type { FakeDbtServer } from "../../src/components/dbt/__tests__/fakeDbtServer";
import { frontRollout } from "../../src/routes/dbt/deploy/rollout/__tests__/fakeRollout";

/**
 * `FakeDbtServer` has no `releases/{r}` and `rollout` routes; this answers them for a mock spec, without Airflow.
 * True when the request was one of them and is answered.
 */
export async function answerRollout(route: Route, server: FakeDbtServer): Promise<boolean> {
  const url = new URL(route.request().url());
  if (route.request().method() !== "GET" || !/\/releases\/[^/]+(\/rollout)?$/.test(url.pathname)) return false;
  const original = globalThis.fetch;
  globalThis.fetch = async (input) => {
    const r = server.handle("GET", String(input));
    return new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
  };
  let front = globalThis.fetch;
  try {
    frontRollout(server, (_, value) => (front = value as typeof fetch));
    const res = await front(url.pathname);
    await route.fulfill({ status: res.status, contentType: "application/json", body: await res.text() });
  } finally {
    globalThis.fetch = original;
  }
  return true;
}
