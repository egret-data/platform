import type { Comment, CommentPage, CommentThread, ThreadPlace } from "@/api/generated/model";

let seq = 0;
const lan = { id: "u-lan", name: "Lan" };

export function comment(over: Partial<Comment> = {}): Comment {
  seq += 1;
  return { id: `c${seq}`, author: lan, body: "Check this total", mentions: [], created_at: "2026-12-25T09:00:00Z", edited_at: null, deleted: false, can: { edit: true, delete: true }, ...over };
}

export function place(over: Partial<ThreadPlace> = {}): ThreadPlace {
  return { kind: "cell", tab: "s1", r: 11, c: 1, column: null, row: null, detached: null, ...over };
}

export function thread(over: Partial<CommentThread> & { place?: Partial<ThreadPlace> } = {}): CommentThread {
  seq += 1;
  const { place: p, ...rest } = over;
  return {
    id: `t${seq}`,
    anchor: place(p),
    resolved: null,
    comments: [comment()],
    can: { reply: true, resolve: true },
    created_at: "2026-12-25T09:00:00Z",
    last_at: "2026-12-25T09:00:00Z",
    ...rest,
  };
}

export function page(threads: CommentThread[], next: string | null = null): CommentPage {
  return { threads, next, open_count: threads.filter(t => t.resolved === null).length };
}
