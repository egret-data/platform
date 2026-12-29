import { StrictMode } from "react";
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PresenceEvent } from "@/api/generated/model";
import { sheetsSendPresence } from "@/api/generated/sheets/sheets";
import { usePresenceSender, usePresenceStore, type PresenceSenderPlace, type PresenceStore } from "./presenceStore";

vi.mock("@/api/generated/sheets/sheets", () => ({
  sheetsSendPresence: vi.fn(async () => ({ data: undefined, status: 204 })),
}));

const send = vi.mocked(sheetsSendPresence);

const event = (over: Partial<PresenceEvent> = {}): PresenceEvent => ({
  client: "c2",
  user: { id: "u2", name: "Lan" },
  color: 3,
  tab: "s1",
  sel: { r0: 1, c0: 1, r1: 1, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

beforeEach(() => {
  vi.useFakeTimers();
  send.mockClear();
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

/** Rendered through `render`: `renderHook`'s wrapper does not double-invoke effects in this test environment. */
function StoreProbe({ onStore }: { onStore: (store: PresenceStore | null) => void }) {
  const store = usePresenceStore("c1", "u1");
  onStore(store);
  return <p data-testid="store">{store === null ? "waiting" : "live"}</p>;
}

function SenderProbe({ enabled, onSender }: { enabled: boolean; onSender: (sender: (place: PresenceSenderPlace) => void) => void }) {
  const update = usePresenceSender("w", "wb", "c1", enabled);
  onSender(update);
  return <p data-testid="sender">ready</p>;
}

describe("presence hooks under React.StrictMode (dev double mount)", () => {
  it("usePresenceStore leaves a live store after the cleanup-and-remount", async () => {
    const seen: (PresenceStore | null)[] = [];
    const view = render(
      <StrictMode>
        <StoreProbe onStore={store => { seen.push(store); }} />
      </StrictMode>,
    );
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const store = seen.at(-1) ?? null;
    expect(store).not.toBeNull();
    act(() => {
      store!.setEnabled(true);
      store!.apply(event());
    });
    expect(store!.entries()).toHaveLength(1);
    expect(store!.getRosterSnapshot()).toMatchObject([{ client: "c2", name: "Lan" }]);
    view.unmount();
    expect(store!.isEnabled()).toBe(false);
  });

  it("usePresenceSender keeps sending after the cleanup-and-remount, including its keep-alive", async () => {
    const senders: ((place: PresenceSenderPlace) => void)[] = [];
    const view = render(
      <StrictMode>
        <SenderProbe enabled onSender={next => { senders.push(next); }} />
      </StrictMode>,
    );
    const sender = senders.at(-1);
    expect(sender).toBeDefined();
    act(() => {
      sender!({ tab: "s1", sel: { r0: 0, c0: 0, r1: 0, c1: 0 }, editing: false });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(send).toHaveBeenCalledTimes(1);
    expect(send).toHaveBeenCalledWith("w", "wb", expect.objectContaining({ client: "c1", tab: "s1" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(send.mock.calls.length).toBeGreaterThanOrEqual(2);
    view.unmount();
    const count = send.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(send.mock.calls.length).toBe(count);
  });

  it("usePresenceSender with the setting off sends nothing and runs no timer under StrictMode", async () => {
    const senders: ((place: PresenceSenderPlace) => void)[] = [];
    const view = render(
      <StrictMode>
        <SenderProbe enabled={false} onSender={next => { senders.push(next); }} />
      </StrictMode>,
    );
    const sender = senders.at(-1);
    act(() => {
      sender!({ tab: "s1", sel: { r0: 0, c0: 0, r1: 0, c1: 0 }, editing: false });
    });
    expect(send).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120_000);
    });
    expect(send).not.toHaveBeenCalled();
    view.unmount();
  });
});
