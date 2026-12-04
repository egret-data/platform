/**
 * Unsaved editor text, kept in `localStorage` so a reload or a crashed tab does
 * not lose it (spec §3 D7: "unsaved buffers live in browser local storage").
 *
 * FE-DATA-3 says server data is never cached in `localStorage`. This is not a
 * cache of the server's data: it is the user's own text that the server has
 * never seen, plus the sha256 it was edited from. It is dropped when the file
 * is saved or reverted. Every access is wrapped, so the page works without it.
 */
export interface StoredBuffer {
  text: string;
  /** The server sha256 the text was edited from; sent as `base_sha256` on save. */
  base: string | null;
  at: number;
}

const PREFIX = "egret:dbt:buffer";

export const bufferKey = (ws: string, project: string, branch: string, path: string) =>
  `${PREFIX}:${ws}:${project}:${branch}:${path}`;

export function readBuffer(key: string): StoredBuffer | null {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return null;
    const v = JSON.parse(raw) as Partial<StoredBuffer>;
    if (typeof v.text !== "string") return null;
    return { text: v.text, base: typeof v.base === "string" ? v.base : null, at: typeof v.at === "number" ? v.at : 0 };
  } catch {
    return null;
  }
}

export function writeBuffer(key: string, buffer: Omit<StoredBuffer, "at">): void {
  try {
    localStorage.setItem(key, JSON.stringify({ ...buffer, at: Date.now() }));
  } catch {
    /* quota or blocked: the edit is still in memory */
  }
}

export function clearBuffer(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    /* nothing to do */
  }
}

/** The paths of this project and branch that hold unsaved text, for reopening their tabs after a reload. */
export function listBufferedPaths(ws: string, project: string, branch: string): string[] {
  const prefix = `${PREFIX}:${ws}:${project}:${branch}:`;
  const out: string[] = [];
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k?.startsWith(prefix)) out.push(k.slice(prefix.length));
    }
  } catch {
    /* none */
  }
  return out.sort();
}
