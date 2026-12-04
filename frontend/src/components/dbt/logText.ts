/** How many log lines a console keeps; older ones are dropped from the front. */
export const MAX_LOG_LINES = 5000;

// eslint-disable-next-line no-control-regex -- ESC introduces every ANSI sequence
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]|\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g;

/** dbt colours its output; the console shows plain text. */
export function stripAnsi(text: string): string {
  return text.replace(ANSI, "");
}

/** Keeps the newest `max` items. */
export function capTail<T>(items: T[], max = MAX_LOG_LINES): T[] {
  return items.length > max ? items.slice(items.length - max) : items;
}
