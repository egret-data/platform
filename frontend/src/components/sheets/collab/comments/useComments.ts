import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import type { Comment, CommentAnchor, CommentPage, CommentThread, CreateThread } from "@/api/generated/model";
import {
  sheetsCreateCommentThread,
  sheetsDeleteComment,
  sheetsEditComment,
  sheetsListComments,
  sheetsReplyComment,
  sheetsResolveCommentThread,
} from "@/api/generated/sheets/sheets";

/** The comment routes of one workbook (spec §9.1), unwrapped from the generated client's envelope. */
export interface CommentsClient {
  list: (q: { status: "open" | "resolved"; cursor?: string }) => Promise<CommentPage>;
  create: (body: CreateThread) => Promise<CommentThread>;
  reply: (thread: string, body: { body: string; mentions: string[] }) => Promise<Comment>;
  edit: (thread: string, comment: string, body: { body: string; mentions: string[] }) => Promise<Comment>;
  remove: (thread: string, comment: string) => Promise<void>;
  resolve: (thread: string, resolved: boolean) => Promise<CommentThread>;
}

export function createCommentsClient(ws: string, id: string): CommentsClient {
  return {
    list: async q => (await sheetsListComments(ws, id, q)).data as CommentPage,
    create: async body => (await sheetsCreateCommentThread(ws, id, body)).data as CommentThread,
    reply: async (thread, body) => (await sheetsReplyComment(ws, id, thread, body)).data as Comment,
    edit: async (thread, comment, body) => (await sheetsEditComment(ws, id, thread, comment, body)).data as Comment,
    remove: async (thread, comment) => {
      await sheetsDeleteComment(ws, id, thread, comment);
    },
    resolve: async (thread, resolved) => (await sheetsResolveCommentThread(ws, id, thread, { resolved })).data as CommentThread,
  };
}

export const MAX_COMMENT = 4000;

/** The sentence of `place_moved` (spec §9.4): the box lets the next cell picked take the kept text. */
export const PLACE_MOVED_TEXT = "The sheet changed while you were writing. Pick the cell again.";

export type CommentAction = "create" | "reply" | "edit" | "delete" | "resolve";

/** The sentence a failed comment call shows (spec §9.4). The server's own words never reach the screen. */
export function commentErrorText(error: unknown, action: CommentAction): string {
  if (!(error instanceof ApiError)) return "The comment was not sent. Check your connection and try again.";
  switch (error.code) {
    case "place_moved":
      return PLACE_MOVED_TEXT;
    case "comment_gone":
      return "This comment was deleted, or you cannot see its row.";
    case "comment_forbidden":
      return "You cannot comment in this workbook.";
    case "comment_limit": {
      if (action !== "create") return "This thread is full.";
      const limit = (error.body as { limit?: unknown } | undefined)?.limit;
      return `This workbook has reached its limit of ${typeof limit === "number" ? limit : 1000} comment threads.`;
    }
    case "comment_rate":
      return "Too many comments in a short time. Wait a minute.";
    case "mention_no_access":
      return "Someone you mentioned cannot open this workbook.";
    case "row_not_found":
      return "This row was not found.";
    default:
      return "The comment was not saved. Try again.";
  }
}

/** A check before sending: blank or too long never leaves the browser. */
function textProblem(body: string): string | null {
  if (body.trim() === "") return "Write a comment first.";
  if (body.length > MAX_COMMENT) return "A comment can have at most 4,000 characters.";
  return null;
}

export interface UseCommentsOptions {
  /** Null while the workbook is not open: nothing is asked. */
  client: CommentsClient | null;
  /** `EditState.can.comment` of this reader. */
  canComment: boolean;
  /** `EditState.layout_rev`: when it moves, rows or columns moved and the threads' places with them. */
  layoutRev?: number;
  /** The workbook revision on screen: a create sends it, so a moved sheet answers `place_moved` (spec §7.1). */
  rev: () => number;
}

