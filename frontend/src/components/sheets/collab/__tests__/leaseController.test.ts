import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { EditGrant, EditState } from "@/api/generated/model";
import type { LeaseClient } from "../client";
import { IDLE_RELEASE_MS, LeaseController, TEXT, WATCH_IDLE_MS, type LeaseDeps } from "../leaseController";
import { editState } from "./fixtures";

const me = { id: "u-me", name: "Minh" };
const lan = { id: "u-lan", name: "Lan" };
const heldByLan = (over: Partial<EditState> = {}) => editState({ status: "held", holder: { user: lan, you: false, this_client: false }, remaining_ms: 40_000, ...over });
const grant = (over: Partial<EditGrant> = {}): EditGrant => ({
  lease_id: "lease-1",
  renew_every_ms: 15_000,
  state: editState({ status: "held", holder: { user: me, you: true, this_client: true }, rev: 10 }),
  ...over,
});
const locked = (state: EditState) => new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state } });

function fakeClient(over: Partial<LeaseClient> = {}): { [K in keyof LeaseClient]: ReturnType<typeof vi.fn> } & LeaseClient {
  return {
    get: vi.fn(async () => editState()),
    start: vi.fn(async () => grant()),
    renew: vi.fn(async () => grant().state),
    release: vi.fn(async () => undefined),
    releaseOnLeave: vi.fn(),
    takeOver: vi.fn(async () => editState()),
    moveHere: vi.fn(async () => editState()),
    ask: vi.fn(async () => ({ id: "req-1", user: me, expires_in_ms: 60_000, can_start: false })),
    cancelAsk: vi.fn(async () => undefined),
    answer: vi.fn(async () => editState()),
    ...over,
  } as never;
}

function make(over: { client?: ReturnType<typeof fakeClient>; deps?: Partial<LeaseDeps> } = {}) {
  const client = over.client ?? fakeClient();
  const log: string[] = [];
  const deps: LeaseDeps = {
    client,
    flushAll: vi.fn(async () => {
      log.push("flush");
      return true;
    }),
    syncTo: vi.fn(async () => {
      log.push("sync");
    }),
    isQuiet: () => true,
    ...over.deps,
  };
  const lease = new LeaseController(deps);
  return { lease, client, deps, log };
}

