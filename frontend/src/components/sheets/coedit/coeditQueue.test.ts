import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ApplyOpsRequest } from "@/api/generated/model";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import { COEDIT_NOTICE_MS, COEDIT_OFFLINE_MS, COEDIT_RETRY_MS, CoeditController, splitOps } from "./coeditQueue";
import { COEDIT_SENTENCES, type OverlayCell } from "./overlay";
import { hashPresenceColor } from "./presenceStore";
import { CoeditMockServer, type MockCell } from "./__tests__/coeditServer";
import { announceSignOut, noteSignedIn } from "../collab/signOutSync";
import { loadCoeditUnsent } from "../collab/unsentStore";
import { NotSent } from "../grid/sheet/sheetOpsErrors";

const ME = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";

const flush = async (rounds = 8) => {
  for (let i = 0; i < rounds; i++) await Promise.resolve();
  await new Promise(resolve => setTimeout(resolve, 0));
  for (let i = 0; i < rounds; i++) await Promise.resolve();
};

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });

interface HeldSend {
  body: ApplyOpsRequest;
  headers: Record<string, string>;
  resolve: (reply: ApplyOpsResponse) => void;
  reject: (error: unknown) => void;
}

interface Options {
  server?: CoeditMockServer;
  tab?: string;
  client?: string;
  refreshMinMs?: number;
  holdSend?: boolean;
  holdRead?: boolean;
  user?: string;
  workbookId?: string;
  offline?: boolean;
  tabName?: string;
}

class Harness {
  readonly server: CoeditMockServer;
  readonly tab: string;
  readonly client: string;
  overlay: OverlayCell[] = [];
  shown = new Map<string, MockCell>();
  shownRev: number;
  controller: CoeditController;
  held: HeldSend[] = [];
  heldReads: (() => void)[] = [];
  sends: { body: ApplyOpsRequest; headers: Record<string, string> }[] = [];
  holdSend: boolean;
  holdRead: boolean;
  offline: boolean;
  tabName?: string;
  readonly user?: string;
  reloads = 0;
  /** Replaces the next answer with one of these (an Error throws it, a reply returns it). */
  answers: ((req: { body: ApplyOpsRequest; headers: Record<string, string> }) => ApplyOpsResponse | Error | null)[] = [];

  constructor(options: Options = {}) {
    this.server = options.server ?? new CoeditMockServer();
    this.server.refreshMinMs = options.refreshMinMs ?? 0;
    this.tab = options.tab ?? "s1";
    this.client = options.client ?? ME;
    this.holdSend = options.holdSend === true;
    this.holdRead = options.holdRead === true;
    this.offline = options.offline === true;
    this.tabName = options.tabName;
    this.user = options.user;
    this.shownRev = this.server.rev;
    this.copyShown();
    this.controller = new CoeditController({
      tab: this.tab,
      client: this.client,
      session: "sess",
      user: options.user ?? null,
      workbookId: options.workbookId,
      tabName: () => this.tabName,
      initialRev: this.server.rev,
      refreshMinMs: options.refreshMinMs ?? 0,
      send: async (body, headers) => {
        this.sends.push({ body, headers });
        if (this.offline) throw new ApiError(503, "unavailable", "unavailable");
        const override = this.answers.shift();
        if (override !== undefined) {
          const answer = override({ body, headers });
          if (answer instanceof Error) throw answer;
          if (answer !== null) return answer;
        }
        if (this.holdSend) {
          return new Promise<ApplyOpsResponse>((resolve, reject) => this.held.push({ body, headers, resolve, reject }));
        }
        return this.applyNow(body, headers);
      },
      read: async () => {
        if (this.holdRead) await new Promise<void>(resolve => this.heldReads.push(resolve));
        const tab = this.server.tab(this.tab);
        const read = this.server.readCells(this.tab, { r0: 0, c0: 0, r1: tab.rows - 1, c1: tab.cols - 1 });
        this.shown = new Map(read.cells.map(cell => [`${cell.r}:${cell.c}`, cell]));
        return this.server.rev;
      },
      setOverlay: cells => {
        this.overlay = cells;
      },
      onRev: rev => {
        this.shownRev = Math.max(this.shownRev, rev);
      },
      onReload: () => {
        this.reloads += 1;
      },
    });
  }

  private copyShown(): void {
    this.shown = new Map(this.server.cellsOf(this.tab).map(cell => [`${cell.r}:${cell.c}`, cell]));
  }

  private applyNow(body: ApplyOpsRequest, headers: Record<string, string>): ApplyOpsResponse {
    const author = this.user === undefined ? undefined : { id: this.user, name: "Me" };
    const reply = this.server.write({ tab: this.tab, body: body as unknown as { ops: Record<string, unknown>[] }, headers, author });
    if (reply.status !== 200) {
      const err = reply.body as { error?: string; code?: string };
      throw new ApiError(reply.status, err.error ?? "the write failed", err.code, reply.body);
    }
    return reply.body as ApplyOpsResponse;
  }

  async release(index = 0): Promise<void> {
    const held = this.held.splice(index, 1)[0]!;
    try {
      held.resolve(this.applyNow(held.body, held.headers));
    } catch (error) {
      held.reject(error);
    }
    await flush();
  }

  async releaseRead(): Promise<void> {
    for (const done of this.heldReads.splice(0)) done();
    await flush();
  }

  /** What the person sees: the cells read at rev R, overlaid with my unanswered edits. */
  visible(): Map<string, string> {
    const map = new Map<string, string>();
    for (const [k, cell] of this.shown) map.set(k, cell.i ?? "");
    for (const cell of this.overlay) map.set(`${cell.r}:${cell.c}`, cell.input);
    return map;
  }

  countText(text: string): number {
    let n = 0;
    for (const value of this.visible().values()) if (value === text) n += 1;
    return n;
  }

