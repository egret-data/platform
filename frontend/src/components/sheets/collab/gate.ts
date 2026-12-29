import type { LeaseCode } from "./leaseErrors";
import { settleWrite, writeIdFor } from "./writeId";

/**
 * What a writer (the document save, the cell ops, a version restore, an import) asks of the edit lease before it writes
 * and what it sends with the write. `OPEN_GATE` is "no lease": today's behaviour, used by tests and by a server that has
 * no lease routes yet (501).
 */
export interface LeaseGate {
  /** Gets control when none is held yet. Resolves true when the write may go, false when somebody else has control. */
  ensure: () => Promise<boolean>;
  /** Refused right now, known without a request: someone else holds control, or control was just lost. */
  blocked: () => boolean;
  /** This tab held control and lost it (the server said so); what it typed since is kept, not retried. */
  lost?: () => boolean;
  /** The sentence for a refusal (spec §9.4), or null. */
  refusal: () => string | null;
  /**
   * `X-Egret-Sheet-Lease` (while this tab holds control) and `X-Egret-Sheet-Write` for one logical write. The write id is
   * the same for the same `owner` and `slot` until `settle`, so a retry of the same write carries the same id.
   */
  headers: (owner: object, slot?: number) => Record<string, string>;
  /** The write is over (landed or refused for good): its id is not used again. */
  settle: (owner: object) => void;
  /** A guarded write answered `edit_locked` or `edit_lost`: the lease changed under it. */
  refused: (code: LeaseCode, body: unknown) => void;
}

export const OPEN_GATE: LeaseGate = {
  ensure: () => Promise.resolve(true),
  blocked: () => false,
  refusal: () => null,
  headers: () => ({}),
  settle: () => undefined,
  refused: () => undefined,
};

/** Edited together: no lease is asked for or sent; every write still carries its own write id. */
export const COEDIT_GATE: LeaseGate = {
  ensure: () => Promise.resolve(true),
  blocked: () => false,
  refusal: () => null,
  headers: (owner, slot) => ({ "X-Egret-Sheet-Write": writeIdFor(owner, slot) }),
  settle: owner => settleWrite(owner),
  refused: () => undefined,
};
