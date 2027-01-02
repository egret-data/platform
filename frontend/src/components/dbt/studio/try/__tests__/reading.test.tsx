/** Reading a DAG check and the tries again after a read that failed. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, renderHook, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { DagCheckPanel } from "@/components/dbt/changes/DagCheckPanel";
import { useBranchTry, useDagCheck } from "../useTry";
import { aTry, passedCheck } from "./fakeTry";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

let reply: { status: number; body: unknown };
let reads: number;
const bad = { status: 502, body: { error: "bad gateway" } };
const gone = { status: 404, body: { error: "not found", code: "not_found" } };
const refused = { status: 403, body: { error: "You may no longer read this.", code: "forbidden" } };
const ok = (body: unknown) => ({ status: 200, body });
const later = () => act(() => vi.advanceTimersByTimeAsync(11_000));

beforeEach(() => {
  reads = 0;
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("fetch", async (_input: RequestInfo | URL, init?: RequestInit) => {
    const posted = init?.method === "POST";
    if (!posted) reads += 1;
    const r = posted ? { status: 202, body: passedCheck({ state: "running", dags: [] }) } : reply;
    return new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
  });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

/** The reads stop: nothing more is asked after this. */
async function stopped() {
  const before = reads;
  await later();
  await later();
  expect(reads).toBe(before);
}

describe("the details of a DAG check", () => {
  const panel = () => render(<DagCheckPanel ws="ws" projectId="p" checkId={passedCheck().id} />, { wrapper });

  it("reads again after a first read that failed", async () => {
    reply = bad;
    panel();
    await waitFor(() => expect(reads).toBe(1), LONG);
    reply = ok(passedCheck());
    await later();
    expect(await screen.findByRole("group", { name: "daily_sales" }, LONG)).toBeTruthy();
  });

  it("stops at a check that is no longer kept", async () => {
    reply = gone;
    panel();
    expect(await screen.findByText("The details of this check are no longer kept.", undefined, LONG)).toBeTruthy();
    await stopped();
  });

  it("takes the check away when the right to read it is taken away", async () => {
    reply = ok(passedCheck({ state: "running" }));
    panel();
    await screen.findByRole("group", { name: "daily_sales" }, LONG);
    reply = refused;
    await later();
    await waitFor(() => expect(screen.queryByRole("group")).toBeNull(), LONG);
    await stopped();
  });
});

describe("a check that was started", () => {
  const hook = async () => {
    const h = renderHook(() => useDagCheck("ws", "p"), { wrapper });
    await act(() => h.result.current.start("main"));
    return h;
  };

  it("stops reading a check that is gone, and says it", async () => {
    reply = ok(passedCheck({ state: "running" }));
    const h = await hook();
    await waitFor(() => expect(h.result.current.check).not.toBeNull(), LONG);
    reply = gone;
    await later();
    await waitFor(() => expect(h.result.current.error).not.toBeNull(), LONG);
    expect(h.result.current.check).toBeNull();
    await stopped();
  });
});

describe("the try of a branch", () => {
  const hook = () => renderHook(() => useBranchTry("ws", "p", "env", "feat/daily-sales"), { wrapper });

  it("reads again after a first read that failed", async () => {
    reply = bad;
    const h = hook();
    await waitFor(() => expect(h.result.current.error).not.toBeNull(), LONG);
    reply = ok({ items: [aTry()] });
    await later();
    await waitFor(() => expect(h.result.current.latest?.id).toBe("try-1"), LONG);
    expect(h.result.current.error).toBeNull();
  });

  it("keeps the try while the reads fail", async () => {
    reply = ok({ items: [aTry()] });
    const h = hook();
    await waitFor(() => expect(h.result.current.latest).toBeTruthy(), LONG);
    reply = bad;
    await later();
    const before = reads;
    await later();
    expect(reads).toBeGreaterThan(before);
    expect(h.result.current.latest?.id).toBe("try-1");
  });

  it.each([["403", refused], ["404", gone]])("takes the try away on a %s and stops", async (_name, answer) => {
    reply = ok({ items: [aTry()] });
    const h = hook();
    await waitFor(() => expect(h.result.current.latest).toBeTruthy(), LONG);
    reply = answer;
    await later();
    await waitFor(() => expect(h.result.current.error).not.toBeNull(), LONG);
    expect(h.result.current.latest).toBeFalsy();
    await stopped();
  });
});
