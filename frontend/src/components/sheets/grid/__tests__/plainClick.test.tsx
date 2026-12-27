import { DataEditor, GridCellKind } from "@glide-grid";
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

/** A checkbox of the app's own kind, inside a form, tells React of its change with a plain `click` event: neither a mouse nor a touch one. */
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 400, height: 200 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 400 }, clientHeight: { configurable: true, value: 200 } });
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
});
afterEach(async () => {
  // The grid sets its focus state 5 ms later; let that timer fire while the environment still exists.
  await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

it("a plain click event elsewhere on the page is no touch on the grid, and nothing is thrown", async () => {
  const thrown = vi.fn((event: ErrorEvent) => event.preventDefault());
  window.addEventListener("error", thrown);
  render(
    <>
      <input aria-label="Elsewhere" />
      <DataEditor width={400} height={200} rows={3} columns={[{ title: "A", width: 100 }]} getCellContent={() => ({ kind: GridCellKind.Text, data: "x", displayData: "x", allowOverlay: false })} />
    </>,
  );
  const canvas = await vi.waitFor(() => {
    const found = document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']");
    expect(found).not.toBeNull();
    return found!;
  });
  // The grid listens: it takes a mouse click on its canvas for its own.
  const own = new MouseEvent("click", { bubbles: true, cancelable: true });
  act(() => void canvas.dispatchEvent(own));
  expect(own.defaultPrevented).toBe(true);
  act(() => void document.querySelector("input")!.dispatchEvent(new Event("click", { bubbles: true })));
  window.removeEventListener("error", thrown);
  expect(thrown).not.toHaveBeenCalled();
});
