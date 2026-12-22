import { act, render, screen } from "@testing-library/react";
import { useEffect, useRef, useState } from "react";
import { describe, expect, it } from "vitest";
import { FocusSink } from "../input/FocusSink.js";
import { createKeymapState, type KeymapState } from "../input/keymap.js";

function Harness() {
  const [state, setState] = useState<KeymapState>(() => createKeymapState({ rows: 10, cols: 5 }));
  const stateRef = useRef<KeymapState>(state);
  useEffect(() => {
    stateRef.current = state;
  }, [state]);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  return (
    <>
      <div ref={containerRef} data-testid="grid-container">
        <div data-testid="grid-canvas" tabIndex={-1}>
          grid
        </div>
        <FocusSink
          state={state}
          stateRef={stateRef}
          onChange={next => {
            stateRef.current = next;
            setState(next);
          }}
          bounds={null}
          textareaRef={textareaRef}
          containerRef={containerRef}
        />
        <input data-testid="grid-input" aria-label="Inline input" />
      </div>
      <div data-testid="outside" tabIndex={0}>
        outside
      </div>
    </>
  );
}

async function settleBlurTimer(): Promise<void> {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 10));
  });
}

describe("FocusSink focus scope (S0 finding 8)", () => {
  it("keeps focus on a focusable element outside the grid container", async () => {
    render(<Harness />);
    const outside = screen.getByTestId("outside");
    act(() => outside.focus());
    await settleBlurTimer();
    expect(document.activeElement).toBe(outside);
  });

  it("does not steal focus back when the sink blurs to outside the grid container", async () => {
    render(<Harness />);
    const sink = screen.getByTestId("focus-sink");
    const outside = screen.getByTestId("outside");
    act(() => sink.focus());
    expect(document.activeElement).toBe(sink);
    act(() => outside.focus());
    await settleBlurTimer();
    expect(document.activeElement).toBe(outside);
  });

  it("refocuses the sink when a non-form element inside the grid container is focused", () => {
    render(<Harness />);
    const canvas = screen.getByTestId("grid-canvas");
    const sink = screen.getByTestId("focus-sink");
    act(() => canvas.focus());
    expect(document.activeElement).toBe(sink);
  });

  it("leaves focus on form controls inside the grid container", async () => {
    render(<Harness />);
    const input = screen.getByTestId("grid-input");
    act(() => input.focus());
    await settleBlurTimer();
    expect(document.activeElement).toBe(input);
  });
});
