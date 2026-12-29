export type RefreshKind = "cells" | "reopen" | "refresh";

export interface RefreshControlOptions {
  /** Makes the read; the control waits for it, so one runs at a time. */
  run: (kind: RefreshKind) => Promise<void>;
  /** The server's `refresh_min_ms` of the moment. */
  minMs: () => number;
  /** 0..1; tests pin it. */
  random?: () => number;
}

const JITTER = 0.2;
const SLOW_FACTOR = 4;

/**
 * Cost control of the live view (spec §6.2): one read at a time, the next at least `refresh_min_ms` (±20%) and at least 4× the
 * duration of the last one after it ended. The first event reads at once; the ones in between collapse into one last read, so
 * the newest state is always shown at the end. A `reopen` asked meanwhile replaces a `cells` read, never the other way.
 */
export function createRefreshControl({ run, minMs, random = Math.random }: RefreshControlOptions): { request: (kind: RefreshKind) => void; dispose: () => void } {
  let want: RefreshKind | null = null;
  let busy = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  const start = async (): Promise<void> => {
    if (disposed || want === null || busy || timer !== null) return;
    const kind = want;
    want = null;
    busy = true;
    const began = Date.now();
    try {
      await run(kind);
    } catch {
      /* a failed read is retried by the next event; the reader keeps what it shows */
    }
    busy = false;
    if (disposed) return;
    const spent = Date.now() - began;
    const jittered = minMs() * (1 + (random() * 2 - 1) * JITTER);
    timer = setTimeout(() => {
      timer = null;
      void start();
    }, Math.max(jittered, SLOW_FACTOR * spent));
  };

  return {
    request(kind) {
      if (disposed) return;
      want = want === "reopen" || kind === "reopen" ? "reopen" : want === "refresh" || kind === "refresh" ? "refresh" : "cells";
      void start();
    },
    dispose() {
      disposed = true;
      want = null;
      if (timer !== null) clearTimeout(timer);
      timer = null;
    },
  };
}
