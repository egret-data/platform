/**
 * The editor's tabs as a pure reducer, so the rules (one tab per path, which
 * tab opens next when one closes, what counts as unsaved, what a rename does)
 * can be tested without a DOM.
 */
export interface OpenTab {
  path: string;
  status: "loading" | "ready" | "error";
  /** The text as the server has it. */
  saved: string;
  /** The text in the editor. Differs from `saved` when there are unsaved edits. */
  text: string;
  /** The sha256 the edit is based on, sent as `base_sha256`. Null for a file that does not exist yet. */
  baseSha: string | null;
  /** A `base64` file is shown, never edited (the API sends binary that way). */
  binary: boolean;
  error?: string;
}

export interface OpenFilesState {
  tabs: OpenTab[];
  active: string | null;
}

export const EMPTY_OPEN_FILES: OpenFilesState = { tabs: [], active: null };

export type OpenFilesAction =
  | { type: "open"; path: string }
  | { type: "activate"; path: string }
  | { type: "close"; path: string }
  | { type: "loaded"; path: string; content: string; sha: string; binary: boolean; restored?: { text: string; base: string | null } }
  | { type: "load_failed"; path: string; error: string }
  | { type: "edit"; path: string; text: string }
  | { type: "saved"; path: string; text: string; sha: string }
  /** Drop the unsaved edits and show what the server has. */
  | { type: "discard"; path: string; content: string; sha: string }
  | { type: "renamed"; from: string; to: string }
  | { type: "removed"; path: string };

export const isDirty = (t: OpenTab) => t.status === "ready" && !t.binary && t.text !== t.saved;

export function openFilesReducer(state: OpenFilesState, a: OpenFilesAction): OpenFilesState {
  const patch = (path: string, f: (t: OpenTab) => OpenTab): OpenFilesState => ({
    ...state,
    tabs: state.tabs.map((t) => (t.path === path ? f(t) : t)),
  });
  switch (a.type) {
    case "open": {
      if (state.tabs.some((t) => t.path === a.path)) return { ...state, active: a.path };
      const tab: OpenTab = { path: a.path, status: "loading", saved: "", text: "", baseSha: null, binary: false };
      return { tabs: [...state.tabs, tab], active: a.path };
    }
    case "activate":
      return state.tabs.some((t) => t.path === a.path) ? { ...state, active: a.path } : state;
    case "close": {
      const i = state.tabs.findIndex((t) => t.path === a.path);
      if (i < 0) return state;
      const tabs = state.tabs.filter((t) => t.path !== a.path);
      // Closing the active tab opens its right neighbour, else its left one.
      const active = state.active === a.path ? (tabs[i] ?? tabs[i - 1])?.path ?? null : state.active;
      return { tabs, active };
    }
    case "loaded":
      return patch(a.path, (t) => ({
        ...t,
        status: "ready",
        saved: a.content,
        text: a.restored ? a.restored.text : a.content,
        // Edits restored from storage keep the sha they were made from: if the
        // file moved on since, saving them answers 409 `file_changed`, the
        // conflict dialog's case, instead of silently overwriting.
        baseSha: a.restored ? a.restored.base : a.sha,
        binary: a.binary,
        error: undefined,
      }));
    case "load_failed":
      return patch(a.path, (t) => ({ ...t, status: "error", error: a.error }));
    case "edit":
      return patch(a.path, (t) => (t.status === "ready" && !t.binary ? { ...t, text: a.text } : t));
    case "saved":
      return patch(a.path, (t) => ({ ...t, saved: a.text, baseSha: a.sha, text: t.text === a.text ? a.text : t.text }));
    case "discard":
      return patch(a.path, (t) => ({ ...t, saved: a.content, text: a.content, baseSha: a.sha }));
    case "renamed": {
      const hit = (p: string) => p === a.from || p.startsWith(`${a.from}/`);
      const re = (p: string) => (hit(p) ? a.to + p.slice(a.from.length) : p);
      return { tabs: state.tabs.map((t) => (hit(t.path) ? { ...t, path: re(t.path) } : t)), active: state.active ? re(state.active) : null };
    }
    case "removed": {
      let s = state;
      for (const t of state.tabs) {
        if (t.path === a.path || t.path.startsWith(`${a.path}/`)) s = openFilesReducer(s, { type: "close", path: t.path });
      }
      return s;
    }
  }
}
