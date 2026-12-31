import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import type { Comment, CommentAnchor, CommentPage, CommentThread, CreateThread, MentionCandidate } from "@/api/generated/model";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import type { MentionDraft } from "@/components/mentions/mentionText";
import {
  sheetsCreateCommentThread,
  sheetsDeleteComment,
  sheetsEditComment,
  sheetsListComments,
  sheetsListMentionCandidates,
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
  /** Who may be mentioned (spec §7.4); the raw answer, checked by the hook. Absent: no mention picker. */
  candidates?: (q: string, signal: AbortSignal) => Promise<unknown>;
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
    candidates: async (q, signal) => (await sheetsListMentionCandidates(ws, id, { q }, { signal })).data,
  };
}

export const MAX_COMMENT = 4000;

/** Characters as the server counts them (Unicode code points, Rust `chars`): an emoji is one, not two UTF-16 units. */
export const charCount = (text: string): number => Array.from(text).length;

/** The sentence of `place_moved` (spec §9.4): the box lets the next cell picked take the kept text. */
export const PLACE_MOVED_TEXT = "The sheet changed while you were writing. Pick the cell again.";

/** A row of a connected table (spec §7.2): the pane opens the row key dialog again on these two, with the text kept. */
export const ROW_KEY_MISSING_TEXT = "This table has no row key yet. Someone who can edit this workbook has to choose one.";
export const ROW_KEY_NOT_UNIQUE_TEXT = "Several rows have this row key, so a comment cannot name one of them. Someone who can edit this workbook has to choose another key.";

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
    case "row_key_missing":
      return ROW_KEY_MISSING_TEXT;
    case "row_key_not_unique":
      return ROW_KEY_NOT_UNIQUE_TEXT;
    default:
      return "The comment was not saved. Try again.";
  }
}

/** A check before sending: blank or too long never leaves the browser. */
function textProblem(body: string): string | null {
  if (body.trim() === "") return "Write a comment first.";
  if (charCount(body) > MAX_COMMENT) return "A comment can have at most 4,000 characters.";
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
  /** Only for rows of a connected table: the rows could not be looked up now. It says nothing of whether there are comments. */
  lookupFailed?: boolean;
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
  /** The same text with its mentions (spec §7.4); `draft` is its text. */
  draftDoc: MentionDraft;
  setDraftDoc: (draft: MentionDraft) => void;
  /** Who may be mentioned; null when this server has no mentions (501, a wrong answer) or the client cannot ask. */
  findPeople: FindPeople | null;
  loadResolved: () => Promise<void>;
  loadMore: (which: "open" | "resolved") => Promise<void>;
  /** Load again (the stream's `comments` event, a `place_moved`). */
  refresh: () => void;
  /** `body` holds mentions as `@[id]`; `mentions` is the set of those ids (spec §7.4). */
  create: (anchor: NewPlace, body: string, mentions?: string[], run?: RunCreate) => Promise<string | null>;
  reply: (thread: string, body: string, mentions?: string[]) => Promise<string | null>;
  edit: (thread: string, comment: string, body: string, mentions?: string[]) => Promise<string | null>;
  remove: (thread: string, comment: string) => Promise<string | null>;
  resolve: (thread: string, resolved: boolean) => Promise<string | null>;
}

/** The place, or how to name it with the session of the moment (a row of a connected table). */
export type NewPlace = CommentAnchor | ((session: string) => CommentAnchor);
/** Runs the create with a session; without it the place names none. */
export type RunCreate = <T>(call: (session: string) => Promise<T>) => Promise<T>;

const isUnavailable = (e: unknown) => e instanceof ApiError && e.status === 501;

/** Thrown for a 200 whose body is not a comment page (an older server, a proxy page): treated like a 501. */
class NotAPage extends Error {}
function asPage(x: unknown): CommentPage {
  const p = x as Partial<CommentPage> | null;
  if (typeof p !== "object" || p === null || !Array.isArray(p.threads)) throw new NotAPage("not a comment page");
  return { threads: p.threads, next: typeof p.next === "string" ? p.next : null, open_count: typeof p.open_count === "number" ? p.open_count : p.threads.length, unavailable: p.unavailable === true };
}

