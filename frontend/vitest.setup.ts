import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";

// `findBy*` and `waitFor` give up after 1 s by default. A test that waits for a fetch and a
// render passes in ~100 ms idle and misses 1 s on a busy machine ("Unable to find ...
// query-log-status"). They return the moment the condition holds, so a longer ceiling costs a
// passing test nothing; it must stay under the 15 s test timeout.
// Trade-off: a test that is really wrong goes red up to 4 s later than with the default, and when the
// wait is the last step it can report "Test timed out" instead of the failed assertion. Both are
// slower feedback, not lost coverage: the test still fails.
// CI doubles it, with the test timeout (vitest.config.ts).
configure({ asyncUtilTimeout: process.env.CI ? 10_000 : 5_000 });
import { afterEach, beforeEach, vi } from "vitest";

// Unmounting a Radix menu, popover or dialog schedules FocusScope's restore-focus callback with setTimeout(0), and the
// callback builds a CustomEvent. Testing Library's own cleanup does not wait for it, so after a file's last test a busy
// run can tear jsdom down first and the callback throws outside any test ("parameter 1 is not of type 'Event'").
// Unmount here and let that callback run while jsdom is still there. Under fake timers it cannot run and is dropped
// with the clock, so there is nothing to wait for.
// sonner keeps its toasts outside React, so one raised by a test stays in the list for the rest of the file, and the same
// message in a later test can then take the toast's whole 4 s to show. Drop them with the test that raised them.
// `importActual`: a file that mocks sonner keeps its mock.
const { toast: sonner } = await vi.importActual<typeof import("sonner")>("sonner");
afterEach(async () => {
  sonner.dismiss();
  cleanup();
  if (!vi.isFakeTimers()) await new Promise(resolve => setTimeout(resolve, 0));
});

// jsdom lacks ResizeObserver; Radix Switch (via @radix-ui/react-use-size) needs it.
if (typeof globalThis.ResizeObserver === "undefined") {
  globalThis.ResizeObserver = class ResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}

// jsdom lacks matchMedia; ThemeProvider (system theme) and Header read it, so any
// test that renders those — or the whole App — needs it. Defaults to "no match"
// (light theme, no reduced-motion).
if (typeof window !== "undefined" && !window.matchMedia) {
  window.matchMedia = (query: string) =>
    ({
      matches: false,
      media: query,
      onchange: null,
      addListener() {},
      removeListener() {},
      addEventListener() {},
      removeEventListener() {},
      dispatchEvent() {
        return false;
      },
    }) as MediaQueryList;
}

// jsdom has no <canvas> 2D context (no `canvas` npm package installed) — calling
// getContext("2d") logs a noisy "Not implemented" error to the console on every call before
// falling through to `null`. sliceLabel.ts's `measureText` already treats a `null` 2D context
// as "no real rasteriser available" and falls back to an average-character-width
// approximation (see that file), so the noisy log serves no purpose in tests — this stubs
// getContext to return `null` directly and silently for "2d", the same way every other jsdom
// gap in this file is patched.
if (typeof HTMLCanvasElement !== "undefined") {
  const originalGetContext = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function (contextId: string, ...args: unknown[]) {
    if (contextId === "2d") return null;
    return originalGetContext.apply(this, [contextId, ...args] as never);
  } as typeof HTMLCanvasElement.prototype.getContext;
}

// jsdom lacks these; Radix DropdownMenu/Select need them to open via pointer events.
beforeEach(() => {
  // `// @vitest-environment node` files (the eslint-rules tests) have no DOM.
  if (typeof HTMLElement === "undefined") return;
  if (!HTMLElement.prototype.hasPointerCapture) HTMLElement.prototype.hasPointerCapture = () => false;
  if (!HTMLElement.prototype.setPointerCapture) HTMLElement.prototype.setPointerCapture = () => undefined;
  if (!HTMLElement.prototype.releasePointerCapture) HTMLElement.prototype.releasePointerCapture = () => undefined;
  if (!HTMLElement.prototype.scrollIntoView) HTMLElement.prototype.scrollIntoView = () => undefined;
});

// The sheet each person looked at last is kept in this browser per workbook (`components/sheets/doc/viewedTab.ts`). The workbook tests of one
// file share a workbook: without this, one would open on the sheet the one before it left.
beforeEach(() => globalThis.localStorage?.removeItem("egret.sheets.viewed-tabs"));
