import { describe, expect, it } from "vitest";
import { canRedoStep, canUndoStep, commit, createHistory, createSteps, popRedoStep, popUndoStep, pushStep, redoFrom, STEP_LIMIT, undo, undoFrom, type Step } from "../doc/docHistory";
import { StepStores, type StepStore } from "../doc/stepStore";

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
    expect(first.step).toMatchObject(doc("b", "c"));
    const second = popUndoStep(first.history)!;
    expect(second.step).toMatchObject(cells(1));
    expect(canRedoStep(second.history)).toBe(true);
    const again = popRedoStep(second.history)!;
    expect(again.step).toMatchObject(cells(1));
    expect(popUndoStep(again.history)!.step).toMatchObject(cells(1));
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
    expect(h.undo[0]).toMatchObject(cells(30));
  });

  it("popUndoStep can store a replacement step on the redo side (the reply's inverse); popRedoStep likewise", () => {
    let h = pushStep(createSteps<string, Op>(), cells(1));
    const replacement: Step<string, Op> = { kind: "cells", undo: [{ n: -1 }], redo: [{ n: 99 }] };
    h = popUndoStep(h, replacement)!.history;
    expect(h.redo[0]).toMatchObject(replacement);
    const back: Step<string, Op> = { kind: "cells", undo: [{ n: -98 }], redo: [{ n: 99 }] };
    h = popRedoStep(h, back)!.history;
    expect(h.undo.at(-1)).toMatchObject(back);
  });

  it("a step keeps the time it was made through undo and redo; Undo takes the newest of two stacks and Redo the first undone last", () => {
    const own = pushStep(createSteps<string, Op>(), cells(1));
    let docs = commit(createHistory("a"), "b");
    const tops = (h: typeof own) => ({ undo: h.undo.at(-1)?.at, redo: h.redo[0]?.at });
    const docTops = () => ({ undo: docs.pastAt.at(-1), redo: docs.futureAt[0] });
    expect(undoFrom(tops(own), docTops())).toBe("doc");
    docs = undo(docs);
    expect(undoFrom(tops(own), docTops())).toBe("own");
    const undone = popUndoStep(own)!.history;
    expect(undoFrom(tops(undone), docTops())).toBeNull();
    // The cells were changed first, so they come back first.
    expect(redoFrom(tops(undone), docTops())).toBe("own");
    const again = popRedoStep(undone)!.history;
    expect(redoFrom(tops(again), docTops())).toBe("doc");
    // Something new in one stack ends what the other could redo.
    expect(redoFrom(tops(pushStep(again, cells(2))), docTops())).toBeNull();
  });
});

describe("StepStores", () => {
  const byAddress = { kind: "cells", undo: [{ op: "set" }], redo: [{ op: "set" }] } as never;
  const byObject = { kind: "cells", undo: [{ op: "object_update" }], redo: [{ op: "object_update" }] } as never;
  const kinds = (s: StepStore) => s.current.undo.map(x => (x.kind === "cells" ? (x.undo[0] as { op: string }).op : "doc"));
  const filled = () => {
    const stores = new StepStores();
    const steps = stores.of("s1");
    for (const step of [byAddress, byObject, doc("a", "b") as never]) steps.current = pushStep(steps.current, step);
    stores.leave("s1", 4);
    return stores;
  };
  it("gives a sheet the same steps each time it is opened, and each sheet its own", () => {
    const stores = filled();
    stores.enter("s1", 4);
    expect(kinds(stores.of("s1"))).toEqual(["set", "object_update", "doc"]);
    expect(kinds(stores.of("s2"))).toEqual([]);
  });
  it("rows or columns moved while the sheet was closed: steps on addresses go, the others stay", () => {
    const stores = filled();
    stores.enter("s1", 5);
    expect(kinds(stores.of("s1"))).toEqual(["object_update", "doc"]);
  });
});