  overlayAt(r: number, c: number): string | undefined {
    return this.overlay.find(cell => cell.r === r && cell.c === c)?.input;
  }
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("typing never waits", () => {
  it("shows 10 quick entries at once, sends one request at a time, and lands each at its place while others write", async () => {
    const h = new Harness({ holdSend: true });
    const ops = Array.from({ length: 10 }, (_, i) => set(i, 1, `v${i}`));
    const submitting = Promise.all(ops.map(op => h.controller.submit([op])));
    await flush();
    expect(h.sends).toHaveLength(1);
    expect(h.overlay).toHaveLength(10);
    for (let i = 0; i < 10; i++) expect(h.overlayAt(i, 1)).toBe(`v${i}`);

    // Somebody inserts 2 rows at the top while the first write waits for its answer.
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 2 }]);
    h.controller.applyEdits(foreign.event);
    for (let i = 0; i < 10; i++) expect(h.overlayAt(i + 2, 1)).toBe(`v${i}`);
    expect(h.overlayAt(0, 1)).toBeUndefined();

    // The first answer rebases its cell, then the second request goes out, still one at a time.
    await h.release();
    expect(h.sends).toHaveLength(2);
    expect(h.overlayAt(3, 1)).toBe("v1");
    while (h.held.length > 0) {
      const before = h.sends.length;
      await h.release();
      expect(h.sends.length).toBe(Math.min(10, before + 1));
      expect(h.held.length).toBeLessThanOrEqual(1);
    }
    await submitting;
    await flush();
    expect(h.overlay).toEqual([]);
    const visible = h.visible();
    for (let i = 0; i < 10; i++) {
      expect(visible.get(`${i + 2}:1`)).toBe(`v${i}`);
      expect(h.countText(`v${i}`)).toBe(1);
    }
  });
});

describe("edits events and reads", () => {
  it("reads the visible rows once at most every refresh_min_ms for someone else's events, and never for my own", async () => {
    vi.useFakeTimers();
    const h = new Harness({ refreshMinMs: 250, user: "u1" });
    await vi.advanceTimersByTimeAsync(0);
    const start = h.server.reads;

    // My own event reads nothing.
    h.controller.applyEdits({
      rev: h.server.rev + 1,
      author: { id: "u1", name: "Me" },
      client: ME,
      steps: [{ step: "cells", tab: "s1", ranges: [{ r0: 0, c0: 0, r1: 0, c1: 0 }] }],
      refresh_min_ms: 250,
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(h.server.reads).toBe(start);

    // Five foreign events inside one refresh window: one read, then one more after the window.
    for (let i = 0; i < 5; i++) {
      const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: i, input: `x${i}` }]);
      h.controller.applyEdits(foreign.event);
    }
    await vi.advanceTimersByTimeAsync(1);
    await Promise.resolve();
    await Promise.resolve();
    expect(h.server.reads).toBe(start + 1);
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 9, input: "late" }]);
    h.controller.applyEdits(foreign.event);
    await vi.advanceTimersByTimeAsync(100);
    expect(h.server.reads).toBe(start + 1);
    await vi.advanceTimersByTimeAsync(200);
    expect(h.server.reads).toBe(start + 2);
  });

  it("shows the same screen whichever of the answer, my event or the read comes first", async () => {
    const screens: string[] = [];
    const ownEvent = (rev: number) => ({
      rev,
      author: { id: "u-me", name: "Me" },
      client: ME,
      steps: [{ step: "cells" as const, tab: "s1", ranges: [{ r0: 2, c0: 1, r1: 2, c1: 1 }] }],
      refresh_min_ms: 0,
    });
    for (const order of ["answer-only", "answer-then-event", "event-then-answer", "answer-without-event-read"] as const) {
      const h = new Harness({ holdSend: true, holdRead: order === "answer-without-event-read" });
      const submitting = h.controller.submit([set(2, 1, "mine")]);
      await flush();
      const held = h.held[0]!;
      const reply = h.server.write({ tab: "s1", body: held.body as never, headers: held.headers });
      const landed = reply.body as ApplyOpsResponse;
      if (order === "answer-then-event") {
        held.resolve(landed);
        await flush();
        h.controller.applyEdits(ownEvent(landed.rev));
      } else if (order === "event-then-answer") {
        h.controller.applyEdits(ownEvent(landed.rev));
        held.resolve(landed);
      } else {
        held.resolve(landed);
      }
      await flush();
      if (order === "answer-without-event-read") await h.releaseRead();
      await submitting;
      await flush();
      screens.push(
        [...h.visible()]
          .filter(([, v]) => v !== "")
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([k, v]) => `${k}=${v}`)
          .join("|"),
      );
      expect(h.countText("mine")).toBe(1);
    }
    expect(new Set(screens).size).toBe(1);
    expect(screens[0]).toBe("2:1=mine");
  });
});

