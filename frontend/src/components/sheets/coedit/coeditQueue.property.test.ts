import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ApplyOpsRequest, EditsEvent } from "@/api/generated/model";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import type { ApplyOpsResponse, CellOp, SheetSnapshot } from "../grid/sheet/types";
import { CoeditController } from "./coeditQueue";
import { CoeditMockServer, type MockCell } from "./__tests__/coeditServer";

// The property: after each drain every cell on screen is the server's cell AT THE SAME PLACE, and what was typed is on the
// server in the row and column it was typed in (rows carry a tag in column A, columns in row 1), unless somebody else
// removed it, or the server refused it and the tab kept a copy.
//
// Assumption: a read is delivered only after the events up to its snapshot (a `cells/read` carries no rev).

const ROWS = 60;
const COLS = 12;
const WINDOW = 20;
const SEEDS = 150;
const STEPS = 90;
const PHASES = 3;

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

const cell = (r: number, c: number, input: string): MockCell => ({ r, c, i: input, v: { t: "s", v: input }, f: null, s: 0 });

interface Typed {
  marker: string;
  row: string;
  col: string;
  /** Set once the server applied it (or said what became of it). */
  applied: number;
  refused: boolean;
}

type Task =
  | { kind: "apply"; run: () => void }
  | { kind: "answer"; run: () => void }
  | { kind: "read"; rev: number; run: () => void };

class World {
  readonly server: CoeditMockServer;
  readonly source: SheetCellSource;
  readonly controller: CoeditController;
  readonly rng: () => number;
  readonly tasks: Task[] = [];
  readonly events: EditsEvent[] = [];
  readonly typed: Typed[] = [];
  readonly log: string[] = [];
  private seq = 0;
  /** No more failures or refusals. */
  private calm = false;
  private readonly broken: string[] = [];
  private delivered: number;
  private opened = 0;
  private top = 0;

  constructor(seed: number) {
    this.rng = mulberry(seed);
    const cells: MockCell[] = [];
    for (let r = 1; r < ROWS; r++) cells.push(cell(r, 0, `R${r}`));
    for (let c = 1; c < COLS; c++) cells.push(cell(0, c, `C${c}`));
    this.server = new CoeditMockServer([{ key: "s1", rows: ROWS, cols: COLS, cells }]);
    this.server.refreshMinMs = 0;
    this.server.registerClient(CLIENT, { id: "u1", name: "Ada" });
    this.delivered = this.server.rev;
    this.source = new SheetCellSource(this.server.snapshot("s1") as unknown as SheetSnapshot, {
      tab: "s1",
      readCells: request => {
        const rev = this.server.rev;
        const got = this.server.readCells("s1", request).cells;
        return new Promise((resolve, reject) => {
          const fail = !this.calm && this.rng() < 0.12;
          this.tasks.push({ kind: "read", rev, run: () => (fail ? reject(new ApiError(503, "unavailable")) : resolve(got as never)) });
        });
      },
    });
    this.show(0, WINDOW);
    this.controller = new CoeditController({
      tab: "s1",
      client: CLIENT,
      session: "sess",
      initialRev: this.server.rev,
      refreshMinMs: 0,
      send: (body, headers) => this.send(body, headers),
      read: async () => {
        await this.source.refreshVisible();
      },
      setOverlay: overlay => this.source.replacePending(overlay),
      applySteps: steps => this.source.applySteps(steps),
      readWindow: () => this.source.visibleRows(),
      invalidate: (rows, covered) => this.source.invalidateRows(rows, covered),
      onReload: async () => {
        this.log.push("reopen");
        this.source.replace(this.server.snapshot("s1") as unknown as SheetSnapshot);
        this.opened = this.server.rev;
        this.delivered = this.server.rev;
        const top = new Map(this.server.cellsOf("s1").filter(c => c.r === 0).map(c => [c.c, c.i ?? ""]));
        this.headers = Array.from({ length: this.server.tab("s1").cols }, (_, c) => top.get(c) ?? "");
        this.show(this.top, WINDOW);
        return this.server.rev;
      },
    });
  }