beforeEach(() => {
  vi.useFakeTimers();
  // The middle of the re-read's jitter: exactly 3 s.
  vi.spyOn(Math, "random").mockReturnValue(0.5);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("LeaseController: a server without the lease routes (501)", () => {
  it("says yes, sends no header, blocks nothing and asks only once however often it is asked", async () => {
    const client = fakeClient({ start: vi.fn(async () => Promise.reject(new ApiError(501, "not implemented", "not_implemented"))) });
    const { lease } = make({ client });
    expect(await lease.ensure()).toBe(true);
    expect(await lease.ensure()).toBe(true);
    expect(await lease.ensure()).toBe(true);
    expect(client.start).toHaveBeenCalledTimes(1);
    expect(lease.headers({})).toEqual({});
    expect(lease.blocked()).toBe(false);
    const snap = lease.getSnapshot();
    expect(snap).toMatchObject({ status: "unavailable", canEdit: true, blocked: false, notice: null });
    await vi.advanceTimersByTimeAsync(120_000);
    expect(client.renew).not.toHaveBeenCalled();
    expect(client.get).not.toHaveBeenCalled();
  });

  it("a 404 or 405 on start is not for good: no lease and no bar for a minute, then the next write asks again", async () => {
    for (const status of [404, 405]) {
      const client = fakeClient({ start: vi.fn(async () => Promise.reject(new ApiError(status, "no route"))) });
      const { lease } = make({ client });
      expect(await lease.ensure()).toBe(true);
      expect(await lease.ensure()).toBe(true);
      expect(client.start).toHaveBeenCalledTimes(1);
      expect(lease.getSnapshot().status).toBe("unavailable");
      await vi.advanceTimersByTimeAsync(61_000);
      expect(await lease.ensure()).toBe(true);
      expect(client.start).toHaveBeenCalledTimes(2);
    }
  });

  it("a 501 stays unavailable however long it takes", async () => {
    const client = fakeClient({ start: vi.fn(async () => Promise.reject(new ApiError(501, "not implemented", "not_implemented"))) });
    const { lease } = make({ client });
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(24 * 3_600_000);
    await lease.ensure();
    expect(client.start).toHaveBeenCalledTimes(1);
  });

  it("a live state after that changes nothing (no request, no bar)", async () => {
    const client = fakeClient({ start: vi.fn(async () => Promise.reject(new ApiError(501, "x"))) });
    const { lease } = make({ client });
    await lease.ensure();
    lease.setLive(heldByLan());
    expect(lease.getSnapshot()).toMatchObject({ status: "unavailable", canEdit: true });
  });
});

describe("LeaseController: getting control", () => {
  it("shares one start between the writers that wait for it", async () => {
    const { lease, client } = make();
    const answers = await Promise.all([lease.ensure(), lease.ensure(), lease.ensure()]);
    expect(answers).toEqual([true, true, true]);
    expect(client.start).toHaveBeenCalledTimes(1);
    expect(lease.getSnapshot().status).toBe("holder");
  });

  it("canEdit stays false until the grant's revision is loaded (the receiver loads state.rev before typing)", async () => {
    let finishSync!: () => void;
    const { lease, deps } = make({ deps: { syncTo: vi.fn(() => new Promise<void>(resolve => (finishSync = resolve))) } });
    const answer = lease.ensure();
    await vi.advanceTimersByTimeAsync(0);
    expect(deps.syncTo).toHaveBeenCalledWith(10);
    expect(lease.getSnapshot()).toMatchObject({ status: "holder", syncing: true, canEdit: false });
    let settled = false;
    void answer.then(() => (settled = true));
    await vi.advanceTimersByTimeAsync(0);
    expect(settled).toBe(false);
    finishSync();
    expect(await answer).toBe(true);
    expect(lease.getSnapshot()).toMatchObject({ syncing: false, canEdit: true });
  });

  it("a refused start says who edits, and asking again makes no second request", async () => {
    const lanHolds = heldByLan();
    const client = fakeClient({ start: vi.fn(async () => Promise.reject(locked(lanHolds))), get: vi.fn(async () => lanHolds) });
    const { lease } = make({ client });
    expect(await lease.ensure()).toBe(false);
    expect(lease.getSnapshot()).toMatchObject({ status: "other", who: "Lan", blocked: true, canEdit: false });
    expect(lease.refusal()).toBe("Lan is editing this workbook.");
    expect(await lease.ensure()).toBe(false);
    expect(client.start).toHaveBeenCalledTimes(1);
  });

  it("names the other tab when it is the same person", async () => {
    const mine = heldByLan({ holder: { user: me, you: true, this_client: false } });
    const { lease } = make({ client: fakeClient({ start: vi.fn(async () => Promise.reject(locked(mine))) }) });
    await lease.ensure();
    expect(lease.getSnapshot().status).toBe("other_tab");
    expect(lease.refusal()).toBe(TEXT.another_tab);
  });

  it("a failing network does not block writing: the write goes without a lease and the next one asks again", async () => {
    const client = fakeClient({ start: vi.fn(async () => Promise.reject(new TypeError("offline"))) });
    const { lease } = make({ client });
    expect(await lease.ensure()).toBe(true);
    expect(await lease.ensure()).toBe(true);
    expect(client.start).toHaveBeenCalledTimes(2);
    expect(lease.getSnapshot().status).not.toBe("unavailable");
  });

  it("a state heard from the live view that names someone else blocks, and the server is asked only to confirm, never to start", async () => {
    const { lease, client } = make({ client: fakeClient({ get: vi.fn(async () => heldByLan()) }) });
    lease.setLive(heldByLan());
    expect(lease.getSnapshot()).toMatchObject({ status: "other", who: "Lan", blocked: true });
    expect(await lease.ensure()).toBe(false);
    expect(client.start).not.toHaveBeenCalled();
  });
});

describe("LeaseController: the live view announces this tab's own start before its answer arrives", () => {
  // Real server: the stream's `state` event (holder = this very tab) can reach the browser before the response of `edit/start`.
  // Typing was committed with Enter in that moment and refused as "someone else is editing": the text stayed in the editor.
  it("does not block this tab while its own start is in flight and the stream already says this tab holds control", async () => {
    let answer: (g: EditGrant) => void = () => undefined;
    const client = fakeClient({ start: vi.fn(() => new Promise<EditGrant>(ok => (answer = ok))) });
    const { lease } = make({ client });
    const started = lease.ensure();
    expect(lease.blocked()).toBe(false);
    lease.setLive(editState({ status: "held", holder: { user: me, you: true, this_client: true }, remaining_ms: 59_000 }));
    expect(lease.blocked(), "the stream said so first").toBe(false);
    expect(lease.getSnapshot().status).toBe("starting");
    answer(grant());
    await expect(started).resolves.toBe(true);
    expect(lease.getSnapshot().status).toBe("holder");
  });
});

describe("LeaseController: a blocked write reads the state again before it refuses", () => {
  it("the live view says Lan holds, the server says free: the write gets control", async () => {
    const { lease, client } = make();
    lease.setLive(heldByLan({ remaining_ms: 60_000 }));
    expect(lease.getSnapshot().canEdit).toBe(false);
    expect(await lease.ensure()).toBe(true);
    expect(client.get).toHaveBeenCalledTimes(1);
    expect(client.start).toHaveBeenCalledTimes(1);
  });

  it("the server agrees with the view: refused, and the next write within 5 s does not ask again", async () => {
    const client = fakeClient({ get: vi.fn(async () => heldByLan()) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    expect(await lease.ensure()).toBe(false);
    expect(await lease.ensure()).toBe(false);
    expect(client.get).toHaveBeenCalledTimes(1);
    expect(client.start).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5_100);
    expect(await lease.ensure()).toBe(false);
    expect(client.get).toHaveBeenCalledTimes(2);
  });

  it("a read that fails refuses as before", async () => {
    const client = fakeClient({ get: vi.fn(async () => Promise.reject(new ApiError(500, "x", "boom"))) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    expect(await lease.ensure()).toBe(false);
  });
});

describe("LeaseController: headers and write ids", () => {
  it("sends both headers once control is held; the write id repeats for a retry and changes with the next write", async () => {
    const { lease } = make();
    await lease.ensure();
    const first = {};
    const a = lease.headers(first);
    const retry = lease.headers(first);
    expect(a["X-Egret-Sheet-Lease"]).toBe("lease-1");
    expect(a["X-Egret-Sheet-Write"]).toMatch(/\S+/);
    expect(retry).toEqual(a);
    lease.settle(first);
    const next = lease.headers(first);
    expect(next["X-Egret-Sheet-Write"]).not.toBe(a["X-Egret-Sheet-Write"]);
    const other = lease.headers({});
    expect(other["X-Egret-Sheet-Write"]).not.toBe(next["X-Egret-Sheet-Write"]);
  });

  it("chunks of one batch have their own ids (slot), the same on a retry", async () => {
    const { lease } = make();
    await lease.ensure();
    const batch = {};
    expect(lease.headers(batch, 0)["X-Egret-Sheet-Write"]).not.toBe(lease.headers(batch, 1)["X-Egret-Sheet-Write"]);
    expect(lease.headers(batch, 1)).toEqual(lease.headers(batch, 1));
  });

  it("sends no lease header while it holds none", () => {
    const { lease } = make();
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
  });
});

describe("LeaseController: keeping and losing control", () => {
  it("renews every renew_every_ms", async () => {
    const { lease, client } = make();
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(client.renew).toHaveBeenCalledWith("lease-1");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(client.renew).toHaveBeenCalledTimes(3);
  });

  it("edit_lost on a renewal stops typing at once and says so", async () => {
    const lanHolds = heldByLan();
    const client = fakeClient({ renew: vi.fn(async () => Promise.reject(new ApiError(409, "lost", "edit_lost", { details: { state: lanHolds } }))) });
    const { lease } = make({ client });
    await lease.ensure();
    expect(lease.getSnapshot().canEdit).toBe(true);
    await vi.advanceTimersByTimeAsync(15_000);
    const snap = lease.getSnapshot();
    expect(snap).toMatchObject({ canEdit: false, blocked: true, status: "lost", notice: TEXT.lost });
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
    // No further renewals for a lease that is gone.
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.renew).toHaveBeenCalledTimes(1);
  });

  it("edit_lost without a state reads the lease again before it lets anyone type", async () => {
    const client = fakeClient({ renew: vi.fn(async () => Promise.reject(new ApiError(409, "lost", "edit_lost"))), get: vi.fn(async () => editState()) });
    const { lease } = make({ client });
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(client.get).toHaveBeenCalled();
    expect(lease.getSnapshot()).toMatchObject({ status: "lost", blocked: false });
  });

  it("while the lease is read again after an edit_lost with no state, typing stays blocked with the lost sentence", async () => {
    let answer: (s: EditState) => void = () => undefined;
    const client = fakeClient({
      renew: vi.fn(async () => Promise.reject(new ApiError(409, "lost", "edit_lost"))),
      get: vi.fn(() => new Promise<EditState>(r => { answer = r; })),
    });
    const { lease } = make({ client });
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(lease.blocked()).toBe(true);
    expect(lease.refusal()).toBe(TEXT.lost);
    expect(lease.getSnapshot()).toMatchObject({ blocked: true, canEdit: false });
    answer(editState());
    await vi.advanceTimersByTimeAsync(0);
    expect(lease.blocked()).toBe(false);
  });

  it("a guarded write that answers edit_lost does the same", async () => {
    const { lease } = make();
    await lease.ensure();
    lease.refused("edit_lost", { details: { state: heldByLan() } });
    expect(lease.getSnapshot()).toMatchObject({ status: "lost", canEdit: false });
  });

  it("a network failure of one renewal is not a loss", async () => {
    const client = fakeClient({ renew: vi.fn().mockRejectedValueOnce(new TypeError("offline")).mockResolvedValue(grant().state) });
    const { lease } = make({ client });
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(lease.getSnapshot()).toMatchObject({ status: "holder", canEdit: true });
  });
});

describe("LeaseController: handing control over", () => {
  const handoverTo = (reason: "take_over" | "request" | "own_tab" = "take_over") =>
    editState({ status: "held", holder: { user: me, you: true, this_client: true }, handover: { to: lan, this_client: false, reason, ready: false, remaining_ms: 10_000 } });

  it("commits, sends, saves and only then releases, in that order", async () => {
    const log: string[] = [];
    const client = fakeClient({
      release: vi.fn(async () => {
        log.push("release");
      }),
    });
    const { lease } = make({
      client,
      deps: {
        flushAll: vi.fn(async () => {
          log.push("flush");
          await Promise.resolve();
          log.push("flushed");
          return true;
        }),
      },
    });
    await lease.ensure();
    lease.setLive(handoverTo());
    expect(lease.getSnapshot()).toMatchObject({ status: "handover", canEdit: false, handingTo: "Lan" });
    await vi.advanceTimersByTimeAsync(0);
    expect(log).toEqual(["flush", "flushed", "release"]);
    expect(client.release).toHaveBeenCalledWith("lease-1");
    expect(lease.getSnapshot().status).toBe("other");
  });

  it("a save that fails does not release before the deadline", async () => {
    const { lease, client, deps } = make({ deps: { flushAll: vi.fn(async () => false) } });
    await lease.ensure();
    lease.setLive(handoverTo());
    await vi.advanceTimersByTimeAsync(9_000);
    expect(deps.flushAll).toHaveBeenCalledTimes(4);
    expect(client.release).not.toHaveBeenCalled();
    // Not stuck: the person is back at the bar with Done editing and is told what happened.
    expect(lease.getSnapshot()).toMatchObject({ status: "holder", notice: TEXT.handover_unsaved, handingTo: null });
    // The deadline passes, the receiver is granted: the next renewal says so.
    client.renew.mockRejectedValueOnce(new ApiError(409, "lost", "edit_lost", { details: { state: heldByLan() } }));
    await vi.advanceTimersByTimeAsync(15_000);
    expect(lease.getSnapshot().status).toBe("lost");
    // The hand-over notice is about control still being held; it must not hide the lost message or outlive the lease.
    expect(lease.getSnapshot().notice).toBe(TEXT.lost);
    expect(lease.lost()).toBe(true);
  });

  it("after a failed hand-over Done editing works again, and a later live state of the same hand-over does not loop the saves", async () => {
    const flushAll = vi.fn(async () => false);
    const { lease, client } = make({ deps: { flushAll } });
    await lease.ensure();
    lease.setLive(handoverTo());
    await vi.advanceTimersByTimeAsync(9_000);
    expect(flushAll).toHaveBeenCalledTimes(4);
    lease.setLive(handoverTo());
    await vi.advanceTimersByTimeAsync(9_000);
    expect(flushAll).toHaveBeenCalledTimes(4);
    // The network is back: Done editing saves and lets go.
    flushAll.mockResolvedValue(true);
    await lease.done();
    expect(client.release).toHaveBeenCalledWith("lease-1");
    expect(lease.getSnapshot().status).not.toBe("handover");
  });

  it("typing is blocked while control is being handed over, so the screen switches its toolbars off", async () => {
    let finish: (v: boolean) => void = () => undefined;
    const { lease } = make({ deps: { flushAll: vi.fn(() => new Promise<boolean>(r => { finish = r; })) } });
    await lease.ensure();
    expect(lease.blocked()).toBe(false);
    lease.setLive(handoverTo());
    expect(lease.getSnapshot()).toMatchObject({ status: "handover", blocked: true, canEdit: false });
    expect(lease.blocked()).toBe(true);
    // The save in flight still goes out with the lease: the gate lets the holder's own writes through.
    expect(await lease.ensure()).toBe(true);
    finish(true);
    await vi.advanceTimersByTimeAsync(0);
  });

  it("a save that throws is a save that failed", async () => {
    const { lease, client } = make({ deps: { flushAll: vi.fn(async () => Promise.reject(new Error("boom"))) } });
    await lease.ensure();
    lease.setLive(handoverTo());
    await vi.advanceTimersByTimeAsync(9_000);
    expect(client.release).not.toHaveBeenCalled();
  });

  it("an own-tab hand-over leaves this tab saying 'in another tab'", async () => {
    const { lease } = make();
    await lease.ensure();
    lease.setLive(handoverTo("own_tab"));
    await vi.advanceTimersByTimeAsync(0);
    expect(lease.getSnapshot().status).toBe("other_tab");
  });

  it("answering an ask with Give control hands over; Keep editing does not", async () => {
    const ask = { id: "req-9", user: lan, expires_in_ms: 50_000, can_start: false };
    const withAsk = editState({ status: "held", holder: { user: me, you: true, this_client: true }, requests: [ask] });
    const give = make({ client: fakeClient({ answer: vi.fn(async () => handoverTo("request")) }) });
    await give.lease.ensure();
    give.lease.setLive(withAsk);
    expect(give.lease.getSnapshot().requests).toEqual([ask]);
    await give.lease.answer("req-9", true);
    await vi.advanceTimersByTimeAsync(0);
    expect(give.client.answer).toHaveBeenCalledWith("req-9", "lease-1", true);
    expect(give.client.release).toHaveBeenCalledTimes(1);

    const keep = make({ client: fakeClient({ answer: vi.fn(async () => withAsk) }) });
    await keep.lease.ensure();
    keep.lease.setLive(withAsk);
    await keep.lease.answer("req-9", false);
    await vi.advanceTimersByTimeAsync(0);
    expect(keep.client.answer).toHaveBeenCalledWith("req-9", "lease-1", false);
    expect(keep.client.release).not.toHaveBeenCalled();
  });

  it("the receiver starts on the event once the holder released, loads the revision, then may type", async () => {
    const { lease, client, deps, log } = make();
    lease.setLive(editState({ status: "reserved", handover: { to: me, this_client: true, reason: "take_over", ready: true, remaining_ms: 5_000 } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(client.start).toHaveBeenCalledTimes(1);
    expect(deps.syncTo).toHaveBeenCalledWith(10);
    expect(log).toEqual(["sync"]);
    expect(lease.getSnapshot()).toMatchObject({ status: "holder", canEdit: true });
  });

  it("the receiver waits out the holder's grace when the first start is refused, then starts", async () => {
    const waiting = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, handover: { to: me, this_client: true, reason: "take_over", ready: false, remaining_ms: 4_000 } });
    const client = fakeClient({ start: vi.fn().mockRejectedValueOnce(locked(waiting)).mockResolvedValue(grant()) });
    const { lease } = make({ client });
    const answer = lease.ensure();
    await vi.advanceTimersByTimeAsync(3_000);
    expect(client.start).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1_200);
    expect(await answer).toBe(true);
    expect(client.start).toHaveBeenCalledTimes(2);
  });

  it("the receiver starts as soon as the live view says the holder let go, without waiting out the grace", async () => {
    const waiting = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, handover: { to: me, this_client: true, reason: "request", ready: false, remaining_ms: 10_000 } });
    const client = fakeClient({ start: vi.fn().mockRejectedValueOnce(locked(waiting)).mockResolvedValue(grant()) });
    const { lease } = make({ client });
    const answer = lease.ensure();
    await vi.advanceTimersByTimeAsync(200);
    expect(client.start).toHaveBeenCalledTimes(1);
    lease.setLive(editState({ status: "reserved", handover: { to: me, this_client: true, reason: "request", ready: true, remaining_ms: 29_000 } }));
    await vi.advanceTimersByTimeAsync(50);
    expect(client.start, "asked again on the event, 250 ms in").toHaveBeenCalledTimes(2);
    expect(await answer).toBe(true);
  });

  it("an ask that may start makes this tab try once", async () => {
    const lanHolds = heldByLan();
    const client = fakeClient({ ask: vi.fn(async () => ({ id: "req-1", user: me, expires_in_ms: 60_000, can_start: false })), start: vi.fn().mockRejectedValue(locked(lanHolds)) });
    const { lease } = make({ client });
    lease.setLive(lanHolds);
    await lease.ask();
    expect(lease.getSnapshot().asked).toBe(true);
    lease.setLive(heldByLan({ requests: [{ id: "req-1", user: me, expires_in_ms: 1_000, can_start: true }] }));
    await vi.advanceTimersByTimeAsync(0);
    lease.setLive(heldByLan({ requests: [{ id: "req-1", user: me, expires_in_ms: 900, can_start: true }] }));
    await vi.advanceTimersByTimeAsync(0);
    expect(client.start).toHaveBeenCalledTimes(1);
  });
});

describe("LeaseController: the person's buttons", () => {
  it("Done editing saves first, then releases, and the bar goes", async () => {
    const { lease, client, log } = make();
    await lease.ensure();
    await lease.done();
    expect(log).toContain("flush");
    expect(client.release).toHaveBeenCalledWith("lease-1");
    expect(lease.getSnapshot().status).toBe("free");
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
  });

  it("Done editing with something unsent keeps control and says so", async () => {
    const { lease, client } = make({ deps: { flushAll: vi.fn(async () => false) } });
    await lease.ensure();
    await lease.done();
    expect(client.release).not.toHaveBeenCalled();
    expect(lease.getSnapshot()).toMatchObject({ status: "holder", notice: TEXT.unsaved });
  });

  it("Take over names the refusal sentence of the server when it is not allowed", async () => {
    const client = fakeClient({ takeOver: vi.fn(async () => Promise.reject(new ApiError(403, "no", "take_over_forbidden"))) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    await lease.takeOver();
    expect(lease.getSnapshot().notice).toBe(TEXT.take_over_forbidden);
    expect(client.start).not.toHaveBeenCalled();
  });

  it("Take over, once accepted, begins as the receiver", async () => {
    const receiving = editState({ status: "held", holder: { user: lan, you: false, this_client: false }, handover: { to: me, this_client: true, reason: "take_over", ready: false, remaining_ms: 2_000 } });
    const client = fakeClient({ takeOver: vi.fn(async () => receiving), start: vi.fn().mockRejectedValueOnce(locked(receiving)).mockResolvedValue(grant()) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    await lease.takeOver();
    await vi.advanceTimersByTimeAsync(2_500);
    expect(client.start).toHaveBeenCalledTimes(2);
    expect(lease.getSnapshot().status).toBe("holder");
  });

  it("Edit here asks for a hand-over from the other tab, then starts", async () => {
    const receiving = editState({ status: "held", holder: { user: me, you: true, this_client: false }, handover: { to: me, this_client: true, reason: "own_tab", ready: true, remaining_ms: 2_000 } });
    const client = fakeClient({ moveHere: vi.fn(async () => receiving) });
    const { lease } = make({ client });
    await lease.moveHere();
    await vi.advanceTimersByTimeAsync(0);
    expect(client.moveHere).toHaveBeenCalledTimes(1);
    expect(client.start).toHaveBeenCalledTimes(1);
  });

  it("Ask to edit with too many open asks shows the sentence; cancelling the ask tells the server", async () => {
    const tooMany = fakeClient({ ask: vi.fn(async () => Promise.reject(new ApiError(409, "x", "too_many_requests"))) });
    const a = make({ client: tooMany });
    await a.lease.ask();
    expect(a.lease.getSnapshot().notice).toBe(TEXT.too_many_requests);
    const b = make();
    await b.lease.ask();
    await b.lease.cancelAsk();
    expect(b.client.cancelAsk).toHaveBeenCalledWith("req-1");
    expect(b.lease.getSnapshot().asked).toBe(false);
  });

  it("an answer to a request that closed shows its sentence and drops the banner", async () => {
    const ask = { id: "req-9", user: lan, expires_in_ms: 50_000, can_start: false };
    const client = fakeClient({ answer: vi.fn(async () => Promise.reject(new ApiError(404, "x", "request_closed"))) });
    const { lease } = make({ client });
    await lease.ensure();
    lease.setLive(editState({ status: "held", holder: { user: me, you: true, this_client: true }, requests: [ask] }));
    await lease.answer("req-9", true);
    expect(lease.getSnapshot()).toMatchObject({ notice: TEXT.request_closed, requests: [] });
  });
});

describe("LeaseController: leaving and idling", () => {
  it("pagehide releases with a keepalive request", async () => {
    const { lease, client } = make();
    await lease.ensure();
    lease.leave();
    expect(client.releaseOnLeave).toHaveBeenCalledWith("lease-1");
  });

  it("pagehide lets go of the lease here too: a page restored from the back-forward cache asks again instead of writing with a dead lease", async () => {
    const { lease, client } = make();
    await lease.ensure();
    lease.leave();
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
    expect(lease.getSnapshot().status).not.toBe("holder");
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.renew).not.toHaveBeenCalled();
    // The page comes back and the person types: a new lease is asked for.
    expect(await lease.ensure()).toBe(true);
    expect(client.start).toHaveBeenCalledTimes(2);
  });

  it("pagehide without control sends nothing", () => {
    const { lease, client } = make();
    lease.leave();
    expect(client.releaseOnLeave).not.toHaveBeenCalled();
  });

  it("gives control up after 10 minutes without input when nothing is unsent", async () => {
    const { lease, client } = make();
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(IDLE_RELEASE_MS + 31_000);
    expect(client.release).toHaveBeenCalledWith("lease-1");
    expect(lease.getSnapshot().status).toBe("free");
  });

  it("does not give control up while something is unsent or a cell editor is open", async () => {
    const { lease, client } = make({ deps: { isQuiet: () => false } });
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(IDLE_RELEASE_MS * 2);
    expect(client.release).not.toHaveBeenCalled();
    expect(lease.getSnapshot().status).toBe("holder");
  });

  it("input keeps control past 10 minutes", async () => {
    const { lease, client } = make();
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(IDLE_RELEASE_MS - 60_000);
    lease.noteInput();
    await vi.advanceTimersByTimeAsync(5 * 60_000);
    expect(client.release).not.toHaveBeenCalled();
  });
});

describe("LeaseController: events that are older than this tab's own release", () => {
  const heldByMe = () => editState({ status: "held", holder: { user: me, you: true, this_client: true }, remaining_ms: 40_000 });
  it("a late stream event that still shows this tab as holder does not lock the tab out after Done editing", async () => {
    const { lease } = make();
    await lease.ensure();
    await lease.done();
    expect(lease.blocked()).toBe(false);
    lease.setLive(heldByMe());
    expect(lease.blocked()).toBe(false);
    expect(lease.getSnapshot().status).toBe("free");
    expect(await lease.ensure()).toBe(true);
  });
});

describe("LeaseController: leaving while start is in flight", () => {
  const pendingStart = () => {
    let resolve!: (g: EditGrant) => void;
    const client = fakeClient({ start: vi.fn(() => new Promise<EditGrant>(r => (resolve = r))) });
    return { client, grantNow: (g: EditGrant) => resolve(g) };
  };
  it("unmounting gives a lease that arrives afterwards back to the server", async () => {
    const { client, grantNow } = pendingStart();
    const { lease } = make({ client });
    lease.activate();
    const asked = lease.ensure();
    lease.dispose();
    grantNow(grant());
    expect(await asked).toBe(false);
    expect(client.release.mock.calls.length + client.releaseOnLeave.mock.calls.length).toBe(1);
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
  });
  it("pagehide gives a lease that arrives afterwards back and does not keep it", async () => {
    const { client, grantNow } = pendingStart();
    const { lease } = make({ client });
    const asked = lease.ensure();
    lease.leave();
    grantNow(grant());
    expect(await asked).toBe(false);
    expect(client.releaseOnLeave).toHaveBeenCalledWith("lease-1");
    expect(lease.headers({})["X-Egret-Sheet-Lease"]).toBeUndefined();
    expect(lease.getSnapshot().status).not.toBe("holder");
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.renew).not.toHaveBeenCalled();
  });
});

describe("LeaseController: someone else holds control and the lease runs out", () => {
  it("reads the state again every few seconds while another person holds it, so a holder who vanished frees the tab without a keystroke", async () => {
    const { lease, client } = make();
    lease.setLive(heldByLan());
    expect(lease.getSnapshot().status).toBe("other");
    // The server sends no event when a lease expires: the answer to the next read is "free".
    (client.get as ReturnType<typeof vi.fn>).mockResolvedValue(editState({ status: "free", holder: null }));
    await vi.advanceTimersByTimeAsync(3_100);
    expect(client.get).toHaveBeenCalledTimes(1);
    expect(lease.getSnapshot()).toMatchObject({ status: "free", blocked: false, canEdit: true });
    // Free: no more reads.
    await vi.advanceTimersByTimeAsync(20_000);
    expect(client.get).toHaveBeenCalledTimes(1);
  });

  it("keeps reading while the holder is still there, and stops when the controller is disposed", async () => {
    const { lease, client } = make();
    (client.get as ReturnType<typeof vi.fn>).mockResolvedValue(heldByLan());
    lease.setLive(heldByLan());
    await vi.advanceTimersByTimeAsync(9_500);
    expect(client.get).toHaveBeenCalledTimes(3);
    lease.dispose();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(client.get).toHaveBeenCalledTimes(3);
  });
});

describe("LeaseController: the re-read stops when nobody is looking (spec §6)", () => {
  const watching = (over: Partial<LeaseDeps> = {}) => {
    const made = make({ deps: over });
    (made.client.get as ReturnType<typeof vi.fn>).mockResolvedValue(heldByLan());
    made.lease.setLive(heldByLan());
    return made;
  };

  it("a hidden page reads nothing, and one shown again reads at once and goes on", async () => {
    let hidden = false;
    const { lease, client } = watching({ isHidden: () => hidden });
    await vi.advanceTimersByTimeAsync(3_100);
    expect(client.get).toHaveBeenCalledTimes(1);
    hidden = true;
    lease.visibilityChanged();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(client.get).toHaveBeenCalledTimes(1);
    hidden = false;
    lease.visibilityChanged();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(client.get).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(3_100);
    expect(client.get).toHaveBeenCalledTimes(3);
  });

  it("a state heard while the page is hidden does not start it", async () => {
    const { lease, client } = make({ deps: { isHidden: () => true } });
    lease.setLive(heldByLan());
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.get).not.toHaveBeenCalled();
  });

  it("stops after 30 minutes without input and resumes on the next one", async () => {
    const { lease, client } = watching();
    await vi.advanceTimersByTimeAsync(WATCH_IDLE_MS - 60_000);
    lease.noteSeen();
    await vi.advanceTimersByTimeAsync(WATCH_IDLE_MS - 60_000);
    const before = client.get.mock.calls.length;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(client.get.mock.calls.length, "a scroll counts as input").toBeGreaterThan(before);
    await vi.advanceTimersByTimeAsync(40_000);
    const stopped = client.get.mock.calls.length;
    await vi.advanceTimersByTimeAsync(3_600_000);
    expect(client.get).toHaveBeenCalledTimes(stopped);
    lease.setLive(heldByLan({ rev: 11 }));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.get, "an event is not input").toHaveBeenCalledTimes(stopped);
    lease.noteInput();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(client.get).toHaveBeenCalledTimes(stopped + 1);
  });

  it("scrolling is not typing: it does not keep an idle holder's control", async () => {
    const { lease, client } = make();
    await lease.ensure();
    await vi.advanceTimersByTimeAsync(IDLE_RELEASE_MS - 30_000);
    lease.noteSeen();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(client.release).toHaveBeenCalledTimes(1);
  });

  it("a hundred viewers told at the same moment do not read at the same moment", async () => {
    const random = vi.spyOn(Math, "random");
    const at: number[] = [];
    const start = Date.now();
    for (let i = 0; i < 100; i++) {
      random.mockReturnValue(i / 100);
      const { lease } = make({ client: fakeClient({ get: vi.fn(async () => { at.push(Date.now() - start); return editState(); }) }) });
      lease.setLive(heldByLan());
    }
    await vi.advanceTimersByTimeAsync(5_000);
    expect(at).toHaveLength(100);
    expect(new Set(at).size).toBeGreaterThan(90);
    expect(Math.min(...at)).toBeGreaterThanOrEqual(1_500);
    expect(Math.max(...at)).toBeLessThanOrEqual(4_500);
  });
});

describe("LeaseController: control lost with no state in the answer", () => {
  const lostWithout = async (get: LeaseClient["get"]) => {
    const made = make({ client: fakeClient({ get: vi.fn(get), renew: vi.fn(async () => Promise.reject(new ApiError(409, "lost", "edit_lost"))) }) });
    await made.lease.ensure();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(made.lease.blocked()).toBe(true);
    return made;
  };

  it("the read after it fails: a live state that says free lets the person type again", async () => {
    const { lease } = await lostWithout(async () => Promise.reject(new Error("offline")));
    lease.setLive(editState());
    expect(lease.blocked()).toBe(false);
    expect(lease.getSnapshot().canEdit).toBe(true);
  });

  it("the read after it fails and there is no live view: the next write asks the server instead of being refused for good", async () => {
    let online = false;
    const { lease, client } = await lostWithout(async () => (online ? editState() : Promise.reject(new Error("offline"))));
    online = true;
    await vi.advanceTimersByTimeAsync(5_000);
    expect(await lease.ensure()).toBe(true);
    expect(client.start).toHaveBeenCalledTimes(2);
  });
});

describe("LeaseController: what the re-read says counts like an event", () => {
  it("an ask nobody answered starts when only the re-read says it may", async () => {
    const mine = (can_start: boolean) => heldByLan({ requests: [{ id: "req-1", user: me, expires_in_ms: 60_000, can_start }] });
    const client = fakeClient({ get: vi.fn(async () => mine(true)) });
    const { lease } = make({ client });
    lease.setLive(mine(false));
    await lease.ask();
    expect(client.start).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(3_100);
    expect(client.start).toHaveBeenCalledTimes(1);
    expect(lease.getSnapshot().status).toBe("holder");
  });

  it("a slow re-read does not overwrite an event that came after it was asked", async () => {
    let answer!: (s: EditState) => void;
    const client = fakeClient({ get: vi.fn(() => new Promise<EditState>(r => { answer = r; })) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    await vi.advanceTimersByTimeAsync(3_100);
    lease.setLive(editState());
    expect(lease.blocked()).toBe(false);
    answer(heldByLan());
    await vi.advanceTimersByTimeAsync(0);
    expect(lease.blocked()).toBe(false);
  });

  it("a re-read that was overtaken does not end the re-reading", async () => {
    let answer!: (s: EditState) => void;
    const client = fakeClient({ get: vi.fn(() => new Promise<EditState>(r => { answer = r; })) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    await vi.advanceTimersByTimeAsync(3_100);
    lease.setLive(heldByLan({ rev: 11 }));
    answer(editState());
    await vi.advanceTimersByTimeAsync(3_100);
    expect(client.get).toHaveBeenCalledTimes(2);
  });

  it("a blocked write's own slow read does not overwrite a newer event either", async () => {
    let answer!: (s: EditState) => void;
    const client = fakeClient({ get: vi.fn(() => new Promise<EditState>(r => { answer = r; })) });
    const { lease } = make({ client });
    lease.setLive(heldByLan());
    const write = lease.ensure();
    lease.setLive(heldByLan({ rev: 12 }));
    answer(editState({ rev: 10 }));
    expect(await write).toBe(false);
    expect(client.start).not.toHaveBeenCalled();
  });
});
