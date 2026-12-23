/** Undo and redo over any immutable value; the workbook screen keeps `{ name, doc }` in it. */
export interface History<T> {
  past: T[];
  present: T;
  future: T[];
}

const LIMIT = 100;

export function createHistory<T>(present: T): History<T> {
  return { past: [], present, future: [] };
}

export function canUndo<T>(h: History<T>): boolean {
  return h.past.length > 0;
}

export function canRedo<T>(h: History<T>): boolean {
  return h.future.length > 0;
}

/** Records `next` as the new present; a value equal by identity changes nothing, and a new change ends the redo branch. */
export function commit<T>(h: History<T>, next: T): History<T> {
  if (Object.is(h.present, next)) return h;
  return { past: [...h.past, h.present].slice(-LIMIT), present: next, future: [] };
}

export function undo<T>(h: History<T>): History<T> {
  const previous = h.past[h.past.length - 1];
  if (previous === undefined) return h;
  return { past: h.past.slice(0, -1), present: previous, future: [h.present, ...h.future] };
}

export function redo<T>(h: History<T>): History<T> {
  const next = h.future[0];
  if (next === undefined) return h;
  return { past: [...h.past, h.present], present: next, future: h.future.slice(1) };
}

/** The most steps the mixed stack keeps (spec §9: 100). */
export const STEP_LIMIT = 100;

/**
 * One undo step of a workbook session: a doc change (S1 `History` values before and after) or a batch of cell ops with
 * the ops that undo and redo it. A paste or fill is one `cells` step however many ops it sent.
 */
export type Step<D, O> = { kind: "doc"; before: D; after: D } | { kind: "cells"; undo: O[]; redo: O[] };

export interface StepHistory<D, O> {
  undo: Step<D, O>[];
  redo: Step<D, O>[];
}

export function createSteps<D, O>(): StepHistory<D, O> {
  return { undo: [], redo: [] };
}

export function canUndoStep<D, O>(h: StepHistory<D, O>): boolean {
  return h.undo.length > 0;
}

export function canRedoStep<D, O>(h: StepHistory<D, O>): boolean {
  return h.redo.length > 0;
}

/** Records a step; it ends the redo branch and the oldest step beyond `STEP_LIMIT` goes. */
export function pushStep<D, O>(h: StepHistory<D, O>, step: Step<D, O>): StepHistory<D, O> {
  return { undo: [...h.undo, step].slice(-STEP_LIMIT), redo: [] };
}

/**
 * Takes the newest step off the undo side; it lands on the redo side as itself, or as `replacement` when the server's
 * reply carried the exact redo ops. Null when there is nothing to undo.
 */
export function popUndoStep<D, O>(h: StepHistory<D, O>, replacement?: Step<D, O>): { step: Step<D, O>; history: StepHistory<D, O> } | null {
  const step = h.undo[h.undo.length - 1];
  if (step === undefined) return null;
  return { step, history: { undo: h.undo.slice(0, -1), redo: [replacement ?? step, ...h.redo] } };
}

export function popRedoStep<D, O>(h: StepHistory<D, O>, replacement?: Step<D, O>): { step: Step<D, O>; history: StepHistory<D, O> } | null {
  const step = h.redo[0];
  if (step === undefined) return null;
  return { step, history: { undo: [...h.undo, replacement ?? step].slice(-STEP_LIMIT), redo: h.redo.slice(1) } };
}
