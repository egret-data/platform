import { StrictMode } from "react";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { EditState } from "@/api/generated/model";
import type { LeaseClient } from "../client";
import { useEditLease } from "../useEditLease";
import { editState } from "./fixtures";

const lan = { id: "u2", name: "Lan" };
const heldByLan = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, remaining_ms: 40_000 });
const client = () => ({ start: vi.fn(), release: vi.fn(), renew: vi.fn(), get: vi.fn(), releaseOnLeave: vi.fn() }) as unknown as LeaseClient;

function mount(live: EditState | null, strict: boolean) {
  const c = client();
  const props = { ws: "w", id: "wb", clientId: "c1", flushAll: async () => true, syncTo: async () => undefined, isQuiet: () => true, client: c };
  const hook = renderHook(({ state }: { state: EditState | null }) => useEditLease({ ...props, live: state }), {
    initialProps: { state: live },
    ...(strict ? { wrapper: StrictMode } : {}),
  });
  return { hook, client: c };
}

describe("useEditLease", () => {
  it.each([false, true])("shows who is editing from the live state (StrictMode %s: effects run, clean up and run again)", strict => {
    const { hook } = mount(null, strict);
    expect(hook.result.current.status).toBe("free");
    hook.rerender({ state: heldByLan });
    expect(hook.result.current).toMatchObject({ status: "other", who: "Lan", blocked: true });
  });

  it.each([false, true])("a state already there at mount shows too (StrictMode %s)", strict => {
    const { hook } = mount(heldByLan, strict);
    expect(hook.result.current.status).toBe("other");
  });

  it("a pagehide after the mount cycle reaches the controller", async () => {
    const { hook, client: c } = mount(null, true);
    (c.start as ReturnType<typeof vi.fn>).mockResolvedValue({ lease_id: "l1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: { id: "u1", name: "Ada" }, you: true, this_client: true } }) });
    await act(async () => void (await hook.result.current.ensure()));
    window.dispatchEvent(new Event("pagehide"));
    expect(c.releaseOnLeave).toHaveBeenCalledWith("l1");
  });

  it("the page being hidden and shown reaches the controller: no re-read while hidden, one when it is back", async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    try {
      const { client: c } = mount(heldByLan, false);
      (c.get as ReturnType<typeof vi.fn>).mockResolvedValue(heldByLan);
      await act(async () => void (await vi.advanceTimersByTimeAsync(60_000)));
      expect(c.get).not.toHaveBeenCalled();
      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      await act(async () => void (await vi.advanceTimersByTimeAsync(1_000)));
      expect(c.get).toHaveBeenCalledTimes(1);
    } finally {
      visibility.mockRestore();
      vi.useRealTimers();
    }
  });
});