describe("answers and their screen", () => {
  it("puts a rebased write's pending cells at their new place before the read clears them", async () => {
    const h = new Harness({ holdRead: true });
    // A foreign write lands after my base and before my request reaches the server.
    h.server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }]);
    const reply = h.server.write({ tab: "s1", body: { base_rev: h.server.rev, client: h.client, ops: [set(4, 0, "mine")] } as never, headers: { "X-Egret-Sheet-Write": "w-pre" } });
    expect(reply.status).toBe(200);
    // Fresh controller at the old base: the server rebases the set from row 4 to row 5.
    const oldRev = 10;
    const reply2 = h.server.write({ tab: "s1", body: { base_rev: oldRev, client: h.client, ops: [set(4, 0, "second")] } as never, headers: { "X-Egret-Sheet-Write": "w-rebased" } });
    expect((reply2.body as { rebased?: boolean }).rebased).toBe(true);
    // Through the controller, on a server whose foreign insert is not yet in my event stream.
    const h2 = new Harness({ holdRead: true, holdSend: true });
    const insert = h2.server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }]);
    const submitting = h2.controller.submit([set(4, 0, "mine")]);
    await flush();
    const held = h2.held[0]!;
    // Move the server's fork point: send this write against the older base.
    const real = h2.server.write({ tab: "s1", body: { base_rev: 10, client: h2.client, ops: [set(4, 0, "mine")] } as never, headers: held.headers });
    held.resolve(real.body as ApplyOpsResponse);
    await flush();
    // The insert's event is still on its way: the screen has the old layout, and so has what is pending on it.
    expect(h2.overlayAt(4, 0)).toBe("mine");
    expect(h2.heldReads).toHaveLength(0);
    h2.controller.applyEdits(insert.event);
    await flush();
    expect(h2.overlayAt(5, 0)).toBe("mine");
    expect(h2.overlayAt(4, 0)).toBeUndefined();
    await h2.releaseRead();
    await submitting;
    await flush();
    expect(h2.overlay).toEqual([]);
    expect(h2.countText("mine")).toBe(1);
  });

  it("shows the dropped sentence with the person's name", async () => {
    const h2 = new Harness();
    h2.answers.push(() => ({
      rev: h2.server.rev + 1,
      version: 1,
      changed: [],
      styles: [],
      inverse: [],
      rows: 40,
      cols: 26,
      reload: false,
      dropped: [{ index: 0, cells: 3, reason: "deleted", by: { id: "u2", name: "Lan" } }],
    }));
    await h2.controller.submit([set(1, 1, "gone")]);
    await flush();
    expect(h2.controller.getSnapshot().notice).toBe("Lan deleted those rows, so 3 of your changes had no place.");
    const h3 = new Harness();
    h3.answers.push(() => ({
      rev: h3.server.rev + 1,
      version: 1,
      changed: [],
      styles: [],
      inverse: [],
      rows: 40,
      cols: 26,
      reload: false,
      dropped: [{ index: 0, cells: 2, reason: "merged" }],
    }));
    await h3.controller.submit([set(1, 1, "gone")]);
    await flush();
    expect(h3.controller.getSnapshot().notice).toBe("Someone merged those cells, so 2 of your changes had no place.");
  });

  it("an op_rejected keeps the typed text to copy and goes on with what waits", async () => {
    const h = new Harness({ holdSend: true });
    const first = h.controller.submit([set(0, 0, "first")]);
    const second = h.controller.submit([set(1, 0, "second")]);
    await flush();
    h.held.shift()!.reject(new ApiError(409, "op rejected", "op_rejected", { error: "op rejected", code: "op_rejected", details: { index: 0, reason: "changed", by: { id: "u2", name: "Lan" } } }));
    await flush();
    expect(h.controller.getSnapshot().refusal).toBe("Lan changed this at the same time. Your change was not made.");
    expect(h.controller.getSnapshot().kept?.rows.map(r => r.text)).toContain("first");
    expect(h.controller.getSnapshot().kept?.copyText).toContain("first");
    // The second write still goes out and lands.
    expect(h.held).toHaveLength(1);
    expect(h.sends).toHaveLength(2);
    await h.release();
    await Promise.all([first, second]);
    await flush();
    expect(h.countText("first")).toBe(0);
    expect(h.countText("second")).toBe(1);
  });

  it("names each fatal code with the sentence the plan names", async () => {
    // version_too_old
    const v = new Harness();
    v.answers.push(() => new ApiError(409, "old", "version_too_old", { error: "old", code: "version_too_old", details: { current_rev: 90 } }));
    await v.controller.submit([set(0, 0, "x")]);
    expect(v.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.versionTooOld);
    expect(v.controller.getSnapshot().kept?.rows.map(r => r.text)).toContain("x");
    // coedit_full: read-only with its sentence, retrying by itself (T16)
    const full = new Harness();
    full.answers.push(() => new ApiError(409, "full", "coedit_full", { error: "full", code: "coedit_full", details: { limit: 20 } }));
    void full.controller.submit([set(0, 0, "x")]);
    await flush();
    expect(full.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.coeditFull);
    expect(full.controller.getSnapshot().readOnly).toBe(COEDIT_SENTENCES.coeditFull);
    full.controller.dispose();
    // coedit_off
    const off = new Harness();
    off.answers.push(() => new ApiError(409, "off", "coedit_off", { error: "off", code: "coedit_off", details: {} }));
    await off.controller.submit([set(0, 0, "x")]);
    expect(off.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.coeditOff);
    // 501 as today
    const notBuilt = new Harness();
    notBuilt.answers.push(() => new ApiError(501, "base_rev is not implemented yet", "not_implemented", { error: "base_rev is not implemented yet", code: "not_implemented" }));
    await notBuilt.controller.submit([set(0, 0, "x")]);
    expect(notBuilt.controller.getSnapshot().problem?.message).toMatch(/Something went wrong on the server/);
    // resync
    const resync = new Harness();
    resync.controller.applyResync({ reason: "too_old" });
    expect(resync.controller.getSnapshot().notice).toBe(COEDIT_SENTENCES.versionTooOld);
    expect(resync.reloads).toBe(1);
  });
});

describe("someone else changes my cell", () => {
  it("flashes in their colour and says who changed which cell in the status bar", async () => {
    const h = new Harness();
    await h.controller.submit([set(3, 2, "mine")]);
    await flush();
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 3, c: 2, input: "theirs" }]);
    h.controller.applyEdits(foreign.event);
    await flush();
    const snap = h.controller.getSnapshot();
    expect(snap.notice).toBe("Lan changed C4");
    expect(snap.flash).toEqual({ tab: "s1", r: 3, c: 2, color: hashPresenceColor("u2"), who: "Lan" });
  });

  it("keeps my text while I type in that cell, and Enter wins", async () => {
    const h = new Harness({ holdSend: true });
    const submitting = h.controller.submit([set(2, 1, "typing")]);
    await flush();
    const held = h.held[0]!;
    // Somebody changes the same cell before my write reaches the server.
    const foreign = h.server.foreign("s1", "c-minh", [{ op: "set", r: 2, c: 1, input: "theirs" }]);
    h.controller.applyEdits(foreign.event);
    await flush();
    expect(h.overlayAt(2, 1)).toBe("typing");
    expect(h.visible().get("2:1")).toBe("typing");
    expect(h.controller.getSnapshot().notice).toBe("Minh changed B3");
    held.resolve(h.server.write({ tab: "s1", body: held.body as never, headers: held.headers }).body as ApplyOpsResponse);
    await submitting;
    await flush();
    expect(h.countText("typing")).toBe(1);
    expect(h.countText("theirs")).toBe(0);
    expect(h.visible().get("2:1")).toBe("typing");
  });
});

