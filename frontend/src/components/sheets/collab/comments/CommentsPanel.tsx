import { useEffect, useRef, useState, type ReactNode } from "react";
import type { CommentAnchor, CommentThread } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { CommentBox, NO_CELL_TEXT } from "./CommentBox";
import { CommentThreadView, type ThreadActions } from "./CommentThreadView";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import { encodeMentions, type MentionDraft } from "@/components/mentions/mentionText";
import { PLACE_MOVED_TEXT, type Comments } from "./useComments";

/** What is different when the threads are those of one connected table's rows (S5 F6). */
export interface RowsMode<T> {
  /** Where a new comment goes: the selected row; null when none can take one. */
  target: T | null;
  /** Why there is no target. */
  noTarget: string;
  placeText: (target: T) => string;
  create: (target: T, body: string, mentions: string[]) => Promise<string | null>;
  findPeople: (target: T | null) => FindPeople | null;
  actions: Pick<ThreadActions, "findPeopleFor" | "placeText">;
  /** Shown over the box: the row key. */
  head: ReactNode;
  /** Shown over the list: why the comments cannot be shown. */
  notice: ReactNode;
  /** The list says nothing of its own (it would read as "there are none"). */
  quiet: boolean;
}

export interface CommentTarget {
  anchor: Extract<CommentAnchor, { kind: "cell" | "row" }>;
  /** "B12" or "Row 4". */
  label: string;
}

export interface CommentsPanelProps {
  comments: Comments;
  /** Where a new comment goes: the selected cell, or the row the menu was opened on; null off a sheet tab. */
  target: CommentTarget | null;
  tabName: (key: string) => string | undefined;
  onShow: (thread: CommentThread) => void;
  /** Each new number (Ctrl+Alt+M, Add comment) puts the focus in the box. */
  focusKey?: number;
  /** Given only to people who may share the workbook: the mention list offers "Not here? Share the workbook". */
  onShare?: () => void;
  /** A thread a `?comment=` link named (spec §7.4): the filter that holds it is chosen, and the thread is shown and focused once. */
  reveal?: CommentThread | null;
}

type Filter = "open" | "resolved" | "detached";

/** A tab name as a formula writes it before `!`: quoted (with `'` doubled) unless it is a plain name that is not a cell. */
function tabPrefix(name: string): string {
  const plain = /^[A-Za-z_][A-Za-z0-9_.]*$/.test(name) && !/^[A-Za-z]{1,3}\d+$/.test(name) && !/^(true|false)$/i.test(name);
  return plain ? name : `'${name.replace(/'/g, "''")}'`;
}

/** Where a new comment goes, in words: "Plan!C6", "'My tab'!C6" or "Plan, row 6"; the bare label when the tab has no name. */
export function placeText(target: CommentTarget, tabName: (key: string) => string | undefined): string {
  const name = tabName(target.anchor.tab);
  if (name === undefined || name === "") return target.label;
  return target.anchor.kind === "row" ? `${name}, row ${target.anchor.r + 1}` : `${tabPrefix(name)}!${target.label}`;
}

function filterOf(t: CommentThread): Filter {
  return t.resolved !== null ? "resolved" : t.anchor.detached !== null ? "detached" : "open";
}

const EMPTY: Record<Filter, string> = { open: "No open comments.", resolved: "No resolved comments.", detached: "No detached comments." };

/** The comments pane (spec §10): a box for a new comment, the Open / Resolved / Detached filter, the threads and paging. */
export default function CommentsPanel(props: CommentsPanelProps) {
  const { comments, target, tabName } = props;
  return (
    <ThreadList
      {...props}
      mode={{
        target,
        noTarget: NO_CELL_TEXT,
        placeText: t => placeText(t, tabName),
        create: (t, body, mentions) => comments.create(t.anchor, body, mentions),
        findPeople: () => comments.findPeople,
        actions: {},
        head: null,
        notice: null,
        quiet: false,
      }}
    />
  );
}

const ROW_READERS = "Everyone who can see this row can read this.";