  /** The grid scrolls; a failed read is asked for again when it next shows the rows. */
  private show(top: number, rows: number): void {
    this.source.ensure(top, rows).catch(() => undefined);
  }

  private send(body: ApplyOpsRequest, headers: Record<string, string>): Promise<ApplyOpsResponse> {
    return new Promise((resolve, reject) => {
      this.tasks.push({
        kind: "apply",
        run: () => {
          const roll = this.calm ? 0.5 : this.rng();
          // The request never arrives, or its answer is lost after the server applied it.
          if (roll < 0.1) {
            this.tasks.push({ kind: "answer", run: () => reject(new Error("the request did not get through")) });
            return;
          }
          const before = this.server.events.length;
          const refuse = roll > 0.93;
          if (refuse) {
            this.server.nextError = () => ({ status: 409, body: { error: "refused", code: "op_rejected", details: { index: 0, reason: "changed" } } });
          }
          const reply = this.server.write({ tab: "s1", body: body as unknown as { ops: Record<string, unknown>[] }, headers });
          this.server.nextError = null;
          const texts = JSON.stringify(body.ops);
          const mine = this.typed.filter(t => texts.includes(`"${t.marker}"`));
          // A request outside the contract's limits is this side's fault, whatever it does next.
          if (reply.status === 400 || reply.status === 413) this.broken.push(JSON.stringify(reply.body));
          if (reply.status !== 200) {
            const error = reply.body as { error: string; code: string };
            if (error.code === "op_rejected") for (const t of mine) t.refused = true;
            this.log.push(`refused ${error.code} base=${body.base_rev} floor=${this.server.logFloor} ${texts}`);
            this.tasks.push({ kind: "answer", run: () => reject(new ApiError(reply.status, error.error, error.code, reply.body)) });
            return;
          }
          if (this.server.events.length > before) {
            for (const t of mine) t.applied += 1;
            this.events.push(this.server.events[before]!);
            this.log.push(`applied rev=${this.server.rev} base=${body.base_rev} ${texts}`);
          }
          const lost = roll < 0.18;
          this.tasks.push({ kind: "answer", run: () => (lost ? reject(new ApiError(503, "unavailable")) : resolve(reply.body as ApplyOpsResponse)) });
        },
      });
    });
  }

  private pick(n: number): number {
    return Math.floor(this.rng() * n);
  }

  /** A cell of the rows on screen whose row and column both show their tag. */
  private place(): { r: number; c: number; row: string; col: string } | null {
    const seen = this.source.visibleRows();
    if (seen === null) return null;
    for (let tries = 0; tries < 30; tries++) {
      const r = seen.from + this.pick(seen.to - seen.from + 1);
      const c = 1 + this.pick(COLS - 1);
      const row = this.source.input(r, 0);
      const col = this.headers[c] ?? "";
      if (r > 0 && row.startsWith("R") && col.startsWith("C")) return { r, c, row, col };
    }
    return null;
  }

  /** Row 1 is not always among the rows on screen: the person knows their columns, as the screen's layout has them. */
  private headers: string[] = ["", ...Array.from({ length: COLS - 1 }, (_, i) => `C${i + 1}`)];

  private marker(row: string, col: string): string {
    const marker = `m${++this.seq}`;
    this.typed.push({ marker, row, col, applied: 0, refused: false });
    return marker;
  }

  private type(): void {
    const at = this.place();
    if (at === null) return;
    const kind = this.calm ? 7 : this.pick(8);
    let ops: CellOp[];
    if (kind === 0) {
      const second = this.source.input(at.r, 0);
      ops = [{ op: "set_range", r: at.r, c: at.c, inputs: [[this.marker(second, at.col)]] }];
    } else if (kind === 1) ops = [{ op: "set_all", range: { r0: at.r, c0: at.c, r1: at.r, c1: at.c }, input: this.marker(at.row, at.col) }];
    else if (kind === 2) ops = [{ op: "clear", range: { r0: at.r, c0: at.c, r1: at.r, c1: at.c }, what: "values" } as unknown as CellOp];
    else ops = [{ op: "set", r: at.r, c: at.c, input: this.marker(at.row, at.col) }];
    this.log.push(`type ${JSON.stringify(ops)} at ${at.row}/${at.col}`);
    void this.controller.submit(ops);
  }

