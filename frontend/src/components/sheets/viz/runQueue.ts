import { ApiError } from "@/api/client";

/** Who needs the answer: the chart being edited, a chart on screen, or one just off screen. */
export type RunPriority = "editor" | "visible" | "near";

/** Said when the server is still busy after every retry (G5 "Sentences"). */
export const BUSY_TEXT = "Too many charts are loading. Try again.";
/** The waits before each retry of a busy server; jitter lengthens each by up to a quarter. */
export const RETRY_DELAYS_MS: readonly number[] = [1000, 2000, 4000];

const RANK: Record<RunPriority, number> = { editor: 0, visible: 1, near: 2 };

/** The server stayed busy (429 `too_many_runs`) through every retry. */
export class RunQueueBusyError extends Error {
  readonly status = 429;
  readonly code = "too_many_runs";
  constructor() {
    super(BUSY_TEXT);
    this.name = "RunQueueBusyError";
  }
}

export interface RunQueue {
  /**
   * Runs `run` once a place is free. The same key asked while it waits (also while it sleeps before a retry) joins
   * the waiting run, and the newest `run` is the one called (a new draft replaces the waiting one). `signal` is the caller's own: when it aborts the caller
   * leaves, and the run is cancelled once nobody waits for it.
   */
  enqueue<T>(key: string, priority: RunPriority, run: (signal: AbortSignal) => Promise<T>, signal?: AbortSignal): Promise<T>;
  /** Moves a waiting run up or down, also one sleeping before a retry; a running one keeps its place. */
  setPriority(key: string, priority: RunPriority): void;
  /** Drops the waiting run (the server is never called) and aborts the running one, freeing its place at once. */
  cancel(key: string): void;
  /** The workbook closed: everything waiting or running is cancelled, and later asks are refused. */
  close(): void;
}

interface Caller { resolve: (v: unknown) => void; reject: (e: unknown) => void; detach: () => void }
interface Job {
  key: string;
  priority: RunPriority;
  seq: number;
  run: (signal: AbortSignal) => Promise<unknown>;
  callers: Set<Caller>;
  controller: AbortController | null;
  done: boolean;
  /** Busy answers retried so far. */
  retries: number;
  /** Set while the job sleeps before a retry, holding no place. */
  timer: ReturnType<typeof setTimeout> | null;
}

const abortError = () => new DOMException("The run was cancelled.", "AbortError");

/** A 429 that says the viewer's run slots are taken (by another tab, say); other 429s are not ours to retry. */
function isBusy(error: unknown): boolean {
  return error instanceof ApiError && error.status === 429 && error.code === "too_many_runs";
}

/**
 * One queue per open workbook (G5 T5): at most `max` viz runs in flight, the editor's first, then charts on screen,
 * then charts near it, first come first served within a priority. A busy server is retried after 1, 2 and 4 s; a
 * run sleeps without its place and returns to its old spot by priority and arrival.
 */
export function createRunQueue({ max = 3, jitter = Math.random }: { max?: number; jitter?: () => number } = {}): RunQueue {
  const waiting: Job[] = [];
  const running = new Set<Job>();
  /** Jobs sleeping before a retry: they hold no place and rejoin `waiting` with their old `seq` when they wake. */
  const sleeping = new Set<Job>();
  let seq = 0;
  let closed = false;

  /** Every job of `key` that is not running. */
  const notRunning = (key: string) => [...waiting, ...sleeping].filter(j => j.key === key);
  /**
   * The job a new ask of `key` joins: any not running, also one sleeping before a retry or back from one. A second
   * job would run beside it while the server says it is busy, and the old draft would run after the new one.
   */
  const waitingFor = (key: string) => notRunning(key).find(j => !j.done);

  function finish(job: Job, outcome: { ok: true; v: unknown } | { ok: false; e: unknown }) {
    if (job.done) return;
    job.done = true;
    running.delete(job);
    sleeping.delete(job);
    if (job.timer !== null) clearTimeout(job.timer);
    job.timer = null;
    for (const c of job.callers) {
      c.detach();
      if (outcome.ok) c.resolve(outcome.v);
      else c.reject(outcome.e);
    }
    job.callers.clear();
    pump();
  }

  function cancelJob(job: Job) {
    if (job.done) return;
    const at = waiting.indexOf(job);
    if (at >= 0) waiting.splice(at, 1);
    job.controller?.abort();
    finish(job, { ok: false, e: abortError() });
  }

  function retryLater(job: Job) {
    const ms = RETRY_DELAYS_MS[job.retries]! * (1 + 0.25 * jitter());
    job.retries += 1;
    running.delete(job);
    sleeping.add(job);
    job.timer = setTimeout(() => {
      job.timer = null;
      sleeping.delete(job);
      if (job.done || closed) return;
      waiting.push(job);
      pump();
    }, ms);
    pump();
  }

  function start(job: Job) {
    running.add(job);
    job.controller ??= new AbortController();
    const { signal } = job.controller;
    let attempt: Promise<unknown>;
    try {
      attempt = Promise.resolve(job.run(signal));
    } catch (e) {
      attempt = Promise.reject(e);
    }
    attempt.then(
      v => finish(job, { ok: true, v }),
      (e: unknown) => {
        if (job.done) return;
        if (signal.aborted) finish(job, { ok: false, e: abortError() });
        else if (!isBusy(e)) finish(job, { ok: false, e });
        else if (job.retries >= RETRY_DELAYS_MS.length) finish(job, { ok: false, e: new RunQueueBusyError() });
        else retryLater(job);
      },
    );
  }

  function pump() {
    while (!closed && running.size < max && waiting.length > 0) {
      let best = 0;
      for (let i = 1; i < waiting.length; i++) {
        const a = waiting[i]!;
        const b = waiting[best]!;
        if (RANK[a.priority] < RANK[b.priority] || (RANK[a.priority] === RANK[b.priority] && a.seq < b.seq)) best = i;
      }
      start(waiting.splice(best, 1)[0]!);
    }
  }

  return {
    enqueue<T>(key: string, priority: RunPriority, run: (signal: AbortSignal) => Promise<T>, signal?: AbortSignal): Promise<T> {
      if (closed || signal?.aborted) return Promise.reject(abortError());
      let job = waitingFor(key);
      if (job !== undefined) {
        job.run = run;
        if (RANK[priority] < RANK[job.priority]) job.priority = priority;
      } else {
        job = { key, priority, seq: seq++, run, callers: new Set(), controller: null, done: false, retries: 0, timer: null };
        waiting.push(job);
      }
      const owner = job;
      const promise = new Promise<T>((resolve, reject) => {
        const onAbort = () => {
          if (!owner.callers.delete(caller)) return;
          reject(abortError());
          if (owner.callers.size === 0) cancelJob(owner);
        };
        const caller: Caller = { resolve: v => resolve(v as T), reject, detach: () => signal?.removeEventListener("abort", onAbort) };
        owner.callers.add(caller);
        signal?.addEventListener("abort", onAbort, { once: true });
      });
      pump();
      return promise;
    },
    setPriority(key, priority) {
      for (const job of notRunning(key)) job.priority = priority;
    },
    cancel(key) {
      for (const job of notRunning(key)) cancelJob(job);
      for (const r of [...running]) if (r.key === key) cancelJob(r);
    },
    close() {
      closed = true;
      for (const job of [...waiting, ...sleeping, ...running]) cancelJob(job);
    },
  };
}
