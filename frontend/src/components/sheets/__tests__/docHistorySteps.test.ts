import { describe, expect, it } from "vitest";
import { canRedoStep, canUndoStep, createSteps, popRedoStep, popUndoStep, pushStep, STEP_LIMIT, type Step } from "../doc/docHistory";

type Op = { n: number };
const cells = (n: number): Step<string, Op> => ({ kind: "cells", undo: [{ n: -n }], redo: [{ n }] });
const doc = (before: string, after: string): Step<string, Op> => ({ kind: "doc", before, after });

describe("docHistory: one stack for doc changes and cell ops", () => {
  it("starts empty", () => {
    const h = createSteps<string, Op>();
    expect(canUndoStep(h)).toBe(false);
    expect(canRedoStep(h)).toBe(false);
    expect(popUndoStep(h)).toBeNull();
    expect(popRedoStep(h)).toBeNull();
  });

  it("undo walks back through mixed steps in reverse, redo forward again", () => {
    let h = createSteps<string, Op>();
    h = pushStep(h, doc("a", "b"));
    h = pushStep(h, cells(1));
    h = pushStep(h, doc("b", "c"));
    const first = popUndoStep(h)!;
    expect(first.step).toEqual(doc("b", "c"));
    const second = popUndoStep(first.history)!;
    expect(second.step).toEqual(cells(1));
    expect(canRedoStep(second.history)).toBe(true);
    const again = popRedoStep(second.history)!;
    expect(again.step).toEqual(cells(1));
    expect(popUndoStep(again.history)!.step).toEqual(cells(1));
  });

  it("a new step clears the redo branch", () => {
    let h = pushStep(createSteps<string, Op>(), cells(1));
    h = popUndoStep(h)!.history;
    expect(canRedoStep(h)).toBe(true);
    h = pushStep(h, cells(2));
    expect(canRedoStep(h)).toBe(false);
  });

  it("keeps 100 steps", () => {
    expect(STEP_LIMIT).toBe(100);
    let h = createSteps<string, Op>();
    for (let i = 0; i < 130; i++) h = pushStep(h, cells(i));
    expect(h.undo).toHaveLength(100);
    expect(h.undo[0]).toEqual(cells(30));
  });

  it("popUndoStep can store a replacement step on the redo side (the reply's inverse); popRedoStep likewise", () => {
    let h = pushStep(createSteps<string, Op>(), cells(1));
    const replacement: Step<string, Op> = { kind: "cells", undo: [{ n: -1 }], redo: [{ n: 99 }] };
    h = popUndoStep(h, replacement)!.history;
    expect(h.redo[0]).toEqual(replacement);
    const back: Step<string, Op> = { kind: "cells", undo: [{ n: -98 }], redo: [{ n: 99 }] };
    h = popRedoStep(h, back)!.history;
    expect(h.undo.at(-1)).toEqual(back);
  });
});
