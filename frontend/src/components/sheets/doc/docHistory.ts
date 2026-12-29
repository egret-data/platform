/** Undo and redo over any immutable value; the workbook screen keeps `{ name, doc }` in it. */
export interface History<T> {
  past: T[];
  present: T;
  future: T[];
  /** When each step of `past` and `future` was made (`stamp`). */
  pastAt: number[];
  futureAt: number[];
}

let made = 0;
/** The next number in the order things are done, over every undo stack of the screen: the newest of them is undone first. */
export const stamp = (): number => (made += 1);

const LIMIT = 100;

export function createHistory<T>(present: T): History<T> {
  return { past: [], present, future: [], pastAt: [], futureAt: [] };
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
  return { past: [...h.past, h.present].slice(-LIMIT), present: next, future: [], pastAt: [...h.pastAt, stamp()].slice(-LIMIT), futureAt: [] };
}

export function undo<T>(h: History<T>): History<T> {
  const previous = h.past[h.past.length - 1];
  if (previous === undefined) return h;
  return { past: h.past.slice(0, -1), present: previous, future: [h.present, ...h.future], pastAt: h.pastAt.slice(0, -1), futureAt: [...h.pastAt.slice(-1), ...h.futureAt] };
}

export function redo<T>(h: History<T>): History<T> {
  const next = h.future[0];
  if (next === undefined) return h;
  return { past: [...h.past, h.present], present: next, future: h.future.slice(1), pastAt: [...h.pastAt, ...h.futureAt.slice(0, 1)], futureAt: h.futureAt.slice(1) };
}

/** The most steps the mixed stack keeps (spec §9: 100). */
export const STEP_LIMIT = 100;

/**
 * One undo step of a workbook session: a doc change (S1 `History` values before and after) or a batch of cell ops with
 * the ops that undo and redo it. A paste or fill is one `cells` step however many ops it sent.
 */
export type Step<D, O> = ({ kind: "doc"; before: D; after: D } | { kind: "cells"; undo: O[]; redo: O[] }) & {
  /** When it was made (`stamp`); given by `pushStep`. */
  at?: number;
  /** Edited together: the rev of the write this step takes back (the `base_rev` of its undo). */
  rev?: number;
  /** Edited together: the sheet tab the step was made on (the path of its undo, when it names none). */
  tab?: string;
  /** Edited together: the steps of one change that was sent as several writes share it, and are undone together. */
  group?: number;
};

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
  return { undo: [...h.undo, { ...step, at: stamp() }].slice(-STEP_LIMIT), redo: [] };
}

/**
 * Takes the newest step off the undo side; it lands on the redo side as itself, or as `replacement` when the server's
 * reply carried the exact redo ops. Null when there is nothing to undo.
 */
export function popUndoStep<D, O>(h: StepHistory<D, O>, replacement?: Step<D, O>): { step: Step<D, O>; history: StepHistory<D, O> } | null {
  const step = h.undo[h.undo.length - 1];
  if (step === undefined) return null;
  return { step, history: { undo: h.undo.slice(0, -1), redo: [{ ...(replacement ?? step), at: step.at }, ...h.redo] } };
}

export function popRedoStep<D, O>(h: StepHistory<D, O>, replacement?: Step<D, O>): { step: Step<D, O>; history: StepHistory<D, O> } | null {
  const step = h.redo[0];
  if (step === undefined) return null;
  return { step, history: { undo: [...h.undo, { ...(replacement ?? step), at: step.at }].slice(-STEP_LIMIT), redo: h.redo.slice(1) } };
}

/** The newest thing that can be undone and the first that can be redone, in two stacks used together. */
export interface Tops {
  undo?: number;
  redo?: number;
}

/** Which of two stacks Undo takes: the one with the newer step. Null when neither has one. */
export function undoFrom(own: Tops, doc: Tops): "own" | "doc" | null {
  if (own.undo === undefined && doc.undo === undefined) return null;
  return (own.undo ?? 0) > (doc.undo ?? 0) ? "own" : "doc";
}

/** Which of two stacks Redo takes: the step that was done first, and none that is older than what was done since. */
export function redoFrom(own: Tops, doc: Tops): "own" | "doc" | null {
  const since = Math.max(own.undo ?? 0, doc.undo ?? 0);
  const [a, b] = [own.redo, doc.redo].map(at => (at !== undefined && at > since ? at : Infinity)) as [number, number];
  if (a === Infinity && b === Infinity) return null;
  return a < b ? "own" : "doc";
}
