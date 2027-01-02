import { act, getConfig } from "@testing-library/react";

/**
 * Lets timers, fetches and effects run for `ms`, then applies what they changed.
 *
 * Do not write `act(async () => await new Promise(r => setTimeout(r, ms)))`. A test that runs out of time keeps running, so its
 * `act` is still open when the next test opens one. React cannot survive two that overlap: it queues every later update and
 * renders nothing more, and every later test of the file fails. Here the wait is outside `act` (as in `waitFor`), and only the
 * synchronous flush is inside.
 */
export async function settle(ms: number): Promise<void> {
  await getConfig().asyncWrapper(() => new Promise(resolve => setTimeout(resolve, ms)));
  act(() => {});
}
