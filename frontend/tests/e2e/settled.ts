import type { Page } from "@playwright/test";

/**
 * For a check that something did NOT happen: returns once the page has handled what came before. Two frames are
 * painted (React has committed, `setTimeout(0)` follow-ups have run), then a request of our own makes the round
 * trip, so every request the page sent earlier has reached its route handler or `request` listener.
 * It does not outwait a debounce or a polling timer: drive those with `page.clock`.
 */
export async function settled(page: Page): Promise<void> {
  await page.evaluate(async () => {
    const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done, 0)));
    await frame();
    await frame();
    await fetch("/api/__settled").then((r) => r.arrayBuffer()).catch(() => undefined);
  });
}
