import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
  Reflect.deleteProperty(document, "fonts");
  vi.resetModules();
});

// The vendored fork (PATCHES.md): Glide keeps each text's metrics, and how far to shift text to centre it, per font string.
// A subset file of the app's font that loads later changes both under the same string.
it("Glide measures again after every font load, not only the first", async () => {
  const fonts = Object.assign(new EventTarget(), { ready: Promise.resolve() });
  Object.defineProperty(document, "fonts", { configurable: true, value: fonts });
  vi.resetModules();
  const { measureTextCached, getMiddleCenterBias } = await import("@glide-grid");
  let width = 70;
  const ctx = { font: "13px Inter", textBaseline: "middle", save() {}, restore() {}, measureText: () => ({ width, actualBoundingBoxAscent: width / 10, actualBoundingBoxDescent: 0 }) } as unknown as CanvasRenderingContext2D;
  const read = () => [measureTextCached("a", ctx).width, getMiddleCenterBias(ctx, "13px Inter")];
  await fonts.ready;
  await Promise.resolve();
  expect(read()).toEqual([70, 3.5]);
  width = 80;
  expect(read()).toEqual([70, 3.5]);
  for (const [next, expected] of [[80, [80, 4]], [90, [90, 4.5]]] as const) {
    width = next;
    fonts.ready = Promise.resolve();
    fonts.dispatchEvent(new Event("loading"));
    await vi.waitFor(() => expect(read()).toEqual(expected));
  }
});