/** The box, the filter and the threads, for cells and rows of sheets (`CommentsPanel`) and for rows of a connected table (`rows`). */
export function ThreadList<T extends object>({ comments, mode, rows = false, tabName, onShow, focusKey, backToBox = 0, onShare, reveal = null }: Omit<CommentsPanelProps, "target"> & { mode: RowsMode<T>; rows?: boolean; /** Each new number puts the focus back in the box; a text in it stays with its place. */ backToBox?: number }) {
  const { target } = mode;
  const [filter, setFilter] = useState<Filter>("open");
  const [seenReveal, setSeenReveal] = useState<string | null>(null);
  if (reveal !== null && reveal.id !== seenReveal) {
    setSeenReveal(reveal.id);
    const f = filterOf(reveal);
    setFilter(f);
    if (f === "resolved") void comments.loadResolved();
  }
  // Text being typed stays on the place it was typed for, whatever is selected next (cleared, sent, or reset below).
  const [held, setHeld] = useState<T | null>(null);
  const [seenFocus, setSeenFocus] = useState(focusKey);
  if (focusKey !== seenFocus) {
    // Add comment or Ctrl+Alt+M named a place on purpose: the kept text moves there.
    setSeenFocus(focusKey);
    setHeld(null);
  }
  if (comments.draft === "" && held !== null) setHeld(null);
  const place = comments.draft !== "" && held !== null ? held : target;
  const onDraft = (text: string) => {
    if (held === null && text !== "") setHeld(target);
    comments.setDraft(text);
  };
  const onDraftDoc = (next: MentionDraft) => {
    if (held === null && next.text !== "") setHeld(target);
    comments.setDraftDoc(next);
  };
  const attached = comments.open.filter(t => t.anchor.detached === null);
  const detached = comments.open.filter(t => t.anchor.detached !== null);
  const listed = filter === "open" ? attached : filter === "detached" ? detached : (comments.resolved ?? []);
  // The linked thread may sit past the first page: it is shown on top until paging brings it in.
  const shown = reveal !== null && filterOf(reveal) === filter && !listed.some(t => t.id === reveal.id) ? [reveal, ...listed] : listed;
  const panelRef = useRef<HTMLDivElement>(null);
  const focused = useRef<string | null>(null);
  useEffect(() => {
    if (reveal === null || focused.current === reveal.id) return;
    const el = Array.from(panelRef.current?.querySelectorAll<HTMLElement>("[data-thread-id]") ?? []).find(e => e.dataset.threadId === reveal.id);
    if (!el) return;
    focused.current = reveal.id;
    el.scrollIntoView?.({ block: "nearest" });
    el.focus();
    // Runs again as threads arrive or the filter changes, until the thread is on screen.
  }, [reveal, filter, comments.open, comments.resolved]);
  const next = filter === "resolved" ? comments.resolvedNext : comments.openNext;
  const actions: ThreadActions = { ...mode.actions, reply: comments.reply, resolve: comments.resolve, edit: comments.edit, remove: comments.remove, show: onShow, findPeople: comments.findPeople, onShare, readOnly: !comments.canComment };

  const choose = (f: Filter) => {
    setFilter(f);
    if (f === "resolved") void comments.loadResolved();
  };
  const filters: { id: Filter; label: string }[] = [
    { id: "open", label: `Open (${attached.length})` },
    { id: "resolved", label: "Resolved" },
    // A row of a connected table is never detached: gone from the source, nobody gets its thread.
    ...(rows ? [] : [{ id: "detached" as const, label: `Detached (${detached.length})` }]),
  ];

  return (
    <div ref={panelRef} data-name="comments-panel" className="flex min-h-0 flex-col">
      {mode.head}
      {comments.canComment && (
        <CommentBox
          target={place === null ? null : mode.placeText(place)}
          value={comments.draft}
          spans={comments.draftDoc.spans}
          onChange={onDraft}
          onDraft={onDraftDoc}
          findPeople={mode.findPeople(place)}
          noTarget={mode.noTarget}
          readers={rows ? ROW_READERS : undefined}
          onShare={onShare}
          focusKey={(focusKey ?? 0) + backToBox}
          onSubmit={async () => {
            if (place === null) return mode.noTarget;
            const { body, mentions } = encodeMentions(comments.draftDoc);
            const answer = await mode.create(place, body, mentions);
            // Spec §7.1: after the sheet moved, the person picks the cell again, so the box follows the selection.
            if (answer === PLACE_MOVED_TEXT) setHeld(null);
            return answer;
          }}
        />
      )}
      <div role="group" aria-label="Show" className="flex gap-1 border-b p-2">
        {filters.map(f => (
          <Button key={f.id} type="button" size="sm" variant="ghost" aria-pressed={filter === f.id} className={cn("h-7 px-2 text-xs", filter === f.id && "bg-muted font-semibold")} onClick={() => choose(f.id)}>
            {f.label}
          </Button>
        ))}
      </div>
      {mode.notice}
      {comments.error !== null && (
        <p role="alert" className="p-3 text-sm text-destructive">
          {comments.error}
        </p>
      )}
      <div className="min-h-0 flex-1 overflow-y-auto">
        {shown.length === 0 && comments.error === null ? (
          !mode.quiet && <p className="p-3 text-sm text-muted-foreground">{filter === "resolved" && comments.resolved === null ? "Loading…" : EMPTY[filter]}</p>
        ) : (
          shown.map(t => <CommentThreadView key={t.id} thread={t} tabName={tabName} actions={actions} />)
        )}
        {next !== null && (
          <div className="p-3">
            <Button type="button" size="sm" variant="outline" onClick={() => void comments.loadMore(filter === "resolved" ? "resolved" : "open")}>
              Load more
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}
