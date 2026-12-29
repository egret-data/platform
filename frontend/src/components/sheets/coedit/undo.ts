// Co-editing T14: the shared per-user undo stack of cell steps across the sheet tabs of one screen.
// It holds only my own answered writes, each with the rev it was made at (its undo's `base_rev`).
import {
  canRedoStep,
  canUndoStep,
  createSteps,
  popRedoStep,
  popUndoStep,
  pushStep,
  type Step,
  type StepHistory,
} from "../doc/docHistory";
import { StepStore } from "../doc/stepStore";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";

export type CoeditStep = Extract<Step<unknown, CellOp>, { kind: "cells" }>;
export type HistorySide = "undo" | "redo";

export class CoeditUndo {
  private readonly store: StepStore;

  constructor(store?: StepStore) {
    this.store = store ?? new StepStore();
  }

  private get steps(): StepHistory<unknown, CellOp> {
    return this.store.current;
  }

  private set steps(next: StepHistory<unknown, CellOp>) {
    this.store.current = next;
  }

  canUndo(): boolean {
    return canUndoStep(this.steps);
  }

  canRedo(): boolean {
    return canRedoStep(this.steps);
  }

  undoTop(): number | undefined {
    return this.steps.undo.at(-1)?.at;
  }

  /** One of my answered writes becomes the newest undo step. */
  push(ops: readonly CellOp[], reply: ApplyOpsResponse, tab: string, group?: number): void {
    this.steps = pushStep(this.steps, { kind: "cells", undo: reply.inverse, redo: [...ops], rev: reply.rev, tab, group });
  }

  /** The step the side would take back, or null when there is none (only cell steps are kept). */
  peek(side: HistorySide): CoeditStep | null {
    const step = side === "undo" ? this.steps.undo.at(-1) : this.steps.redo[0];
    return step !== undefined && step.kind === "cells" ? step : null;
  }

  /** An undo or redo landed: its step crosses to the other side with the answer's redo inverse and new rev. */
  cross(side: HistorySide, ops: readonly CellOp[], reply: ApplyOpsResponse, tab: string): void {
    const group = this.peek(side)?.group;
    const replacement: CoeditStep =
      side === "undo"
        ? { kind: "cells", undo: [...ops], redo: reply.inverse, rev: reply.rev, tab, group }
        : { kind: "cells", undo: reply.inverse, redo: [...ops], rev: reply.rev, tab, group };
    const popped = side === "undo" ? popUndoStep(this.steps, replacement) : popRedoStep(this.steps, replacement);
    if (popped !== null) this.steps = popped.history;
  }

  /** A refused step leaves the stack (neither side). */
  drop(side: HistorySide): void {
    const now = this.steps;
    this.steps = side === "undo" ? { ...now, undo: now.undo.slice(0, -1) } : { ...now, redo: now.redo.slice(1) };
  }

  clear(): void {
    this.steps = createSteps();
  }
}
