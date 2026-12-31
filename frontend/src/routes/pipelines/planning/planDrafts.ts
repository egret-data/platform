// Unsaved issue title, description and comment drafts in this browser tab (sessionStorage), keyed by the signed-in
// user and the workspace + issue + field. Signing out clears them here and in every tab; a different person signing
// in in the same tab keeps none of the previous person's drafts. Every access is wrapped: a full or forbidden storage
// never breaks the page.
const PREFIX = "egret-plan-draft:";

export type PlanDraftField = "title" | "description" | "comment";

export interface PlanDraft {
  text: string;
  version: number | null;
}

export function planDraftKey(userId: string, ws: string, n: number, field: PlanDraftField): string {
  return `${PREFIX}${encodeURIComponent(userId)}:${ws}:${n}:${field}`;
}

function storage(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

function remove(key: string): void {
  try {
    storage()?.removeItem(key);
  } catch {
    /* ignore */
  }
}

export function readPlanDraft(key: string): PlanDraft | null {
  try {
    const raw = storage()?.getItem(key) ?? null;
    if (raw === null) return null;
    try {
      const parsed = JSON.parse(raw) as { text?: unknown; version?: unknown } | null;
      if (parsed && typeof parsed === "object" && typeof parsed.text === "string") {
        return { text: parsed.text, version: typeof parsed.version === "number" ? parsed.version : null };
      }
    } catch {
      /* a plain-text draft (comments, or a draft from before versions were kept) */
    }
    return { text: raw, version: null };
  } catch {
    return null;
  }
}

export function writePlanDraft(key: string, value: string, saved: string, version: number | null = null): void {
  try {
    if (value === saved) remove(key);
    else if (version === null) storage()?.setItem(key, value);
    else storage()?.setItem(key, JSON.stringify({ text: value, version }));
  } catch {
    /* storage refused (private mode, quota): the draft still stays in memory */
  }
}

/** Where the names of the people mentioned in a kept draft go; it goes away with the draft. */
export const planDraftNamesKey = (key: string) => `${key}:names`;

export function clearPlanDraft(key: string): void {
  remove(key);
  remove(planDraftNamesKey(key));
}

export function clearAllPlanDrafts(): void {
  try {
    const s = storage();
    if (s === null) return;
    for (let i = s.length - 1; i >= 0; i--) {
      const key = s.key(i);
      if (key?.startsWith(PREFIX) === true) s.removeItem(key);
    }
  } catch {
    /* ignore */
  }
}

/** Drops every plan draft that belongs to anyone other than `userId`. */
export function clearPlanDraftsExcept(userId: string): void {
  const keep = `${PREFIX}${encodeURIComponent(userId)}:`;
  try {
    const s = storage();
    if (s === null) return;
    for (let i = s.length - 1; i >= 0; i--) {
      const key = s.key(i);
      if (key?.startsWith(PREFIX) === true && !key.startsWith(keep)) s.removeItem(key);
    }
  } catch {
    /* ignore */
  }
}
