import { expect, test, type Page } from "@playwright/test";

/**
 * Plan G3 F3: the layer that anchors objects to sheet cells, over the real grid (tests/e2e/harness/object-layer.html, no API).
 * Where the cells are is read from the grid's canvas (they are filled with a colour per object); where the box is, from the DOM.
 * Opt-in: EGRET_E2E_SHEETS_G3_MOCK=1 with Vite on EGRET_E2E_BASE_URL. The 10 s scroll measurement needs EGRET_E2E_SHEETS_G3_PERF=1.
 */
const ENABLED = process.env.EGRET_E2E_SHEETS_G3_MOCK === "1";
const PERF = process.env.EGRET_E2E_SHEETS_G3_PERF === "1";
const BASE = process.env.EGRET_E2E_BASE_URL ?? "http://localhost:5173";

const RGB: Record<string, [number, number, number]> = { red: [255, 0, 0], lime: [0, 255, 0], blue: [0, 0, 255], aqua: [0, 255, 255] };
type Edges = { left: number; top: number; right: number; bottom: number };

/** The edges, in CSS pixels, of what the canvas shows of an object's cells and of what the screen shows of its box; null when not there. */
async function edges(page: Page, id: string): Promise<{ cells: Edges | null; box: Edges | null }> {
  return page.evaluate(
    ([name, rgb]) => {
      const canvas = document.querySelector<HTMLCanvasElement>('[data-name="sheet-tab-grid"] canvas')!;
      const at = canvas.getBoundingClientRect();
      const k = canvas.width / at.width;
      const { data, width, height } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
      let [l, t, r, b] = [Infinity, Infinity, -1, -1];
      for (let y = 0; y < height; y++) {
        for (let x = 0; x < width; x++) {
          const i = (y * width + x) * 4;
          if (data[i] !== rgb[0] || data[i + 1] !== rgb[1] || data[i + 2] !== rgb[2]) continue;
          l = Math.min(l, x);
          r = Math.max(r, x + 1);
          t = Math.min(t, y);
          b = Math.max(b, y + 1);
        }
      }
      const cells = r < 0 ? null : { left: at.left + l / k, top: at.top + t / k, right: at.left + r / k, bottom: at.top + b / k };
      const node = document.querySelector<HTMLElement>(`[data-object-id="${name}"]`);
      if (node === null) return { cells, box: null };
      const own = node.getBoundingClientRect();
      const pane = node.parentElement!.getBoundingClientRect();
      const cut = Number(/inset\(0(?:px)? ([\d.]+)px/.exec(node.style.clipPath)?.[1] ?? 0);
      const box = { left: Math.max(own.left, pane.left), top: Math.max(own.top, pane.top), right: Math.min(own.right - cut, pane.right), bottom: Math.min(own.bottom, pane.bottom) };
      return { cells, box: box.left >= box.right || box.top >= box.bottom ? null : box };
    },
    [id, RGB[id]!] as const,
  );
}

/** The box and its cells agree on every edge to 1 px. A line the grid draws inside a cell's own edge is part of that 1 px. */
async function together(page: Page, id: string, when: string) {
  // The scroll event and the frame that follows it first: before them box and cells agree on the old place.
  await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => r())))));
  await expect
    .poll(
      async () => {
        const { cells, box } = await edges(page, id);
        if (cells === null || box === null) return `cells ${JSON.stringify(cells)} box ${JSON.stringify(box)}`;
        const off = (["left", "top", "right", "bottom"] as const).map((e) => Math.abs(cells[e] - box[e]));
        return Math.max(...off) <= 1.01 ? "together" : `off by ${off.map((n) => n.toFixed(2)).join(" ")}`;
      },
      { message: `${id}: ${when}`, timeout: 5_000 },
    )
    .toBe("together");
}

const scroller = (page: Page) => page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first();
const jump = async (page: Page, to: string) => {
  const box = page.getByRole("textbox", { name: "Name box" });
  await box.fill(to);
  await box.press("Enter");
};
async function openAt(page: Page, query = "") {
  await page.goto(`${BASE}/tests/e2e/harness/object-layer.html${query}`);
  await expect(page.locator('[data-name="sheet-tab-grid"] canvas').first()).toBeVisible({ timeout: 30_000 });
}

