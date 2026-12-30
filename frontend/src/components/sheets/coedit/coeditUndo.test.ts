import { afterEach, describe, expect, it } from "vitest";
import { ApiError } from "@/api/client";
import type { ApplyOpsRequest } from "@/api/generated/model";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import { CoeditController } from "./coeditQueue";
import { StepStore } from "../doc/stepStore";
import { COEDIT_SENTENCES, type OverlayCell } from "./overlay";
import { CoeditMockServer } from "./__tests__/coeditServer";

const CLIENT = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";
const LAN = { id: "u2", name: "Lan" };

const flush = async (rounds = 10) => {
  for (let i = 0; i < rounds; i++) await Promise.resolve();
  await new Promise(resolve => setTimeout(resolve, 0));
  for (let i = 0; i < rounds; i++) await Promise.resolve();
};

const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const cell = (r: number, c: number, input: string) => ({ r, c, i: input, v: { t: "s" as const, v: input }, f: null, s: 0 });

interface Held {
  body: ApplyOpsRequest;
  headers: Record<string, string>;
  tab: string;
  resolve: (reply: ApplyOpsResponse) => void;
  reject: (error: unknown) => void;
}

interface Options {
  server?: CoeditMockServer;
  holdSend?: boolean;
  steps?: StepStore;
}

class Harness {
  readonly server: CoeditMockServer;
  readonly controller: CoeditController;
  overlay: OverlayCell[] = [];
  sends: { body: ApplyOpsRequest; headers: Record<string, string>; tab?: string }[] = [];
  held: Held[] = [];
  holdSend: boolean;
  reloads = 0;
  workbookReloads = 0;
  answers: ((req: { body: ApplyOpsRequest }) => ApplyOpsResponse | Error | null)[] = [];

  constructor(options: Options = {}) {
    this.server = options.server ?? new CoeditMockServer();
    this.server.refreshMinMs = 0;
    this.holdSend = options.holdSend === true;
    this.controller = new CoeditController({
      tab: "s1",
      client: CLIENT,
      session: "sess",
      initialRev: this.server.rev,
      refreshMinMs: 0,
      steps: options.steps,
      send: async (body, headers, tab) => {
        this.sends.push({ body, headers, tab });
        const override = this.answers.shift();
        if (override !== undefined) {
          const answer = override({ body });
          if (answer instanceof Error) throw answer;
          if (answer !== null) return answer;
        }
        if (this.holdSend) {
          return new Promise<ApplyOpsResponse>((resolve, reject) => this.held.push({ body, headers, tab: tab ?? "s1", resolve, reject }));
        }
        return this.applyNow(body, headers, tab ?? "s1");
      },
      read: async () => this.server.rev,
      setOverlay: cells => {
        this.overlay = cells;
      },
      onReload: () => {
        this.reloads += 1;
      },
      onWorkbookReload: () => {
        this.workbookReloads += 1;
      },
    });
  }

  private applyNow(body: ApplyOpsRequest, headers: Record<string, string>, tab: string): ApplyOpsResponse {
    const reply = this.server.write({ tab, body: body as unknown as { ops: Record<string, unknown>[] }, headers });
    if (reply.status !== 200) {
      const err = reply.body as { error?: string; code?: string };
      throw new ApiError(reply.status, err.error ?? "the write failed", err.code, reply.body);
    }
    return reply.body as ApplyOpsResponse;
  }

  async release(index = 0): Promise<void> {
    const held = this.held.splice(index, 1)[0]!;
    try {
      held.resolve(this.applyNow(held.body, held.headers, held.tab));
    } catch (error) {
      held.reject(error);
    }
    await flush();
  }

  cells(): Map<string, string> {
    const map = new Map<string, string>();
    for (const c of this.server.cellsOf("s1")) map.set(`${c.r}:${c.c}`, c.i ?? "");
    return map;
  }
}

const controllers: CoeditController[] = [];
function harness(options: Options = {}): Harness {
  const h = new Harness(options);
  controllers.push(h.controller);
  return h;
}

afterEach(() => {
  for (const controller of controllers.splice(0)) controller.dispose();
});