describe("edge cases", () => {
  it("sends 1,200 ops in three requests with another person's write between them", async () => {
    const server = new CoeditMockServer([{ key: "s1", rows: 60, cols: 40 }]);
    server.refreshMinMs = 0;
    const h = new Harness({ server, holdSend: true });
    const ops = Array.from({ length: 1200 }, (_, i) => set(Math.floor(i / 40), i % 40, `n${i}`));
    const submitting = h.controller.submit(ops);
    await flush();
    expect(h.held).toHaveLength(1);
    await h.release();
    const foreign = server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 1 }]);
    h.controller.applyEdits(foreign.event);
    while (h.held.length > 0) await h.release();
    await submitting;
    await flush();
    expect(h.sends.map(s => s.body.ops.length)).toEqual([500, 500, 200]);
    expect(h.overlay).toEqual([]);
    const cells = server.cellsOf("s1");
    expect(cells).toHaveLength(1200);
    for (const cell of cells) expect(cell.r).toBeGreaterThanOrEqual(1);
    const inputs = new Set(cells.map(c => c.i));
    expect(inputs.has("n0")).toBe(true);
    expect(inputs.has("n1199")).toBe(true);
  });

  it("resync while a dialog's write waits reloads and says so; the queue can go on after", async () => {
    const h = new Harness({ holdSend: true });
    const change = h.controller.change([set(0, 0, "dialog")]);
    await flush();
    h.controller.applyResync({ reason: "restored" });
    await flush();
    expect(h.reloads).toBe(1);
    expect(h.controller.getSnapshot().notice).toBe(COEDIT_SENTENCES.versionTooOld);
    // The held write still answers and the dialog's caller gets its reply.
    await h.release();
    await expect(change).resolves.toMatchObject({ rev: expect.any(Number) });
    h.holdSend = false;
    await h.controller.submit([set(1, 1, "after")]);
    await flush();
    expect(h.countText("after")).toBe(1);
  });

  it("two sheets opened one after the other keep their own cells and overlay", async () => {
    const server = new CoeditMockServer();
    const s1 = new Harness({ server, tab: "s1", client: "aaaaaaaa-0000-4000-8000-000000000001" });
    await s1.controller.submit([set(0, 0, "one")]);
    await flush();
    s1.controller.dispose();
    const s2 = new Harness({ server, tab: "s2", client: "bbbbbbbb-0000-4000-8000-000000000002" });
    await s2.controller.submit([set(0, 0, "two")]);
    await flush();
    expect(server.cellsOf("s1").map(c => c.i)).toContain("one");
    expect(server.cellsOf("s2").map(c => c.i)).toContain("two");
  });
});

