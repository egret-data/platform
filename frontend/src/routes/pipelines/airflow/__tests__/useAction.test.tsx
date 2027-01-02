import { act, renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReactNode } from "react";
import { apiFetch, ApiError } from "@/api/client";
import { jsonFetch } from "@/test/jsonFetch";
import { useAction } from "../useAction";
import type { AirflowAction } from "../airflowRunTypes";

vi.mock("@/api/client", async (orig) => ({ ...(await orig<typeof import("@/api/client")>()), apiFetch: vi.fn() }));

const action = (state: AirflowAction["state"], id: string): AirflowAction => ({
  id, kind: "run", state, code: null, message: null, run: null,
  requested_by: { id: "p", display_name: "Linh Tran" }, created_at: "2027-01-02T07:00:00Z", finished_at: null,
});

const client = () => new QueryClient({ defaultOptions: { queries: { retry: false } } });
const mount = () => {
  const qc = client();
  return renderHook(() => useAction("ws"), {
    wrapper: ({ children }: { children: ReactNode }) => <QueryClientProvider client={qc}>{children}</QueryClientProvider>,
  });
};
const tick = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

let reads: string[] = [];
let answer: AirflowAction["state"] = "sending";

beforeEach(() => {
  vi.useFakeTimers();
  reads = [];
  answer = "sending";
  vi.mocked(apiFetch).mockImplementation(jsonFetch((path) => {
    reads.push(path);
    return action(answer, path.split("/").pop()!);
  }) as typeof apiFetch);
});
afterEach(() => vi.useRealTimers());

describe("useAction", () => {
  it("keeps one action id until it is reset, and sends once for two clicks", async () => {
    const { result } = mount();
    const ids: string[] = [];
    const send = vi.fn(async (id: string) => {
      ids.push(id);
      throw new ApiError(409, "busy", "airflow_run_active");
    });
    act(() => { result.current.start(send); result.current.start(send); });
    await tick(0);
    expect(send).toHaveBeenCalledTimes(1);
    expect(result.current.error?.code).toBe("airflow_run_active");
    act(() => result.current.start(send));
    await tick(0);
    expect(ids[1]).toBe(ids[0]);
    act(() => result.current.reset());
    act(() => result.current.start(send));
    await tick(0);
    expect(ids[2]).not.toBe(ids[0]);
    expect(ids[0]).toMatch(/^[0-9a-f-]{36}$/);
  });

  it("reads the action every 2 seconds until it is done", async () => {
    const { result } = mount();
    act(() => result.current.start(async (id) => action("sending", id)));
    await tick(0);
    expect(result.current.busy).toBe(true);
    await tick(1999);
    expect(reads).toHaveLength(0);
    await tick(1);
    expect(reads).toHaveLength(1);
    expect(reads[0]).toMatch(/^(\/api)?\/ws\/ws\/airflow\/actions\//);
    answer = "done";
    await tick(2000);
    expect(result.current.action?.state).toBe("done");
    expect(result.current.busy).toBe(false);
    await tick(10_000);
    expect(reads).toHaveLength(2);
  });

  it("stops asking after 90 seconds and says it is unsure", async () => {
    const { result } = mount();
    act(() => result.current.start(async (id) => action("sending", id)));
    await tick(0);
    await tick(92_000);
    expect(result.current.busy).toBe(false);
    expect(result.current.action?.state).toBe("unsure");
    const asked = reads.length;
    expect(asked).toBeLessThanOrEqual(45);
    await tick(20_000);
    expect(reads).toHaveLength(asked);
  });

  it("gives the action back as unsure when the answer to the write was lost", async () => {
    const { result } = mount();
    answer = "done";
    act(() => result.current.start(async () => { throw new TypeError("Failed to fetch"); }));
    await tick(0);
    await tick(2000);
    expect(result.current.action?.state).toBe("done");
  });
});
