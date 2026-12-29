import { describe, expect, it } from "vitest";
import type { ApplyOpsRequest, EditsEvent } from "@/api/generated/model";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import { CoeditController } from "./coeditQueue";
import type { OverlayCell } from "./overlay";
import { CoeditMockServer, type MockCell } from "./__tests__/coeditServer";

const SEED = 0x5eed_7e12;

function mulberry(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const flush = async (rounds = 40) => {
  for (let i = 0; i < rounds; i++) await Promise.resolve();
};

interface PendingRequest {
  body: ApplyOpsRequest;
  headers: Record<string, string>;
  resolve: (reply: ApplyOpsResponse) => void;
  reject: (error: unknown) => void;
  fail?: boolean;
}

type Act =
  | { kind: "local"; marker: string }
  | { kind: "foreign"; r: number; c: number; value: string }
  | { kind: "insert"; at: number; count: number }
  | { kind: "apply"; req: PendingRequest }
  | { kind: "answer"; req: PendingRequest; reply: ApplyOpsResponse; fail: boolean }
  | { kind: "event"; event: EditsEvent }
  | { kind: "read"; run: () => void }
  | { kind: "reconnect" }
  | { kind: "reload" };

interface Trial {
  server: CoeditMockServer;
  controller: CoeditController;
  shown: Map<string, MockCell>;
  overlay: OverlayCell[];
  pool: Act[];
  markers: string[];
  failures: number;
  log: string[];
}

function makeTrial(seed: number): { trial: Trial; rng: () => number } {
  const rng = mulberry(seed);
  const server = new CoeditMockServer([{ key: "s1", rows: 200, cols: 20 }]);
  server.refreshMinMs = 0;
  server.registerClient("c-me", { id: "u1", name: "Ada" });
  server.registerClient("c-lan", { id: "u2", name: "Lan" });
  const shown = new Map<string, MockCell>();
  const overlay: OverlayCell[] = [];
  const pool: Act[] = [];
  const markers: string[] = [];
  let failNext = true;
  const controller = new CoeditController({
    tab: "s1",
    client: "c-me",
    session: "sess",
    initialRev: server.rev,
    refreshMinMs: 0,
    send: (body, headers) =>
      new Promise<ApplyOpsResponse>((resolve, reject) => {
        pool.push({ kind: "apply", req: { body, headers, resolve, reject } });
      }),
    read: () =>
      new Promise<number>(resolve => {
        const snapshot = new Map<string, MockCell>(server.cellsOf("s1").map(cell => [`${cell.r}:${cell.c}`, cell] as const));
        const rev = server.rev;
        pool.push({
          kind: "read",
          run: () => {
            for (const [k, v] of snapshot) shown.set(k, v);
            for (const k of [...shown.keys()]) if (!snapshot.has(k)) shown.delete(k);
            resolve(rev);
          },
        });
      }),
    setOverlay: cells => {
      overlay.length = 0;
      overlay.push(...cells);
    },
  });
  const trial: Trial = { server, controller, shown, overlay, pool, markers, failures: 0, log: [] };
  // Keep the failure flag outside the object so the transport closure can flip it once.
  Object.defineProperty(trial, "takeFail", {
    value: () => {
      if (!failNext) return false;
      failNext = false;
      return true;
    },
  });
  return { trial, rng };
}

function visible(trial: Trial): Map<string, string> {
  const map = new Map<string, string>();
  for (const [k, cell] of trial.shown) map.set(k, cell.i ?? "");
  for (const cell of trial.overlay) map.set(`${cell.r}:${cell.c}`, cell.input);
  return map;
}

function count(trial: Trial, text: string): number {
  let n = 0;
  for (const value of visible(trial).values()) if (value === text) n += 1;
  return n;
}

function freeRow(trial: Trial): number {
  let max = -1;
  for (const key of visible(trial).keys()) {
    const [r, c] = key.split(":").map(Number) as [number, number];
    if (c === 0 && r > max) max = r;
  }
  return max + 1;
}

let markerSeq = 0;
let foreignSeq = 0;

function newLocal(_trial: Trial): Act {
  return { kind: "local", marker: `m${++markerSeq}` };
}

function newForeign(rng: () => number): Act {
  return { kind: "foreign", r: 35 + Math.floor(rng() * 4), c: 10 + Math.floor(rng() * 4), value: `f${++foreignSeq}` };
}

function assertProperty(trial: Trial): void {
  for (const marker of trial.markers) {
    const n = count(trial, marker);
    if (n !== 1)
      throw new Error(
        `marker ${marker} appears ${n} times; visible=${JSON.stringify([...visible(trial).entries()].filter(([, v]) => v.startsWith("m")))} overlay=${JSON.stringify(trial.overlay)}\nlog:\n${trial.log.join("\n")}`,
      );
  }
}

async function runAct(trial: Trial, act: Act): Promise<void> {
  const takeFail = (trial as unknown as { takeFail: () => boolean }).takeFail;
  trial.log.push(
    act.kind === "local"
      ? `local ${act.marker}`
      : act.kind === "foreign"
        ? `foreign set ${act.value} at ${act.r}:${act.c}`
        : act.kind === "insert"
          ? `insert ${act.at}+${act.count}`
          : act.kind === "apply"
            ? `apply ${act.req.body.ops.map(o => (o.op === "set" ? `${o.input}@${o.r}:${o.c}` : o.op)).join(",")} base=${act.req.body.base_rev}`
            : act.kind === "answer"
              ? `answer ${act.fail ? "FAIL" : "ok"} rev=${act.reply.rev}`
              : act.kind === "event"
                ? `event rev=${act.event.rev} steps=${JSON.stringify(act.event.steps)}`
                : act.kind === "read"
                  ? `read`
                  : act.kind,
  );
  switch (act.kind) {
    case "local": {
      const at = freeRow(trial);
      trial.markers.push(act.marker);
      trial.log[trial.log.length - 1] = `local ${act.marker} at ${at}:0`;
      const op: CellOp = { op: "set", r: at, c: 0, input: act.marker };
      void trial.controller.submit([op]);
      break;
    }
    case "foreign": {
      const foreign = trial.server.foreign("s1", "c-lan", [{ op: "set", r: act.r, c: act.c, input: act.value }]);
      trial.pool.push({ kind: "event", event: foreign.event as unknown as EditsEvent });
      break;
    }
    case "insert": {
      const foreign = trial.server.foreign("s1", "c-lan", [{ op: "insert_rows", at: act.at, count: act.count }]);
      trial.pool.push({ kind: "event", event: foreign.event as unknown as EditsEvent });
      break;
    }
    case "apply": {
      const beforeEvents = trial.server.events.length;
      const reply = trial.server.write({ tab: "s1", body: act.req.body as unknown as { ops: Record<string, unknown>[] }, headers: act.req.headers });
      if (reply.status !== 200) throw new Error(`mock write failed: ${JSON.stringify(reply.body)}`);
      const body = reply.body as ApplyOpsResponse;
      const fail = takeFail();
      trial.pool.push({ kind: "answer", req: act.req, reply: body, fail });
      // A retried write answers its first answer and writes nothing: its event was sent once, already.
      if (trial.server.events.length > beforeEvents) {
        const event = trial.server.events[beforeEvents]!;
        trial.pool.push({ kind: "event", event: event as unknown as EditsEvent });
      }
      break;
    }
    case "answer": {
      if (act.fail) {
        trial.failures += 1;
        act.req.reject(new Error("the connection dropped"));
        trial.pool.push({ kind: "reconnect" });
      } else act.req.resolve(act.reply);
      break;
    }
    case "event": {
      trial.controller.applyEdits(act.event);
      break;
    }
    case "read": {
      act.run();
      break;
    }
    case "reconnect": {
      trial.controller.onReconnect();
      break;
    }
    case "reload": {
      trial.controller.onReconnect();
      break;
    }
  }
  await flush();
}

describe("no typed text is ever lost or shown twice", () => {
  it("holds in random orders of answers, events, reads, one failure, a reconnect and a reload (fixed seed)", async () => {
    for (let round = 0; round < 10; round++) {
      markerSeq = 0;
      foreignSeq = 0;
      const { trial, rng } = makeTrial(SEED + round * 7919);
      const pool = () => trial.pool;
      const pickAny = <T,>(list: T[]): T => list[Math.floor(rng() * list.length)]!;
      /** SSE delivers `edits` in rev order; answers, reads and new writes can interleave freely. */
      const pick = (): Act => {
        const list = pool();
        const events = list.filter((a): a is Extract<Act, { kind: "event" }> => a.kind === "event");
        if (events.length > 0 && (events.length === list.length || rng() < 0.5)) {
          return events.reduce((a, b) => (a.event.rev <= b.event.rev ? a : b));
        }
        return pickAny(list);
      };
      // Start with a write, so the one failure and reconnect always happen.
      const first = newLocal(trial);
      pool().push(first);
      for (let step = 0; step < 70; step++) {
        if (rng() < 0.35) pool().push(newLocal(trial));
        if (rng() < 0.25) pool().push(newForeign(rng));
        if (rng() < 0.15) pool().push({ kind: "insert", at: Math.floor(rng() * 3), count: 1 + Math.floor(rng() * 2) });
        if (rng() < 0.15) pool().push({ kind: "reload" });
        if (pool().length === 0) {
          pool().push(newLocal(trial));
        }
        const act = pick();
        pool().splice(pool().indexOf(act), 1);
        await runAct(trial, act);
        assertProperty(trial);
      }
      // Drain everything that still waits: all answers, events, reads and the retry.
      let guard = 0;
      while (pool().length > 0 && guard++ < 5000) {
        const act = pick();
        pool().splice(pool().indexOf(act), 1);
        await runAct(trial, act);
        assertProperty(trial);
      }
      await flush(80);
      expect(trial.failures).toBeGreaterThanOrEqual(1);
      await trial.controller.idle();
      expect(trial.overlay).toEqual([]);
      assertProperty(trial);
      for (const marker of trial.markers) expect(count(trial, marker)).toBe(1);
      trial.controller.dispose();
    }
  });
});