test.describe("Sheets G3 object layer (harness, no API)", () => {
  test.skip(!ENABLED, "opt-in: EGRET_E2E_SHEETS_G3_MOCK=1");

  // Browser zoom is a device pixel ratio and a view measured in larger or smaller CSS pixels: 1280 x 800 on the screen at 100 %.
  for (const zoom of [1, 1.25, 0.67]) {
    test.describe(`at ${Math.round(zoom * 100)} % zoom`, () => {
      test.use({ deviceScaleFactor: zoom, viewport: { width: Math.round(1280 / zoom), height: Math.round(800 / zoom) } });

      test("the box stays on its cells after the wheel, a drag of the scroll bar, a jump and a row resize", async ({ page }) => {
        await openAt(page);
        await together(page, "red", "at rest");
        const area = (await scroller(page).boundingBox())!;
        await page.mouse.move(area.x + 700, area.y + 500);
        await page.mouse.wheel(37, 53);
        await expect.poll(() => scroller(page).evaluate((e) => [e.scrollLeft > 0, e.scrollTop > 0].join())).toBe("true,true");
        await together(page, "red", "after the wheel");
        // over the box itself: the sheet scrolls all the same
        const red = (await page.getByTestId("box-red").boundingBox())!;
        await page.mouse.move(red.x + 30, red.y + 60);
        const before = await scroller(page).evaluate((e) => e.scrollTop);
        await page.mouse.wheel(0, 24);
        await expect.poll(() => scroller(page).evaluate((e) => e.scrollTop)).toBeGreaterThan(before);
        await together(page, "red", "after the wheel over the box");
        // what dragging the scroll bar does: many positions in a row, some of them fractions of a pixel
        await scroller(page).evaluate(async (e) => {
          for (let i = 0; i <= 40; i++) {
            e.scrollTop = 260 + i * 17.3;
            e.scrollLeft = i * 3.7;
            await new Promise((r) => requestAnimationFrame(r));
          }
        });
        await together(page, "lime", "after a drag of the scroll bar");
        await jump(page, "D99975");
        await expect.poll(() => scroller(page).evaluate((e) => e.scrollTop)).toBeGreaterThan(2_000_000);
        await together(page, "blue", "after a jump to the end");
        await jump(page, "A1");
        await scroller(page).evaluate((e) => e.scrollTo(0, 0));
        await together(page, "red", "after the jump back");
        await page.evaluate(() => (window as unknown as { resizeRow: (r: number, px: number) => void }).resizeRow(2, 77));
        await together(page, "red", "after a row above it was resized");
      });

      test("the box goes under the row numbers, the header and the frozen columns", async ({ page }) => {
        await openAt(page, "?frozen=2");
        await together(page, "red", "at rest");
        await scroller(page).evaluate((e) => e.scrollTo(290, 130));
        await together(page, "red", "half under the frozen columns and the header");
        const { box } = await edges(page, "red");
        const area = (await page.locator('[data-name="sheet-tab-grid"]').boundingBox())!;
        // 46 px of row numbers, then the two frozen columns (70 + 120); 24 px of header
        expect(Math.abs(box!.left - (area.x + 46 + 190))).toBeLessThanOrEqual(1);
        expect(Math.abs(box!.top - (area.y + 24))).toBeLessThanOrEqual(1);
        const on = (x: number, y: number) => page.evaluate(([px, py]) => document.elementFromPoint(px!, py!)?.closest("[data-object-id]")?.getAttribute("data-object-id") ?? null, [x, y]);
        expect(await on(box!.left + 5, box!.top + 5)).toBe("red");
        expect(await on(box!.left - 5, box!.top + 5), "frozen column").toBeNull();
        expect(await on(area.x + 20, box!.top + 5), "row number").toBeNull();
        expect(await on(box!.left + 5, box!.top - 5), "header").toBeNull();
      });
    });
  }

  test("an object half in the frozen columns stays put and covers no cell but its own", async ({ page }) => {
    await openAt(page, "?frozen=2");
    await together(page, "aqua", "at rest");
    const left = (await edges(page, "aqua")).box!.left;
    for (const x of [60, 200, 900]) {
      await scroller(page).evaluate((e, to) => e.scrollTo(to, 0), x);
      await together(page, "aqua", `scrolled right by ${x}`);
      expect((await edges(page, "aqua")).box!.left).toBe(left);
    }
  });

  test("a press selects the box, a press on the grid ends it", async ({ page }) => {
    await openAt(page);
    await page.getByTestId("box-red").click();
    await expect(page.getByTestId("box-red")).toHaveAttribute("data-selected", "true");
    const area = (await scroller(page).boundingBox())!;
    await page.mouse.click(area.x + 80, area.y + 40);
    await expect(page.getByTestId("box-red")).toHaveAttribute("data-selected", "false");
  });

  for (const layer of [1, 0]) {
    test(`10 s of scrolling with ${layer === 1 ? "3 boxes" : "no layer (baseline)"}: long tasks`, async ({ page }) => {
      test.skip(!PERF, "opt-in: EGRET_E2E_SHEETS_G3_PERF=1");
      test.setTimeout(60_000);
      // two frozen columns bring a third box near the top, so three are mounted
      await openAt(page, `?layer=${layer}&frozen=2`);
      if (layer === 1) await expect(page.locator("[data-object-id]")).toHaveCount(3);
      await page.waitForTimeout(1_000);
      const seen = await scroller(page).evaluate(async (e) => {
        const long: number[] = [];
        const watch = new PerformanceObserver((list) => list.getEntries().forEach((x) => long.push(Math.round(x.duration))));
        watch.observe({ entryTypes: ["longtask"] });
        let frames = 0;
        const t0 = performance.now();
        while (performance.now() - t0 < 10_000) {
          const t = (performance.now() - t0) / 1000;
          e.scrollTo(150 + 150 * Math.sin(t), 700 + 700 * Math.sin(t * 1.7));
          await new Promise((r) => requestAnimationFrame(r));
          frames++;
        }
        watch.disconnect();
        return { frames, long };
      });
      console.log(`[layer] ${layer === 1 ? "3 boxes" : "baseline"}: ${seen.frames} frames in 10 s, ${seen.long.length} tasks over 50 ms${seen.long.length > 0 ? ` (longest ${Math.max(...seen.long)} ms)` : ""}`);
    });
  }
});