  /** A paste of more cells than one request may hold ops. */
  private paste(): void {
    const at = this.place();
    if (at === null) return;
    const inputs = Array.from({ length: 600 }, () => [""]);
    inputs[0] = [this.marker(at.row, at.col)];
    this.log.push(`paste 600 at ${at.row}/${at.col}`);
    void this.controller.submit([{ op: "set_range", r: at.r, c: at.c, inputs }]);
  }

  private lineOp(): CellOp {
    const rows = this.rng() < 0.7;
    const size = rows ? this.server.tab("s1").rows : this.server.tab("s1").cols;
    const at = 1 + this.pick(Math.min(size - 1, 24));
    const insert = this.rng() < 0.65 || size < 8;
    const op = rows ? (insert ? "insert_rows" : "delete_rows") : insert ? "insert_cols" : "delete_cols";
    return { op, at, count: 1 + this.pick(2) } as CellOp;
  }

  private mine(): void {
    const op = this.lineOp();
    this.log.push(`mine ${JSON.stringify(op)}`);
    void this.controller.submit([op]);
  }

  private others(): void {
    let op: CellOp;
    const roll = this.rng();
    if (roll < 0.45) op = this.lineOp();
    else {
      const r = 1 + this.pick(30);
      const c = 1 + this.pick(COLS - 1);
      if (roll < 0.75) op = { op: "set", r, c, input: `f${++this.seq}` };
      else if (roll < 0.85) op = { op: "clear", range: { r0: r, c0: c, r1: r + 1, c1: c }, what: "values" } as unknown as CellOp;
      else op = { op: "set_range", r, c, inputs: [[`f${++this.seq}`], [`f${++this.seq}`]] };
    }
    this.server.foreign("s1", "c-lan", [op as unknown as Record<string, unknown>]);
    this.events.push(this.server.events[this.server.events.length - 1]!);
    this.log.push(`others rev=${this.server.rev} ${JSON.stringify(op)}`);
  }

  private deliverEvent(): void {
    const event = this.events.shift();
    if (event === undefined) return;
    this.delivered = event.rev;
    if (event.rev > this.opened) {
      for (const step of event.steps) {
        if (step.step !== "lines" || step.axis !== "cols") continue;
        if (step.insert) this.headers.splice(step.at, 0, ...Array<string>(step.count).fill(""));
        else this.headers.splice(step.at, step.count);
      }
    }
    this.controller.applyEdits(event);
  }

  private async runTask(): Promise<boolean> {
    const ready = this.tasks.filter(t => t.kind !== "read" || t.rev <= this.delivered);
    if (ready.length === 0) return false;
    const task = ready[this.pick(ready.length)]!;
    this.tasks.splice(this.tasks.indexOf(task), 1);
    task.run();
    return true;
  }

  private async tick(ms = 0): Promise<void> {
    await vi.advanceTimersByTimeAsync(ms);
  }

  async step(): Promise<void> {
    const roll = this.rng();
    if (roll < 0.22) this.type();
    else if (roll < 0.23) this.paste();
    else if (roll < 0.29) this.mine();
    else if (roll < 0.42) this.others();
    else if (roll < 0.6) this.deliverEvent();
    else if (roll < 0.9) await this.runTask();
    else if (roll < 0.94) {
      this.top = this.pick(3) * 10;
      this.show(this.top, WINDOW);
    } else if (roll < 0.945) {
      // A restore: the head moves and the log before it is gone.
      this.server.rev += 1;
      this.server.logFloor = this.server.rev;
      this.log.push(`restore rev=${this.server.rev}`);
      this.controller.applyResync({ reason: "restored" });
    } else await this.tick(this.pick(3) * 1000);
    await this.tick();
  }

