import { ApiError } from "@/api/client";
import type { CommentAnchor, CommentPage, MentionCandidatesRequest, RowKey } from "@/api/generated/model";
import { sheetsGetRowKey, sheetsListRowComments, sheetsListRowMentionCandidates, sheetsPutRowKey } from "@/api/generated/sheets/sheets";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import { asCandidates, createCommentsClient, type CommentsClient } from "./useComments";

export interface RowTable {
  ws: string;
  workbookId: string;
  /** The data tab's key or the object's id. */
  object: string;
  /** The open table's session; null when it opened without one. */
  session: () => string | null;
}

const isExpired = (e: unknown) => e instanceof ApiError && e.status === 410 && e.code === "session_expired";

/**
 * Runs a call with the table's session. The session only gives the rows' places in the sort order, so an expired one is not worth
 * opening the table again: the call goes once more without it, and the rows are found by their keys.
 */
export async function withSession<T>(table: RowTable, call: (session: string) => Promise<T>): Promise<T> {
  const session = table.session() ?? "";
  try {
    return await call(session);
  } catch (e) {
    if (session === "" || !isExpired(e)) throw e;
    return call("");
  }
}

const NOTHING: CommentPage = { threads: [], next: null, open_count: 0 };

/**
 * The comment calls for the rows of one connected table, in the shape `useComments` takes. `comments/rows` answers open and resolved
 * threads together, so both lists are read from the same pages: the engine is asked once.
 */
export function createRowCommentsClient(table: RowTable): CommentsClient {
  const base = createCommentsClient(table.ws, table.workbookId);
  const pages = new Map<string, Promise<CommentPage>>();
  const read = (cursor: string | undefined) =>
    withSession(table, async session => (await sheetsListRowComments(table.ws, table.workbookId, { object: table.object, session, cursor })).data as CommentPage).catch((e: unknown): CommentPage => {
      if (!(e instanceof ApiError) || e.status === 401 || e.status === 501) throw e;
      if (e.code === "row_key_missing") return NOTHING;
      // Refused, gone or broken: threads read before are not this person's to see any more, and why is not told apart here.
      return { ...NOTHING, unavailable: true };
    });
  const change = <A extends unknown[], R>(call: (...args: A) => Promise<R>) => {
    return (...args: A) => {
      pages.clear();
      return call(...args);
    };
  };
  return {
    list: async ({ status, cursor }) => {
      const at = cursor ?? "";
      if (status === "open" && cursor === undefined) pages.clear();
      const asked = pages.get(at) ?? read(cursor);
      pages.set(at, asked);
      asked.catch(() => pages.delete(at));
      const page = await asked;
      // Not a page at all (an older server): `useComments` judges it.
      if (!Array.isArray((page as Partial<CommentPage> | null)?.threads)) return page;
      return { ...page, threads: page.threads.filter(t => (t.resolved === null) === (status === "open")) };
    },
    create: change(base.create),
    reply: change(base.reply),
    edit: change(base.edit),
    remove: change(base.remove),
    resolve: change(base.resolve),
  };
}

export const readRowKey = async (table: RowTable): Promise<string[]> => {
  const columns = ((await sheetsGetRowKey(table.ws, table.workbookId, table.object)).data as Partial<RowKey> | null)?.columns;
  if (!Array.isArray(columns)) throw new ApiError(501, "not a row key");
  return columns;
};

export const writeRowKey = async (table: RowTable, columns: string[]): Promise<string[]> => ((await sheetsPutRowKey(table.ws, table.workbookId, table.object, { columns })).data as RowKey).columns;

/** Waited for a pause in typing before the server is asked. */
export const TYPING_PAUSE_MS = 350;
/** The server takes 30 questions a minute from one person; past that, this long until the next try. */
export const TOO_MANY_WAIT_MS = 10_000;

function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const stop = () => {
      clearTimeout(timer);
      reject(new DOMException("The operation was aborted.", "AbortError"));
    };
    if (signal.aborted) {
      reject(new DOMException("The operation was aborted.", "AbortError"));
      return;
    }
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", stop);
      resolve();
    }, ms);
    signal.addEventListener("abort", stop, { once: true });
  });
}

export type AskPeople = (body: MentionCandidatesRequest, signal: AbortSignal) => Promise<unknown>;

/**
 * Who can be mentioned on a row (spec §7.4), for every box of one table: the limit is the person's, not the box's. A question waits
 * for a pause in typing, a known answer is not asked again, and "too many" (429) only makes the next question wait: nobody is told.
 */
export class RowPeople {
  private quietUntil = 0;
  private readonly known = new Map<string, unknown>();

  constructor(
    private readonly table: RowTable,
    private readonly ask: AskPeople = async (body, signal) => (await sheetsListRowMentionCandidates(table.ws, table.workbookId, body, { signal })).data,
  ) {}

  forAnchor(anchor: (session: string) => Extract<CommentAnchor, { kind: "table_row" }>): FindPeople {
    return this.finder(JSON.stringify(anchor("")), session => ({ anchor: anchor(session) }));
  }

  forThread(thread: string): FindPeople {
    return this.finder(thread, () => ({ thread }));
  }

  private finder(name: string, about: (session: string) => Omit<MentionCandidatesRequest, "q">): FindPeople {
    const find: FindPeople = async (q, signal) => {
      const at = `${name}\n${q.toLowerCase()}`;
      if (this.known.has(at)) return asCandidates(this.known.get(at));
      await pause(TYPING_PAUSE_MS, signal);
      for (;;) {
        const quiet = this.quietUntil - Date.now();
        if (quiet > 0) await pause(quiet, signal);
        try {
          const answer = await withSession(this.table, session => this.ask({ ...about(session), q }, signal));
          this.known.set(at, answer);
          return asCandidates(answer);
        } catch (e) {
          if (!(e instanceof ApiError)) throw e;
          if (e.status === 501) return null;
          // The row or the thread is not there for this person: nobody to offer.
          if (e.code === "row_not_found" || e.code === "comment_gone") return [];
          if (e.status !== 429) throw e;
          this.quietUntil = Date.now() + TOO_MANY_WAIT_MS;
        }
      }
    };
    find.row = true;
    return find;
  }
}
