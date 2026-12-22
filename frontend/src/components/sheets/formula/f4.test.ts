import { describe, expect, it } from "vitest";
import { cycleRefAtCaret } from "./f4";

function press(buffer: string, caret: number, times: number): string {
  let state = { buffer, caret };
  for (let i = 0; i < times; i++) {
    const next = cycleRefAtCaret(state.buffer, state.caret);
    if (next === null) throw new Error("no ref");
    state = next;
  }
  return state.buffer;
}

describe("F4 cycles the reference under the caret", () => {
  it("A1 → $A$1 → A$1 → $A1 → A1", () => {
    expect(press("=A1", 3, 1)).toBe("=$A$1");
    expect(press("=A1", 3, 2)).toBe("=A$1");
    expect(press("=A1", 3, 3)).toBe("=$A1");
    expect(press("=A1", 3, 4)).toBe("=A1");
  });

  it("works with the caret at either end or inside the ref", () => {
    expect(press("=1+A1+2", 3, 1)).toBe("=1+$A$1+2");
    expect(press("=1+A1+2", 4, 1)).toBe("=1+$A$1+2");
    expect(press("=1+A1+2", 5, 1)).toBe("=1+$A$1+2");
  });

  it("cycles both ends of a range together", () => {
    expect(press("=SUM(A1:C9)", 8, 1)).toBe("=SUM($A$1:$C$9)");
    expect(press("=SUM(A1:C9)", 8, 2)).toBe("=SUM(A$1:C$9)");
    expect(press("=SUM(A1:C9)", 8, 3)).toBe("=SUM($A1:$C9)");
    expect(press("=SUM(A1:C9)", 8, 4)).toBe("=SUM(A1:C9)");
  });

  it("keeps the sheet prefix and moves the caret to the end of the ref", () => {
    expect(cycleRefAtCaret("=Inputs!B2", 10)).toEqual({ buffer: "=Inputs!$B$2", caret: 12 });
    expect(cycleRefAtCaret("='Q1 plan'!B2+1", 13)).toEqual({ buffer: "='Q1 plan'!$B$2+1", caret: 15 });
  });

  it("only touches the ref under the caret", () => {
    expect(press("=A1+B2", 3, 1)).toBe("=$A$1+B2");
    expect(press("=A1+B2", 6, 1)).toBe("=A1+$B$2");
  });

  it("returns null when there is nothing to cycle", () => {
    expect(cycleRefAtCaret("=1+2", 2)).toBeNull();
    expect(cycleRefAtCaret("=SUM(Sales[Revenue])", 12)).toBeNull();
    expect(cycleRefAtCaret("A1", 2)).toBeNull();
    expect(cycleRefAtCaret('="A1"', 3)).toBeNull();
  });
});