/** The comment threads of one workbook, and the calls that change them. Every call answers null or the sentence to show. */
export interface Comments {
  /** `unavailable`: the server has no comments (501): no comments UI at all, and no error. */
  status: "loading" | "ready" | "unavailable" | "error";
  error: string | null;
  /** The comments UI shows: the server has comments, and this person may write one or there is a thread to read. */
  visible: boolean;
  canComment: boolean;
  /** Open threads, attached and detached, in the server's order. */
  open: CommentThread[];
  openNext: string | null;
  openCount: number;
  /** Resolved threads: null until the Resolved filter asks for them. */
  resolved: CommentThread[] | null;
  resolvedNext: string | null;
  /** The new comment's text, kept here so it outlives an error, a selection change and the pane closing. */
  draft: string;
  setDraft: (text: string) => void;
  loadResolved: () => Promise<void>;
  loadMore: (which: "open" | "resolved") => Promise<void>;
  /** Load again (the stream's `comments` event, a `place_moved`). */
  refresh: () => void;
  create: (anchor: CommentAnchor, body: string) => Promise<string | null>;
  reply: (thread: string, body: string) => Promise<string | null>;
  edit: (thread: string, comment: string, body: string) => Promise<string | null>;
  remove: (thread: string, comment: string) => Promise<string | null>;
  resolve: (thread: string, resolved: boolean) => Promise<string | null>;
}

const isUnavailable = (e: unknown) => e instanceof ApiError && e.status === 501;

/** Thrown for a 200 whose body is not a comment page (an older server, a proxy page): treated like a 501. */
class NotAPage extends Error {}
function asPage(x: unknown): CommentPage {
  const p = x as Partial<CommentPage> | null;
  if (typeof p !== "object" || p === null || !Array.isArray(p.threads)) throw new NotAPage("not a comment page");
  return { threads: p.threads, next: typeof p.next === "string" ? p.next : null, open_count: typeof p.open_count === "number" ? p.open_count : p.threads.length };
}

