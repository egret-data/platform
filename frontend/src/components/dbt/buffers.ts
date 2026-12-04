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

/** Every key this module writes starts with this, so sign-out can drop them all. */
export const DBT_STORAGE_PREFIX = "egret:dbt:";

/**
 * The user id is part of the key: two people sharing a browser profile must
 * never see each other's unsaved text, even if sign-out did not run.
 */
export const bufferKey = (user: string, ws: string, project: string, branch: string, path: string) =>
  `${PREFIX}:${user}:${ws}:${project}:${branch}:${path}`;

/** Buffers older than this are dropped when a Studio opens. */
export const BUFFER_MAX_AGE_MS = 30 * 24 * 60 * 60 * 1000;

function storageKeys(): string[] {
  const keys: string[] = [];
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k) keys.push(k);
    }
  } catch {
    /* none */
  }
  return keys;
}

/** Sign-out and user change: nothing of the previous identity may stay behind. */
export function clearDbtStorage(): void {
  for (const k of storageKeys()) {
    if (k.startsWith(DBT_STORAGE_PREFIX)) clearBuffer(k);
  }
}

/** Drops buffers not touched for `maxAgeMs` (any user: they are dead weight either way). */
export function pruneBuffers(maxAgeMs = BUFFER_MAX_AGE_MS, now = Date.now()): void {
  for (const k of storageKeys()) {
    if (!k.startsWith(`${PREFIX}:`)) continue;
    const b = readBuffer(k);
    if (!b || now - b.at > maxAgeMs) clearBuffer(k);
  }
}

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

/** The paths of this project and branch that hold unsaved text, open or not. */
export function listBufferedPaths(user: string, ws: string, project: string, branch: string): string[] {
  const prefix = `${PREFIX}:${user}:${ws}:${project}:${branch}:`;
  return storageKeys()
    .filter((k) => k.startsWith(prefix))
    .map((k) => k.slice(prefix.length))
    .sort();
}