  /** Everything on its way arrives; no reconnect is needed for that. Then the whole sheet is looked at. */
  async drain(): Promise<void> {
    for (let i = 0; i < 2000; i++) {
      if (this.events.length > 0) this.deliverEvent();
      else if (!(await this.runTask())) {
        await this.tick(31_000);
        if (this.tasks.length === 0 && this.events.length === 0) break;
      }
      await this.tick();
    }
    this.top = 0;
    for (let i = 0; i < 20; i++) {
      this.show(0, this.server.tab("s1").rows);
      await this.tick();
      if (this.tasks.length === 0) break;
      while (await this.runTask()) await this.tick();
    }
  }

  /** After all of it the person can still type, and it is saved. */
  async goOn(): Promise<void> {
    this.calm = true;
    if (this.controller.getSnapshot().problem !== null) this.controller.reload();
    await this.drain();
    this.log.push("last words");
    const before = this.typed.length;
    for (let i = 0; i < 50 && this.typed.length === before; i++) this.type();
    await this.drain();
  }

  check(): void {
    const fail = (what: string) => {
      throw new Error(`${what}\n${this.log.join("\n")}`);
    };
    if (this.broken.length > 0) fail(`the server could not take a request: ${this.broken[0]}`);
    const tab = this.server.tab("s1");
    const server = new Map(this.server.cellsOf("s1").map(c => [`${c.r}:${c.c}`, c.i ?? ""]));
    for (let r = 0; r < tab.rows; r++) {
      for (let c = 0; c < tab.cols; c++) {
        const shown = this.source.input(r, c);
        const held = server.get(`${r}:${c}`) ?? "";
        if (shown !== held) fail(`screen ${r}:${c} shows "${shown}", the server holds "${held}"`);
      }
    }
    const last = this.typed[this.typed.length - 1];
    if (this.log.lastIndexOf("last words") >= 0 && last !== undefined && last.applied !== 1) fail(`${last.marker}, typed at the end, was not saved: ${this.controller.getSnapshot().problem?.message}`);
    const snap = this.controller.getSnapshot();
    if (snap.unsent && snap.kept === null) fail(`still unsent: ${snap.problem?.message}`);
    const kept = snap.kept?.copyText ?? "";
    for (const t of this.typed) {
      if (t.applied > 1) fail(`${t.marker} was written ${t.applied} times`);
      if (t.applied === 0 && !kept.includes(t.marker) && !this.dropped(t)) fail(`${t.marker} (${t.row}/${t.col}) was never written and is not kept`);
    }
    for (const c of this.server.cellsOf("s1")) {
      const t = this.typed.find(x => x.marker === c.i);
      if (t === undefined) continue;
      const row = server.get(`${c.r}:0`) ?? "";
      const col = server.get(`0:${c.c}`) ?? "";
      if (row !== t.row || col !== t.col) fail(`${t.marker} was typed at ${t.row}/${t.col} and is at ${row}/${col}`);
    }
  }

  /** Somebody else deleted its row or column before it arrived. */
  private dropped(t: Typed): boolean {
    const tags = new Set(this.server.cellsOf("s1").map(c => c.i));
    return !tags.has(t.row) || !tags.has(t.col);
  }
}

const CLIENT = "0b6f4f3e-7d1a-4c55-9b0e-2a4f6c1d8e90";

describe("co-editing property", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it(`the screen is the server's and typed text is where it was typed (${SEEDS} fixed seeds)`, async () => {
    let writes = 0;
    for (let seed = 1; seed <= SEEDS; seed++) {
      const world = new World(seed * 7919);
      try {
        // Several drains: after each one the screen is compared with the server, place by place.
        for (let phase = 0; phase < PHASES; phase++) {
          for (let step = 0; step < STEPS / PHASES; step++) await world.step();
          await world.drain();
          world.check();
        }
        await world.goOn();
        world.check();
      } catch (error) {
        throw new Error(`seed ${seed}: ${(error as Error).message}`, { cause: error });
      }
      writes += world.typed.filter(t => t.applied === 1).length;
      world.controller.dispose();
    }
    expect(writes).toBeGreaterThan(SEEDS * 5);
  }, 120_000);
});