export function useComments({ client, canComment, layoutRev, rev }: UseCommentsOptions): Comments {
  const [status, setStatus] = useState<Comments["status"]>("loading");
  const [open, setOpen] = useState<CommentThread[]>([]);
  const [openNext, setOpenNext] = useState<string | null>(null);
  const [openCount, setOpenCount] = useState(0);
  const [resolved, setResolved] = useState<CommentThread[] | null>(null);
  const [resolvedNext, setResolvedNext] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [loads, setLoads] = useState(0);
  const revRef = useRef(rev);
  useEffect(() => {
    revRef.current = rev;
  });
  const resolvedAsked = useRef(false);

  const refresh = useCallback(() => setLoads(n => n + 1), []);

  // First load, and again on `refresh()` or a layout move. Only the newest answer counts.
  useEffect(() => {
    if (client === null) return;
    let stale = false;
    void (async () => {
      try {
        const first = asPage(await client.list({ status: "open" }));
        if (stale) return;
        setOpen(first.threads);
        setOpenNext(first.next);
        setOpenCount(first.open_count);
        setStatus("ready");
        if (resolvedAsked.current) {
          const done = asPage(await client.list({ status: "resolved" }));
          if (stale) return;
          setResolved(done.threads);
          setResolvedNext(done.next);
        }
      } catch (e) {
        if (stale) return;
        setStatus(isUnavailable(e) || e instanceof NotAPage ? "unavailable" : "error");
      }
    })();
    return () => {
      stale = true;
    };
  }, [client, loads, layoutRev]);

  const loadResolved = useCallback(async () => {
    if (client === null || resolvedAsked.current) return;
    resolvedAsked.current = true;
    try {
      const done = asPage(await client.list({ status: "resolved" }));
      setResolved(done.threads);
      setResolvedNext(done.next);
    } catch {
      resolvedAsked.current = false;
      setStatus("error");
    }
  }, [client]);

  const loadMore = useCallback(
    async (which: "open" | "resolved") => {
      const cursor = which === "open" ? openNext : resolvedNext;
      if (client === null || cursor === null) return;
      try {
        const more = asPage(await client.list({ status: which, cursor }));
        const known = (list: CommentThread[]) => new Set(list.map(t => t.id));
        if (which === "open") {
          setOpen(list => [...list, ...more.threads.filter(t => !known(list).has(t.id))]);
          setOpenNext(more.next);
        } else {
          setResolved(list => [...(list ?? []), ...more.threads.filter(t => !known(list ?? []).has(t.id))]);
          setResolvedNext(more.next);
        }
      } catch {
        setStatus("error");
      }
    },
    [client, openNext, resolvedNext],
  );

  const openRef = useRef(open);
  useEffect(() => {
    openRef.current = open;
  });

  /** Puts a changed thread where it now belongs: open or resolved, and keeps the open count with it. */
  const place = useCallback((t: CommentThread) => {
    const wasOpen = openRef.current.some(x => x.id === t.id);
    const nowOpen = t.resolved === null;
    if (wasOpen !== nowOpen) setOpenCount(n => Math.max(0, n + (nowOpen ? 1 : -1)));
    const swap = (list: CommentThread[], keep: boolean) => {
      const without = list.filter(x => x.id !== t.id);
      if (!keep) return without;
      return list.some(x => x.id === t.id) ? list.map(x => (x.id === t.id ? t : x)) : [t, ...list];
    };
    setOpen(list => swap(list, nowOpen));
    setResolved(list => (list === null ? list : swap(list, !nowOpen)));
  }, []);

  /** Runs one call: null when done, else the sentence; never throws. */
  const attempt = useCallback(async (action: CommentAction, call: () => Promise<void>): Promise<string | null> => {
    try {
      await call();
      return null;
    } catch (e) {
      if (e instanceof ApiError && (e.code === "place_moved" || e.code === "comment_gone")) refresh();
      return commentErrorText(e, action);
    }
  }, [refresh]);

  const create = useCallback(
    async (anchor: CommentAnchor, body: string) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "create");
      return attempt("create", async () => {
        const t = await client.create({ rev: revRef.current(), anchor, body, mentions: [] });
        setOpen(list => [t, ...list.filter(x => x.id !== t.id)]);
        setOpenCount(n => n + 1);
      });
    },
    [client, attempt],
  );

  const patchThread = useCallback((thread: string, change: (t: CommentThread) => CommentThread) => {
    const apply = (list: CommentThread[]) => list.map(t => (t.id === thread ? change(t) : t));
    setOpen(apply);
    setResolved(list => (list === null ? list : apply(list)));
  }, []);

  const reply = useCallback(
    async (thread: string, body: string) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "reply");
      return attempt("reply", async () => {
        const c = await client.reply(thread, { body, mentions: [] });
        patchThread(thread, t => ({ ...t, comments: [...t.comments, c], last_at: c.created_at }));
      });
    },
    [client, attempt, patchThread],
  );

  const edit = useCallback(
    async (thread: string, comment: string, body: string) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "edit");
      return attempt("edit", async () => {
        const c = await client.edit(thread, comment, { body, mentions: [] });
        patchThread(thread, t => ({ ...t, comments: t.comments.map(x => (x.id === comment ? c : x)) }));
      });
    },
    [client, attempt, patchThread],
  );

  const remove = useCallback(
    async (thread: string, comment: string) => {
      if (client === null) return commentErrorText(null, "delete");
      return attempt("delete", async () => {
        await client.remove(thread, comment);
        // A first comment with replies becomes a tombstone, a thread without comments goes: the server decides, so read again.
        refresh();
      });
    },
    [client, attempt, refresh],
  );

  const resolve = useCallback(
    async (thread: string, done: boolean) => {
      if (client === null) return commentErrorText(null, "resolve");
      return attempt("resolve", async () => {
        const t = await client.resolve(thread, done);
        place(t);
      });
    },
    [client, attempt, place],
  );

  const hasThreads = open.length > 0 || openCount > 0;
  const visible = status !== "unavailable" && status !== "loading" && (canComment || hasThreads);
  const error = status === "error" ? "The comments could not be loaded." : null;

  return useMemo(
    () => ({ status, error, visible, canComment, open, openNext, openCount, resolved, resolvedNext, draft, setDraft, loadResolved, loadMore, refresh, create, reply, edit, remove, resolve }),
    [status, error, visible, canComment, open, openNext, openCount, resolved, resolvedNext, draft, loadResolved, loadMore, refresh, create, reply, edit, remove, resolve],
  );
}
