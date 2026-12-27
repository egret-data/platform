import { createSteps, type Step, type StepHistory, type Tops } from "./docHistory";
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

  get tops(): Tops {
    return { undo: this.#steps.undo.at(-1)?.at, redo: this.#steps.redo[0]?.at };
  }

  readonly subscribe = (notify: () => void): (() => void) => {
    this.#listeners.add(notify);
    return () => this.#listeners.delete(notify);
  };
}

/** Its ops name objects by id, not cells by address: rows and columns that moved do not touch it. */
const byId = (step: Step<unknown, CellOp>) => step.kind === "doc" || [...step.undo, ...step.redo].every(op => op.op.startsWith("object_"));

/** The undo steps of every sheet that was open, for as long as the workbook is: coming back to a sheet finds its own. */
export class StepStores {
  readonly #stores = new Map<string, { steps: StepStore; layout: number | null }>();

  of(sheet: string): StepStore {
    const known = this.#stores.get(sheet);
    if (known !== undefined) return known.steps;
    const steps = new StepStore();
    this.#stores.set(sheet, { steps, layout: null });
    return steps;
  }

  /** The sheet is left; `layout` is the workbook's `layout_rev` now. */
  leave(sheet: string, layout: number): void {
    const known = this.#stores.get(sheet);
    if (known !== undefined) known.layout = layout;
  }

  /** The sheet is open again. Rows or columns that moved while nobody looked leave "B7" naming another cell: steps on cells go. */
  enter(sheet: string, layout: number): void {
    const known = this.#stores.get(sheet);
    if (known === undefined || known.layout === null || known.layout === layout) return;
    const { undo, redo } = known.steps.current;
    known.steps.current = { undo: undo.filter(byId), redo: redo.filter(byId) };
  }
}
