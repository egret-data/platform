import { createSteps, type StepHistory } from "./docHistory";
import type { CellOp } from "../grid/sheet/types";

type Steps = StepHistory<unknown, CellOp>;

/**
 * The undo and redo steps of one sheet. Held outside the grid that makes them, so they outlive it when the sheet changes how it is
 * drawn (cells, or one table over the whole sheet) and an answer that arrives after that still lands in the same stack.
 */
export class StepStore {
  #steps: Steps = createSteps();
  readonly #listeners = new Set<() => void>();

  get current(): Steps {
    return this.#steps;
  }

  set current(next: Steps) {
    this.#steps = next;
    for (const notify of [...this.#listeners]) notify();
  }

  readonly subscribe = (notify: () => void): (() => void) => {
    this.#listeners.add(notify);
    return () => this.#listeners.delete(notify);
  };
}