const MAX_PEOPLE = 10;

/** The people of a candidate answer, or null when it is not one. Entries that are not people are dropped. */
export function asCandidates(x: unknown): MentionCandidate[] | null {
  const people = (x as { people?: unknown } | null)?.people;
  if (typeof x !== "object" || x === null || !Array.isArray(people)) return null;
  const out: MentionCandidate[] = [];
  for (const p of people as unknown[]) {
    const c = p as Partial<MentionCandidate> | null;
    if (typeof c !== "object" || c === null || typeof c.id !== "string" || c.id === "" || typeof c.name !== "string") continue;
    out.push({ id: c.id, name: c.name, hint: typeof c.hint === "string" ? c.hint : null });
  }
  return out.slice(0, MAX_PEOPLE);
}

const EMPTY_DRAFT: MentionDraft = { text: "", spans: [] };

export function useComments({ client, canComment, layoutRev, rev }: UseCommentsOptions): Comments {
  const [status, setStatus] = useState<Comments["status"]>("loading");
  const [open, setOpen] = useState<CommentThread[]>([]);
  const [openNext, setOpenNext] = useState<string | null>(null);
  const [openCount, setOpenCount] = useState(0);
  const [lookupFailed, setLookupFailed] = useState(false);
  const [resolved, setResolved] = useState<CommentThread[] | null>(null);
  const [resolvedNext, setResolvedNext] = useState<string | null>(null);
  const [draftDoc, setDraftDoc] = useState<MentionDraft>(EMPTY_DRAFT);
  const draft = draftDoc.text;
  // Plain text from outside (a cleared box): mentions are kept only while their text is unchanged.
  const setDraft = useCallback((text: string) => setDraftDoc(d => (text === "" ? EMPTY_DRAFT : text === d.text ? d : { text, spans: [] })), []);
  const [peopleOff, setPeopleOff] = useState(false);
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
        setLookupFailed(first.unavailable === true);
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

  const candidates = client?.candidates;
  const findPeople = useMemo<FindPeople | null>(() => {
    if (candidates === undefined || peopleOff) return null;
    return async (q, signal) => {
      let raw: unknown;
      try {
        raw = await candidates(q, signal);
      } catch (e) {
        if (!isUnavailable(e)) throw e;
        setPeopleOff(true);
        return null;
      }
      const people = asCandidates(raw);
      if (people === null) setPeopleOff(true);
      return people;
    };
  }, [candidates, peopleOff]);

  const create = useCallback(
    async (anchor: NewPlace, body: string, mentions: string[] = [], run: RunCreate = call => call("")) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "create");
      return attempt("create", async () => {
        const t = await run(session => client.create({ rev: revRef.current(), anchor: typeof anchor === "function" ? anchor(session) : anchor, body, mentions }));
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
    async (thread: string, body: string, mentions: string[] = []) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "reply");
      return attempt("reply", async () => {
        const c = await client.reply(thread, { body, mentions });
        patchThread(thread, t => ({ ...t, comments: [...t.comments, c], last_at: c.created_at }));
      });
    },
    [client, attempt, patchThread],
  );

  const edit = useCallback(
    async (thread: string, comment: string, body: string, mentions: string[] = []) => {
      const problem = textProblem(body);
      if (problem !== null) return problem;
      if (client === null) return commentErrorText(null, "edit");
      return attempt("edit", async () => {
        const c = await client.edit(thread, comment, { body, mentions });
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
    () => ({ status, error, lookupFailed, visible, canComment, open, openNext, openCount, resolved, resolvedNext, draft, setDraft, draftDoc, setDraftDoc, findPeople, loadResolved, loadMore, refresh, create, reply, edit, remove, resolve }),
    [status, error, lookupFailed, visible, canComment, open, openNext, openCount, resolved, resolvedNext, draft, setDraft, draftDoc, findPeople, loadResolved, loadMore, refresh, create, reply, edit, remove, resolve],
  );
}