describe("co-editing T14: undo and redo", () => {
  it("the stack holds only my cell steps, each with the rev it was made at; undo sends undo: true with that rev", async () => {
    const h = harness();
    await h.controller.submit([set(0, 0, "a")]);
    await flush();
    expect(h.controller.getSnapshot().canUndo).toBe(true);
    const mineRev = h.server.rev;
    // Somebody else's write never enters my stack, and does not move the rev of my step.
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 5, c: 0, input: "theirs" }]);
    h.controller.applyEdits(foreign.event);
    await flush();
    expect(h.controller.getSnapshot().canUndo).toBe(true);
    await h.controller.undo();
    await flush();
    const undoRequest = h.sends.at(-1)!;
    expect(undoRequest.body.undo).toBe(true);
    expect(undoRequest.body.base_rev).toBe(mineRev);
    expect(undoRequest.body.ops).toEqual([expect.objectContaining({ op: "set", r: 0, c: 0, input: "" })]);
    expect(h.cells().get("0:0") ?? "").toBe("");
    expect(h.cells().get("5:0")).toBe("theirs");
    expect(h.controller.getSnapshot().canUndo).toBe(false);
    expect(h.controller.getSnapshot().canRedo).toBe(true);
  });

  it("an undo leaves another person's cell alone and says how many cells were kept, and by whom", async () => {
    const h = harness({ server: new CoeditMockServer([{ key: "s1", rows: 40, cols: 26, cells: [cell(2, 0, "old")] }]) });
    await h.controller.submit([set(0, 0, "mine"), set(1, 0, "mine2"), set(2, 0, "mine3")]);
    await flush();
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }, { op: "set", r: 1, c: 0, input: "theirs2" }]);
    h.controller.applyEdits(foreign.event);
    await flush();
    await h.controller.undo();
    await flush();
    expect(h.cells().get("0:0")).toBe("theirs");
    expect(h.cells().get("1:0")).toBe("theirs2");
    expect(h.cells().get("2:0")).toBe("old");
    expect(h.controller.getSnapshot().notice).toBe("2 cells were kept because Lan changed them.");
  });

  it("an undo that leaves one cell of another person says one cell was kept", async () => {
    const h = harness({ server: new CoeditMockServer([{ key: "s1", rows: 40, cols: 26, cells: [cell(2, 0, "old")] }]) });
    await h.controller.submit([set(0, 0, "mine"), set(1, 0, "mine2")]);
    await flush();
    const foreign = h.server.foreign("s1", "c-lan", [{ op: "set", r: 0, c: 0, input: "theirs" }]);
    h.controller.applyEdits(foreign.event);
    await flush();
    await h.controller.undo();
    await flush();
    expect(h.cells().get("0:0")).toBe("theirs");
    expect(h.cells().get("1:0") ?? "").toBe("");
    expect(h.controller.getSnapshot().notice).toBe("1 cell was kept because Lan changed them.");
  });

  it("a refused or too-old undo leaves the stack with a message and the next undo works", async () => {
    const h = harness();
    await h.controller.submit([set(0, 0, "one")]);
    await flush();
    const firstRev = h.server.rev;
    await h.controller.submit([set(1, 0, "two")]);
    await flush();
    h.answers.push(() => new ApiError(409, "refused", "op_rejected", { details: { index: 0, reason: "changed", by: LAN } }));
    await h.controller.undo();
    await flush();
    expect(h.controller.getSnapshot().notice).toBe("Lan changed this at the same time. Your change was not made.");
    expect(h.controller.getSnapshot().canUndo).toBe(true);
    // The next Ctrl+Z takes the step below it.
    await h.controller.undo();
    await flush();
    expect(h.sends.at(-1)!.body.base_rev).toBe(firstRev);
    expect(h.cells().get("0:0") ?? "").toBe("");
    expect(h.controller.getSnapshot().canUndo).toBe(false);

    const tooOld = harness();
    await tooOld.controller.submit([set(0, 0, "one")]);
    await flush();
    await tooOld.controller.submit([set(1, 0, "two")]);
    await flush();
    tooOld.answers.push(() => new ApiError(409, "old", "version_too_old", { details: { current_rev: tooOld.server.rev } }));
    await tooOld.controller.undo();
    await flush();
    expect(tooOld.controller.getSnapshot().notice).toBe(COEDIT_SENTENCES.versionTooOld);
    expect(tooOld.controller.getSnapshot().canUndo).toBe(true);
    await tooOld.controller.undo();
    await flush();
    expect(tooOld.cells().get("0:0") ?? "").toBe("");
  });

  it("the mock answers version_too_old for an undo based before the log floor", () => {
    const server = new CoeditMockServer();
    server.rev = 11;
    server.logFloor = 12;
    const reply = server.write({
      tab: "s1",
      body: { client: CLIENT, base_rev: 11, undo: true, ops: [set(0, 0, "")] },
      headers: { "X-Egret-Sheet-Write": "w-1" },
    });
    expect(reply.status).toBe(409);
    expect((reply.body as { code?: string }).code).toBe("version_too_old");
  });

  it("redo sends undo: true with the undo write's rev and puts the cells back", async () => {
    const h = harness();
    await h.controller.submit([set(0, 0, "a")]);
    await flush();
    await h.controller.undo();
    await flush();
    const undoRev = h.server.rev;
    await h.controller.redo();
    await flush();
    const redoRequest = h.sends.at(-1)!;
    expect(redoRequest.body.undo).toBe(true);
    expect(redoRequest.body.base_rev).toBe(undoRev);
    expect(h.cells().get("0:0")).toBe("a");
    expect(h.controller.getSnapshot().canRedo).toBe(false);
    expect(h.controller.getSnapshot().canUndo).toBe(true);
  });

  it("resync empties the stack", async () => {
    const h = harness();
    await h.controller.submit([set(0, 0, "a")]);
    await flush();
    await h.controller.undo();
    await flush();
    expect(h.controller.getSnapshot().canUndo).toBe(false);
    expect(h.controller.getSnapshot().canRedo).toBe(true);
    h.controller.applyResync({ reason: "too_old" });
    await flush();
    expect(h.controller.getSnapshot().canUndo).toBe(false);
    expect(h.controller.getSnapshot().canRedo).toBe(false);
    const count = h.sends.length;
    await h.controller.undo();
    await h.controller.redo();
    await flush();
    expect(h.sends.length).toBe(count);
  });

  it("shares the stack through the screen's StepStore, so the next sheet can undo it", async () => {
    const steps = new StepStore();
    const first = harness({ steps });
    await first.controller.submit([set(0, 0, "a")]);
    await flush();
    first.controller.dispose();
    const next = harness({ server: first.server, steps });
    expect(next.controller.getSnapshot().canUndo).toBe(true);
    await next.controller.undo();
    await flush();
    expect(next.cells().get("0:0") ?? "").toBe("");
  });

  it("undo while the first request is not answered waits, then sends undo with the answer's rev", async () => {
    const h = harness({ holdSend: true });
    const submitting = h.controller.submit([set(0, 0, "a")]);
    const undoing = h.controller.undo();
    await flush();
    expect(h.sends).toHaveLength(1);
    expect(h.sends[0]!.body.undo).toBeUndefined();
    await h.release();
    await flush();
    expect(h.sends).toHaveLength(2);
    expect(h.sends[1]!.body.undo).toBe(true);
    expect(h.sends[1]!.body.base_rev).toBe(h.server.rev);
    await h.release();
    await submitting;
    await undoing;
    await flush();
    expect(h.cells().get("0:0") ?? "").toBe("");
  });

  it("a deleted sheet with a chart on it is one sheet op, and its undo is the restore op", async () => {
    const h = harness();
    h.answers.push(() => ({
      rev: 11,
      version: 1,
      changed: [],
      styles: [],
      inverse: [{ op: "tab_restore", key: "s2", seq: 11 }] as unknown as CellOp[],
      rows: 0,
      cols: 0,
      reload: true,
    }));
    await h.controller.submit([{ op: "tab_delete", key: "s2" }]);
    await flush();
    expect(h.sends[0]!.body.ops).toEqual([{ op: "tab_delete", key: "s2" }]);
    expect(h.workbookReloads).toBeGreaterThanOrEqual(1);
    h.answers.push(() => ({
      rev: 12,
      version: 1,
      changed: [],
      styles: [],
      inverse: [{ op: "tab_delete", key: "s2" }] as unknown as CellOp[],
      rows: 0,
      cols: 0,
      reload: true,
    }));
    await h.controller.undo();
    await flush();
    const undoRequest = h.sends.at(-1)!;
    expect(undoRequest.body.undo).toBe(true);
    expect(undoRequest.body.base_rev).toBe(11);
    expect(undoRequest.body.ops).toEqual([expect.objectContaining({ op: "tab_restore", key: "s2", seq: 11 })]);
    expect(h.controller.getSnapshot().canRedo).toBe(true);
  });
});
