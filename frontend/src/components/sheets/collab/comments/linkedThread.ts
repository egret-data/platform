import { useEffect, useState } from "react";
import { ApiError } from "@/api/client";
import type { CommentThread } from "@/api/generated/model";
import { sheetsGetCommentThread } from "@/api/generated/sheets/sheets";

/** Spec §7.4: what a link to a thread shows when the thread is gone or on a row the person cannot see. */
export const THREAD_GONE_TEXT = "This comment is on a row you cannot see or that no longer exists.";

export type LinkedThread =
  /** No `?comment=`, or one the screen ignores (501, an answer that is not a thread, a network or server error). */
  | { status: "none" }
  | { status: "loading" }
  /** Refused or not found: the screen shows only {@link THREAD_GONE_TEXT}, nothing of the workbook. */
  | { status: "gone" }
  | { status: "ok"; thread: CommentThread };

function isThread(x: unknown, id: string): x is CommentThread {
  const t = x as Partial<CommentThread> | null;
  return (
    typeof t === "object" &&
    t !== null &&
    t.id === id &&
    typeof t.anchor === "object" &&
    t.anchor !== null &&
    typeof t.anchor.tab === "string" &&
    Array.isArray(t.comments) &&
    typeof t.can === "object" &&
    t.can !== null
  );
}

/** The thread a `…/sheets/{id}?comment={thread}` link names (spec §10). */
export function useLinkedThread(ws: string, id: string, thread: string | null): LinkedThread {
  const key = thread === null || thread === "" || ws === "" || id === "" ? null : `${ws}/${id}/${thread}`;
  const [state, setState] = useState<{ key: string | null; value: LinkedThread }>({ key: null, value: { status: "none" } });

  useEffect(() => {
    if (key === null || thread === null) return;
    const controller = new AbortController();
    void (async () => {
      let value: LinkedThread;
      try {
        const body = (await sheetsGetCommentThread(ws, id, thread, { signal: controller.signal })).data;
        value = isThread(body, thread) ? { status: "ok", thread: body } : { status: "none" };
      } catch (e) {
        if (controller.signal.aborted) return;
        // 4xx: not found, not allowed, not a thread id. The answer is the same for each, so it tells nothing about the workbook.
        value = e instanceof ApiError && e.status >= 400 && e.status < 500 ? { status: "gone" } : { status: "none" };
      }
      if (!controller.signal.aborted) setState({ key, value });
    })();
    return () => controller.abort();
  }, [key, ws, id, thread]);

  if (key === null) return { status: "none" };
  return state.key === key ? state.value : { status: "loading" };
}
