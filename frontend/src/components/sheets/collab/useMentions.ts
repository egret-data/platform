import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiError } from "@/api/client";
import type { Mention } from "@/api/generated/model";
import { sheetsListMentions, sheetsMarkMentionsRead } from "@/api/generated/sheets/sheets";

/** The person's own mentions (spec §9.1), unwrapped from the generated client's envelope. Answers are checked by the hook. */
export interface MentionsClient {
  list: (q: { unread?: boolean; cursor?: string }) => Promise<unknown>;
  markRead: (comments: string[]) => Promise<void>;
}

export function createMentionsClient(ws: string): MentionsClient {
  return {
    list: async q => (await sheetsListMentions(ws, q)).data,
    markRead: async comments => {
      await sheetsMarkMentionsRead(ws, { comments });
    },
  };
}

export interface Mentions {
  /** `unavailable`: no mentions on this server (501, or an answer that is not a mention page): nothing is shown. */
  status: "loading" | "ready" | "unavailable" | "error";
  items: Mention[];
  next: string | null;
  unread: number;
  loadMore: () => Promise<void>;
  /** Marks this one mention as read (opening it); the count drops at once. */
  markRead: (mention: Mention) => void;
  refresh: () => void;
}

const isText = (x: unknown): x is string => typeof x === "string" && x !== "";
const isPerson = (x: unknown): x is { id: string; name: string } => typeof x === "object" && x !== null && isText((x as { id?: unknown }).id) && typeof (x as { name?: unknown }).name === "string";

function asMention(x: unknown): Mention | null {
  if (typeof x !== "object" || x === null) return null;
  const m = x as Partial<Record<keyof Mention, unknown>>;
  if (!isText(m.comment) || !isText(m.thread) || !isPerson(m.workbook) || !isPerson(m.author) || !isText(m.at) || typeof m.read !== "boolean") return null;
  return { comment: m.comment, thread: m.thread, workbook: { id: m.workbook.id, name: m.workbook.name }, author: { id: m.author.id, name: m.author.name }, at: m.at, read: m.read };
}

class NotAPage extends Error {}

function asPage(x: unknown): { mentions: Mention[]; next: string | null; unread: number } {
  const p = x as { mentions?: unknown; next?: unknown; unread_count?: unknown } | null;
  if (typeof p !== "object" || p === null || !Array.isArray(p.mentions) || typeof p.unread_count !== "number" || p.unread_count < 0) throw new NotAPage("not a mention page");
  return {
    mentions: p.mentions.map(asMention).filter((m): m is Mention => m !== null),
    next: isText(p.next) ? p.next : null,
    unread: Math.floor(p.unread_count),
  };
}

const isUnavailable = (e: unknown) => e instanceof NotAPage || (e instanceof ApiError && (e.status === 501 || e.status === 404));

/** The Mentions entry of the Sheets page (spec §10): loads with the page and again when the window gets the focus. */
export function useMentions(client: MentionsClient | null): Mentions {
  const [status, setStatus] = useState<Mentions["status"]>("loading");
  const [items, setItems] = useState<Mention[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [unread, setUnread] = useState(0);
  const seq = useRef(0);
  const off = useRef(false);

  const load = useCallback(async () => {
    if (client === null || off.current) return;
    const n = ++seq.current;
    try {
      const page = asPage(await client.list({}));
      if (n !== seq.current) return;
      setItems(page.mentions);
      setNext(page.next);
      setUnread(page.unread);
      setStatus("ready");
    } catch (e) {
      if (n !== seq.current) return;
      if (isUnavailable(e)) {
        off.current = true;
        setItems([]);
        setStatus("unavailable");
      } else setStatus(s => (s === "ready" ? s : "error"));
    }
  }, [client]);

  useEffect(() => {
    void load();
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [load]);

  const loadMore = useCallback(async () => {
    if (client === null || next === null) return;
    const n = seq.current;
    try {
      const page = asPage(await client.list({ cursor: next }));
      if (n !== seq.current) return;
      setItems(list => {
        const known = new Set(list.map(m => m.comment));
        return [...list, ...page.mentions.filter(m => !known.has(m.comment))];
      });
      setNext(page.next);
      setUnread(page.unread);
    } catch {
      setStatus("error");
    }
  }, [client, next]);

  const markRead = useCallback(
    (m: Mention) => {
      if (client === null || m.read) return;
      const flip = (read: boolean) => setItems(list => list.map(x => (x.comment === m.comment ? { ...x, read } : x)));
      flip(true);
      setUnread(u => Math.max(0, u - 1));
      client.markRead([m.comment]).catch(() => {
        flip(false);
        setUnread(u => u + 1);
      });
    },
    [client],
  );

  const refresh = useCallback(() => void load(), [load]);

  return useMemo(() => ({ status, items, next, unread, loadMore, markRead, refresh }), [status, items, next, unread, loadMore, markRead, refresh]);
}
