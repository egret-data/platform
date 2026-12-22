import type { KeymapState } from "./keymap.js";

export type PendingBackspaceTarget = Pick<KeymapState, "row" | "col" | "mode">;

export function matchesPendingBackspaceTarget(
  snapshot: PendingBackspaceTarget,
  current: PendingBackspaceTarget
): boolean {
  return current.row === snapshot.row && current.col === snapshot.col && current.mode === snapshot.mode;
}