describe("request limits and the status line", () => {
  it("splits at 500 ops and cuts a big set_range by rows at 100,000 cells", () => {
    const many = Array.from({ length: 1_001 }, (_, i) => set(i, 0, "x"));
    expect(splitOps(many).map(part => part.length)).toEqual([500, 500, 1]);
    const row = Array.from({ length: 100 }, () => "v");
    const parts = splitOps([{ op: "set_range", r: 3, c: 0, inputs: Array.from({ length: 1_500 }, () => row) }]);
    const shape = parts.map(part => part.map(op => (op.op === "set_range" ? [op.r, op.inputs.length] : null)));
    expect(shape).toEqual([[[3, 1_000]], [[1_003, 500]]]);
  });

  it("a notice goes away by itself", async () => {
    vi.useFakeTimers();
    try {
      const h = new Harness();
      h.controller.applyResync({ reason: "restored" });
      expect(h.controller.getSnapshot().notice).toBe(COEDIT_SENTENCES.versionTooOld);
      await vi.advanceTimersByTimeAsync(COEDIT_NOTICE_MS);
      expect(h.controller.getSnapshot().notice).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("names the cell where my text is now, after lines were inserted above it", async () => {
    const h = new Harness();
    await h.controller.submit([set(3, 2, "mine")]);
    await flush();
    h.controller.applyEdits(h.server.foreign("s1", "bbbbbbbb-0000-4000-8000-000000000002", [{ op: "insert_rows", at: 0, count: 2 }]).event);
    await flush();
    h.controller.applyEdits(h.server.foreign("s1", "bbbbbbbb-0000-4000-8000-000000000002", [set(5, 2, "theirs")]).event);
    await flush();
    expect(h.controller.getSnapshot().notice).toContain("C6");
  });
});

describe("a write keeps the revision it was made on", () => {
  it("an ask keeps its captured revision while rows are inserted above", async () => {
    const h = new Harness({ holdSend: true });
    const first = h.controller.submit([set(0, 0, "first")]);
    await flush();
    // A dialog asks for something at row 5, captured now.
    const asking = h.controller.ask(() => [set(5, 0, "anchor")]);
    await flush();
    // Somebody inserts 3 rows above while it waits; the screen hears the event.
    const insert = h.server.foreign("s1", "c-lan", [{ op: "insert_rows", at: 0, count: 3 }]);
    h.controller.applyEdits(insert.event);
    await flush();
    await h.release();
    expect(h.sends).toHaveLength(2);
    expect(h.sends[1]!.body.base_rev).toBe(10);
    expect(h.sends[1]!.body.ops).toEqual([set(5, 0, "anchor")]);
    await h.release();
    await asking;
    await flush();
    const visible = h.visible();
    expect(visible.get("8:0")).toBe("anchor");
    expect(visible.get("5:0")).toBeUndefined();
    expect(visible.get("3:0")).toBe("first");
    await first;
  });

  it("splits a submit after a line op with the answer's revision, never the old one", async () => {
    const h = new Harness({ holdSend: true });
    const ops: CellOp[] = [{ op: "insert_rows", at: 0, count: 2 }, ...Array.from({ length: 499 }, (_, i) => set(5, i, `a${i}`)), ...Array.from({ length: 21 }, (_, i) => set(10, i, `b${i}`))];
    expect(ops).toHaveLength(521);
    const submitting = h.controller.submit(ops);
    await flush();
    await h.release();
    await flush();
    expect(h.sends).toHaveLength(2);
    const firstRev = 11;
    expect(h.sends[1]!.body.base_rev).toBe(firstRev);
    await h.release();
    await submitting;
    await flush();
    const cells = h.server.cellsOf("s1");
    expect(cells.find(cell => cell.r === 10 && cell.c === 0)?.i).toBe("b0");
    expect(cells.find(cell => cell.r === 12 && cell.c === 0)).toBeUndefined();
    expect(cells.find(cell => cell.r === 5 && cell.c === 0)?.i).toBe("a0");
  });
});

const drain = async () => {
  for (let i = 0; i < 30; i++) await Promise.resolve();
};

const USER = "11111111-1111-4111-8111-111111111111";
const WB = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

describe("offline and lost access (T16)", () => {
  it("says offline after 5 s, keeps typing, and sends each write once when the connection is back", async () => {
    vi.useFakeTimers();
    try {
      sessionStorage.clear();
      const h = new Harness({ offline: true });
      void h.controller.submit([set(0, 0, "a")]);
      await drain();
      expect(h.controller.getSnapshot().problem).toBeNull();
      await vi.advanceTimersByTimeAsync(COEDIT_OFFLINE_MS - 1);
      expect(h.controller.getSnapshot().problem).toBeNull();
      await vi.advanceTimersByTimeAsync(1);
      await drain();
      expect(h.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.offline);
      expect(h.controller.getSnapshot().offline).toBe(true);
      // Typing goes on while offline: the overlay shows it.
      void h.controller.submit([set(1, 0, "b")]);
      await drain();
      expect(h.overlayAt(1, 0)).toBe("b");
      expect(h.controller.getSnapshot().readOnly).toBeNull();
      // Back online: same write ids, each cell once, and nothing stands.
      h.offline = false;
      h.controller.retry();
      for (let i = 0; i < 10; i++) {
        await drain();
        await vi.advanceTimersByTimeAsync(0);
      }
      await drain();
      const ids = h.sends.map(send => send.headers["X-Egret-Sheet-Write"]);
      expect(new Set(ids).size).toBe(2);
      const cells = h.server.cellsOf("s1");
      expect(cells.find(cell => cell.r === 0 && cell.c === 0)?.i).toBe("a");
      expect(cells.find(cell => cell.r === 1 && cell.c === 0)?.i).toBe("b");
      expect(cells).toHaveLength(2);
      expect(h.controller.getSnapshot().problem).toBeNull();
      expect(h.controller.getSnapshot().readOnly).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("takes at most 2,000 ops offline, then read-only, and sends them all once when back", async () => {
    sessionStorage.clear();
    const server = new CoeditMockServer([{ key: "s1", rows: 50, cols: 40 }]);
    server.refreshMinMs = 0;
    const h = new Harness({ server, offline: true });
    const ops = Array.from({ length: 2000 }, (_, i) => set(Math.floor(i / 40), i % 40, `v${i}`));
    void h.controller.submit(ops);
    await flush();
    expect(h.controller.getSnapshot().readOnly).toBe(COEDIT_SENTENCES.offline);
    void h.controller.submit([set(0, 0, "more")]);
    await flush();
    expect(h.overlayAt(0, 0)).toBe("v0");
    expect(h.countText("more")).toBe(0);
    h.offline = false;
    h.controller.retry();
    for (let i = 0; i < 10; i++) await flush();
    const cells = h.server.cellsOf("s1");
    expect(cells).toHaveLength(2000);
    expect(new Set(cells.map(cell => cell.i)).size).toBe(2000);
    expect(new Set(h.sends.map(send => send.headers["X-Egret-Sheet-Write"])).size).toBe(4);
    expect(h.controller.getSnapshot().readOnly).toBeNull();
    expect(h.controller.getSnapshot().problem).toBeNull();
  });

  it("coedit_full is read-only with its sentence, and editing opens by itself when a place opens", async () => {
    vi.useFakeTimers();
    try {
      const h = new Harness();
      h.answers.push(() => new ApiError(409, "full", "coedit_full", { error: "full", code: "coedit_full", details: { limit: 20 } }));
      void h.controller.submit([set(0, 0, "x")]);
      await drain();
      expect(h.controller.getSnapshot().readOnly).toBe(COEDIT_SENTENCES.coeditFull);
      expect(h.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.coeditFull);
      expect(h.server.cellsOf("s1")).toHaveLength(0);
      expect(h.overlayAt(0, 0)).toBe("x");
      // Read-only: what is typed now is not taken.
      void h.controller.submit([set(1, 0, "taken")]);
      await drain();
      expect(h.overlayAt(1, 0)).toBeUndefined();
      // A place opens: the retry goes out and the sheet is editable again.
      await vi.advanceTimersByTimeAsync(COEDIT_RETRY_MS[0]!);
      await drain();
      expect(h.server.cellsOf("s1").map(cell => cell.i)).toEqual(["x"]);
      expect(h.controller.getSnapshot().readOnly).toBeNull();
      expect(h.controller.getSnapshot().problem).toBeNull();
      void h.controller.submit([set(2, 0, "after")]);
      await drain();
      expect(h.server.cellsOf("s1").map(cell => cell.i)).toContain("after");
    } finally {
      vi.useRealTimers();
    }
  });

  it("write access lost at the next answer: read-only, the sentence, unsent listed to copy", async () => {
    const h = new Harness();
    h.answers.push(() => new ApiError(403, "forbidden", "forbidden", { error: "forbidden", code: "forbidden" }));
    await h.controller.submit([set(0, 0, "mine")]);
    await flush();
    expect(h.controller.getSnapshot().readOnly).toBe(COEDIT_SENTENCES.lostAccess);
    expect(h.controller.getSnapshot().problem?.message).toBe(COEDIT_SENTENCES.lostAccess);
    expect(h.controller.getSnapshot().kept?.rows.map(row => row.text)).toContain("mine");
    expect(h.controller.getSnapshot().pending).toBe(0);
    void h.controller.submit([set(1, 0, "after")]);
    await flush();
    expect(h.countText("after")).toBe(0);
  });

  it("write access lost within 30 s: queued changes become the kept list", async () => {
    const h = new Harness({ offline: true });
    void h.controller.submit([set(0, 0, "mine")]);
    await flush();
    h.controller.loseWriteAccess();
    await flush();
    expect(h.controller.getSnapshot().readOnly).toBe(COEDIT_SENTENCES.lostAccess);
    expect(h.controller.getSnapshot().kept?.rows.map(row => row.text)).toContain("mine");
    expect(h.controller.getSnapshot().pending).toBe(0);
  });

  it("drain waits for a write on its way: one that landed is not listed and its promises settle", async () => {
    const h = new Harness({ holdSend: true });
    const submitted = h.controller.submit([set(0, 0, "landed")]);
    await flush();
    expect(h.sends).toHaveLength(1);
    const draining = h.controller.drain();
    let drained = false;
    void draining.then(() => {
      drained = true;
    });
    const queued = h.controller.submit([set(1, 0, "queued")]);
    await flush();
    // The answer is not here yet: the write may have landed, so it is neither listed nor settled.
    expect(drained).toBe(false);
    await h.release();
    const { ops } = await draining;
    expect(ops).toEqual([set(1, 0, "queued")]);
    await submitted;
    await queued;
    expect(h.server.cellsOf("s1").map(cell => cell.i)).toEqual(["landed"]);
    expect(h.controller.getSnapshot().unsent).toBe(false);
  });

  it("drain lists a write that did not land, and settles queued submit, once and ask promises", async () => {
    const h = new Harness({ holdSend: true });
    const submitted = h.controller.submit([set(0, 0, "failed")]);
    const once = h.controller.once([set(1, 0, "once")]);
    const ask = h.controller.ask(() => [set(2, 0, "asked")]);
    await flush();
    expect(h.sends).toHaveLength(1);
    const draining = h.controller.drain();
    h.held[0]!.reject(new TypeError("Failed to fetch"));
    const { ops } = await draining;
    expect(ops).toEqual([set(0, 0, "failed"), set(1, 0, "once")]);
    await submitted;
    await expect(once).rejects.toBeInstanceOf(NotSent);
    await expect(ask).rejects.toBeInstanceOf(NotSent);
    expect(h.controller.getSnapshot().unsent).toBe(false);
  });

  it("reload: sends unsent ops again when their base is in the log, with the same write id", async () => {
    sessionStorage.clear();
    const server = new CoeditMockServer();
    server.refreshMinMs = 0;
    const h1 = new Harness({ server, offline: true, user: USER, workbookId: WB });
    void h1.controller.submit([set(2, 1, "after reload")]);
    await flush();
    const writeId = h1.sends[0]!.headers["X-Egret-Sheet-Write"];
    h1.controller.dispose();
    const h2 = new Harness({ server, user: USER, workbookId: WB });
    for (let i = 0; i < 5; i++) await flush();
    expect(h2.sends[0]!.headers["X-Egret-Sheet-Write"]).toBe(writeId);
    expect(server.cellsOf("s1").find(cell => cell.r === 2 && cell.c === 1)?.i).toBe("after reload");
    expect(h2.controller.getSnapshot().kept).toBeNull();
    expect(h2.controller.getSnapshot().problem).toBeNull();
  });

  it("reload: an op whose base fell out of the log is listed to copy", async () => {
    sessionStorage.clear();
    const server = new CoeditMockServer();
    server.refreshMinMs = 0;
    const h1 = new Harness({ server, offline: true, user: USER, workbookId: WB });
    void h1.controller.submit([set(2, 1, "old base")]);
    await flush();
    h1.controller.dispose();
    server.logFloor = server.rev + 20;
    const h2 = new Harness({ server, user: USER, workbookId: WB });
    for (let i = 0; i < 5; i++) await flush();
    const snap = h2.controller.getSnapshot();
    expect(snap.problem?.message).toBe(COEDIT_SENTENCES.versionTooOld);
    expect(snap.kept?.rows.map(row => row.text)).toContain("old base");
    expect(snap.kept?.copyText).toContain("old base");
    expect(server.cellsOf("s1")).toHaveLength(0);
  });

  it("signing out clears the kept text and its stored copy", async () => {
    sessionStorage.clear();
    const h = new Harness({ user: USER, workbookId: WB });
    h.answers.push(() => new ApiError(409, "op rejected", "op_rejected", { error: "op rejected", code: "op_rejected", details: { index: 0, reason: "changed", by: { id: "u2", name: "Lan" } } }));
    await h.controller.submit([set(0, 0, "kept")]);
    await flush();
    expect(h.controller.getSnapshot().kept?.rows.map(row => row.text)).toContain("kept");
    expect(sessionStorage.length).toBeGreaterThan(0);
    try {
      announceSignOut();
      await flush();
      expect(h.controller.getSnapshot().kept).toBeNull();
      expect(sessionStorage.length).toBe(0);
    } finally {
      noteSignedIn();
    }
  });
});

describe("write ids, dispose and the offline backlog (T16 fix)", () => {
  it("gives a write its id when it is queued, keeps it in storage and repeats it on reload", async () => {
    sessionStorage.clear();
    const server = new CoeditMockServer();
    server.refreshMinMs = 0;
    const h1 = new Harness({ server, holdSend: true, user: USER, workbookId: WB });
    void h1.controller.submit([set(0, 0, "first")]);
    void h1.controller.submit([set(1, 0, "second")]);
    await flush();
    expect(h1.sends).toHaveLength(1);
    const stored = loadCoeditUnsent(USER, WB, "s1")!;
    expect(stored.writes).toHaveLength(2);
    expect(stored.writes.every(w => typeof w.writeId === "string" && w.writeId !== "")).toBe(true);
    const ids = stored.writes.map(w => w.writeId!);
    expect(new Set(ids).size).toBe(2);
    expect(h1.sends[0]!.headers["X-Egret-Sheet-Write"]).toBe(ids[0]);
    h1.controller.dispose();
    const h2 = new Harness({ server, user: USER, workbookId: WB });
    for (let i = 0; i < 10; i++) await flush();
    expect(h2.sends.map(send => send.headers["X-Egret-Sheet-Write"])).toEqual(ids);
    for (const cell of server.cellsOf("s1")) expect(cell.i).toBeDefined();
    expect(server.cellsOf("s1")).toHaveLength(2);
  });

  it("a disposed controller sends nothing more, writes nothing to storage and takes no answer", async () => {
    sessionStorage.clear();
    const h = new Harness({ holdSend: true, user: USER, workbookId: WB });
    void h.controller.submit([set(0, 0, "first")]);
    void h.controller.submit([set(1, 0, "second")]);
    await flush();
    expect(h.sends).toHaveLength(1);
    const key = `egret:sheets:unsent:${USER}:${WB}:coedit:s1`;
    const before = sessionStorage.getItem(key);
    const overlayBefore = h.overlay.length;
    h.controller.dispose();
    const written: string[] = [];
    const original = Storage.prototype.setItem;
    const spy = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, k: string, v: string) {
      written.push(k);
      return original.call(this, k, v);
    });
    await h.release();
    for (let i = 0; i < 10; i++) await flush();
    spy.mockRestore();
    expect(h.sends).toHaveLength(1);
    expect(written).toEqual([]);
    expect(sessionStorage.getItem(key)).toBe(before);
    expect(h.overlay).toHaveLength(overlayBefore);
  });

  it("sign-out while a write hangs sends nothing more, writes nothing and keeps nothing", async () => {
    sessionStorage.clear();
    const h = new Harness({ holdSend: true, user: USER, workbookId: WB });
    void h.controller.submit([set(0, 0, "first")]);
    void h.controller.submit([set(1, 0, "second")]);
    await flush();
    expect(h.sends).toHaveLength(1);
    try {
      announceSignOut();
      await h.release();
      for (let i = 0; i < 10; i++) await flush();
      expect(h.sends).toHaveLength(1);
      expect(sessionStorage.length).toBe(0);
      expect(h.controller.getSnapshot().kept).toBeNull();
    } finally {
      noteSignedIn();
    }
  });

  it("lists the ops that do not fit the offline backlog instead of dropping them", async () => {
    sessionStorage.clear();
    const server = new CoeditMockServer([{ key: "s1", rows: 60, cols: 50 }]);
    server.refreshMinMs = 0;
    const h = new Harness({ server, offline: true });
    const first = Array.from({ length: 1900 }, (_, i) => set(Math.floor(i / 50), i % 50, `v${i}`));
    void h.controller.submit(first);
    await flush();
    const extra = Array.from({ length: 200 }, (_, i) => set(40 + Math.floor(i / 50), i % 50, `overflow-${i}`));
    void h.controller.submit(extra);
    await flush();
    const snap = h.controller.getSnapshot();
    expect(snap.readOnly).toBe(COEDIT_SENTENCES.offline);
    expect(snap.kept?.rows.map(row => row.text)).toContain("overflow-199");
    expect(snap.kept?.total).toBe(100);
    // Typing while the backlog is already full is listed too, not dropped.
    void h.controller.submit([set(0, 0, "after full")]);
    await flush();
    expect(h.controller.getSnapshot().kept?.rows.map(row => row.text)).toContain("after full");
    h.offline = false;
    h.controller.retry();
    for (let i = 0; i < 20; i++) await flush();
    expect(h.controller.getSnapshot().readOnly).toBeNull();
    const cells = h.server.cellsOf("s1");
    expect(cells).toHaveLength(2000);
    expect(cells.map(cell => cell.i)).not.toContain("overflow-199");
  });
});

describe("the setting changes while people type", () => {
  it("coedit_off keeps every waiting change listed to copy and sends nothing more", async () => {
    const h = new Harness({ holdSend: true });
    const first = h.controller.submit([set(0, 0, "first")]);
    const second = h.controller.submit([set(1, 0, "behind")]);
    await flush();
    h.held.shift()!.reject(new ApiError(409, "off", "coedit_off", { error: "off", code: "coedit_off", details: {} }));
    await flush();
    const snap = h.controller.getSnapshot();
    expect(snap.problem?.message).toBe(COEDIT_SENTENCES.coeditOff);
    expect(snap.kept?.rows.map(row => row.text)).toEqual(["first", "behind"]);
    expect(h.sends).toHaveLength(1);
    await Promise.all([first, second]);
  });
});

describe("undo and redo around refused and split writes", () => {
  const refusal = () => new ApiError(409, "rejected", "op_rejected", { code: "op_rejected" });
  const inputs = (h: Harness) => h.server.cellsOf("s1").map(cell => cell.i);

  it("an undo pressed before a write is refused does not take back the write before it", async () => {
    const h = new Harness();
    await h.controller.submit([set(0, 0, "kept")]);
    h.holdSend = true;
    const second = h.controller.submit([set(1, 0, "refused")]);
    const undone = h.controller.undo();
    await flush();
    h.held.shift()!.reject(refusal());
    await Promise.all([second, undone]);
    await flush();
    expect(h.sends).toHaveLength(2);
    expect(inputs(h)).toEqual(["kept"]);
    // Pressed again, after the answer, it takes back the write that is there.
    h.holdSend = false;
    await h.controller.undo();
    expect(inputs(h)).toEqual([]);
  });

  it("a change sent as several writes is undone, and redone, in one step", async () => {
    const h = new Harness();
    await h.controller.submit([set(0, 0, "before")]);
    const many = Array.from({ length: 2500 }, (_, i) => set(i + 1, 0, `v${i}`));
    expect(splitOps(many).length).toBeGreaterThan(1);
    await h.controller.submit(many);
    await h.controller.undo();
    await flush(40);
    expect(inputs(h)).toEqual(["before"]);
    await h.controller.redo();
    await flush(40);
    expect(inputs(h)).toHaveLength(2501);
  });
});

describe("the four S4 findings (T16FIX)", () => {
  it("a write refused within 5 s of a network failure does not show the offline sentence later", async () => {
    vi.useFakeTimers();
    try {
      sessionStorage.clear();
      const h = new Harness();
      h.answers.push(() => new ApiError(503, "unavailable", "unavailable"));
      h.answers.push(() => new ApiError(409, "rejected", "op_rejected", { error: "rejected", code: "op_rejected", details: { index: 0, reason: "changed", by: { id: "u2", name: "Lan" } } }));
      void h.controller.submit([set(0, 0, "x")]);
      await drain();
      await vi.advanceTimersByTimeAsync(COEDIT_RETRY_MS[0]!);
      await drain();
      await vi.advanceTimersByTimeAsync(COEDIT_OFFLINE_MS + 1000);
      await drain();
      const snap = h.controller.getSnapshot();
      expect(snap.problem).toBeNull();
      expect(snap.offline).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the oldest writes that fit the stored copy and says the rest is only in this tab", async () => {
    sessionStorage.clear();
    const big = "x".repeat(400_000);
    const h = new Harness({ offline: true, user: USER, workbookId: WB });
    void h.controller.submit([set(0, 0, `first-${big}`)]);
    void h.controller.submit([set(1, 0, `second-${big}`)]);
    void h.controller.submit([set(2, 0, `third-${big}`)]);
    await flush();
    const stored = loadCoeditUnsent(USER, WB, "s1");
    expect(stored).not.toBeNull();
    const inputs = stored!.writes.map(w => JSON.stringify(w.ops));
    expect(inputs[0]).toContain("first-");
    expect(inputs[1]).toContain("second-");
    expect(inputs.join("")).not.toContain("third-");
    expect(h.controller.getSnapshot().storeTrimmed).toBe(true);
  });

  it("stores the sheet name with the unsent copy so a deleted sheet is known by its name", async () => {
    sessionStorage.clear();
    const h = new Harness({ user: USER, workbookId: WB, offline: true, tabName: "Plan" });
    void h.controller.submit([set(0, 0, "x")]);
    await flush();
    expect(loadCoeditUnsent(USER, WB, "s1")?.name).toBe("Plan");
  });

  it("says the copy is only in this tab when the first queued write is too large to store", async () => {
    sessionStorage.clear();
    const h = new Harness({ offline: true, user: USER, workbookId: WB });
    void h.controller.submit([set(0, 0, "x".repeat(1_100_000))]);
    await flush();
    expect(loadCoeditUnsent(USER, WB, "s1")).toBeNull();
    expect(h.controller.getSnapshot().storeTrimmed).toBe(true);
  });

  it("says the copy is only in this tab when the browser refuses to store it", async () => {
    sessionStorage.clear();
    const original = Storage.prototype.setItem;
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.includes(`:coedit:s1`)) throw new DOMException("full", "QuotaExceededError");
      return original.call(this, key, value);
    });
    try {
      const h = new Harness({ offline: true, user: USER, workbookId: WB });
      void h.controller.submit([set(0, 0, "x")]);
      await flush();
      expect(h.controller.getSnapshot().storeTrimmed).toBe(true);
    } finally {
      setItem.mockRestore();
    }
  });
});

describe("a write refused as version_too_old from the mocked server", () => {
  it("lists the typed text to copy on the sheet", async () => {
    sessionStorage.clear();
    const h = new Harness();
    h.server.logFloor = h.server.rev + 1;
    await h.controller.submit([set(0, 0, "typed before the log moved")]);
    const snap = h.controller.getSnapshot();
    expect(snap.problem?.code).toBe("version_too_old");
    expect(snap.problem?.message).toBe(COEDIT_SENTENCES.versionTooOld);
    expect(snap.kept?.rows.map(r => r.text)).toContain("typed before the log moved");
    expect(snap.kept?.copyText).toContain("typed before the log moved");
  });
});

describe("a write is mine when its author is me and its client is this tab", () => {
  const MY_ID = "5c1d9f30-1111-4222-8333-944455556666";

  it("does not take another person's write under my tab's client id for my own", async () => {
    const server = new CoeditMockServer();
    const h = new Harness({ server, holdSend: true, holdRead: true, user: MY_ID });
    void h.controller.submit([set(5, 2, "waiting")]);
    await flush();
    server.foreign("s1", ME, [{ op: "insert_rows", at: 0, count: 2 }], { id: "u2", name: "Lan" });
    h.controller.applyEdits(server.events.at(-1)!);
    expect(h.overlayAt(7, 2)).toBe("waiting");
    expect(h.overlayAt(5, 2)).toBeUndefined();
  });

  it("takes no write for its own while my id is unknown and this tab waits for none", async () => {
    const server = new CoeditMockServer();
    const h = new Harness({ server });
    await h.controller.submit([set(2, 1, "mine")]);
    await flush();
    server.foreign("s1", ME, [{ op: "set", r: 2, c: 1, input: "theirs" }], { id: "u2", name: "Lan" });
    h.controller.applyEdits(server.events.at(-1)!);
    expect(h.controller.getSnapshot().notice).toContain("Lan");
  });

});
