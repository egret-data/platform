import { useId, useRef, useState } from "react";
import type { Comment, CommentThread, Person, ThreadPlace } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { columnLetter } from "../../grid/theme/sheetTheme";
import { useMentionPicker, type FindPeople } from "@/components/mentions/MentionPicker";
import { decodeMentions, encodeMentions, mentionParts, type MentionDraft } from "@/components/mentions/mentionText";

/** What a thread can ask the screen to do; each call answers null when done, else the sentence to show. */
export interface ThreadActions {
  /** `body` holds mentions as `@[id]`, `mentions` their ids (spec §7.4). */
  reply: (thread: string, body: string, mentions?: string[]) => Promise<string | null>;
  resolve: (thread: string, resolved: boolean) => Promise<string | null>;
  edit: (thread: string, comment: string, body: string, mentions?: string[]) => Promise<string | null>;
  remove: (thread: string, comment: string) => Promise<string | null>;
  /** Selects the thread's cell or row in the grid. */
  show: (thread: CommentThread) => void;
  /** The `@` list of the reply and edit boxes; null or absent: none. */
  findPeople?: FindPeople | null;
  /** The same for one thread, where who may be mentioned depends on it (a row of a connected table). */
  findPeopleFor?: (thread: string) => FindPeople | null;
  /** The thread's place in words, where the tab and the cell do not say it (a row of a connected table). */
  placeText?: (thread: CommentThread) => string;
  /** Only for people who may share the workbook. */
  onShare?: () => void;
  /** The reader may not comment (`can.comment` false): threads are read-only whatever the server's per-thread `can` says. */
  readOnly?: boolean;
}

export interface Part {
  text: string;
  href?: string;
}

const URL_RE = /https?:\/\/[^\s<>"']+/gi;
const TRAILING = /[.,;:!?)\]}'"]+$/;

/**
 * Splits plain text into text and `http`/`https` links (spec §7.3). Nothing else becomes a link: no `javascript:`, no
 * `data:`, no HTML. The text is rendered by React as text, so markup stays characters.
 */
export function linkParts(text: string): Part[] {
  const parts: Part[] = [];
  let at = 0;
  for (const m of text.matchAll(URL_RE)) {
    const url = m[0].replace(TRAILING, "");
    const start = m.index;
    if (start > at) parts.push({ text: text.slice(at, start) });
    parts.push({ text: url, href: url });
    at = start + url.length;
  }
  if (at < text.length) parts.push({ text: text.slice(at) });
  // Merge neighbouring plain parts (a trailing stop left after a link joins the text after it).
  return parts.reduce<Part[]>((out, p) => {
    const last = out[out.length - 1];
    if (last !== undefined && last.href === undefined && p.href === undefined) last.text += p.text;
    else out.push({ ...p });
    return out;
  }, []);
}

const cellName = (p: ThreadPlace) => (p.c === null ? `row ${(p.r ?? 0) + 1}` : `${columnLetter(p.c)}${(p.r ?? 0) + 1}`);

/** The thread's place in words: "Sales!B12", "Sales, row 4", or, once detached, what happened and where it was. */
export function placeText(p: ThreadPlace, tabName: (key: string) => string | undefined): string {
  const was = `(was ${cellName(p)})`;
  const isRow = p.kind === "row";
  switch (p.detached) {
    case "line_deleted":
      return `${isRow ? "Row" : "Cell"} deleted ${was}`;
    case "overwritten":
      return `Cell overwritten ${was}`;
    case "tab_deleted":
      return `Tab deleted ${was}`;
    case "restored":
      return `Not in this version ${was}`;
    default: {
      const tab = tabName(p.tab) ?? "Sheet";
      return isRow ? `${tab}, row ${(p.r ?? 0) + 1}` : `${tab}!${cellName(p)}`;
    }
  }
}

const when = (iso: string) => {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
};

/**
 * Plain comment text: line breaks kept, long words wrapped, links for http/https only, mentions as "@Name" with the name
 * the server sent (a gone account is "Former user"). Everything is text, never HTML.
 */
export function CommentText({ body, people = [] }: { body: string; people?: readonly Person[] }) {
  return (
    <p className="whitespace-pre-wrap break-words text-sm [overflow-wrap:anywhere]">
      {mentionParts(body, people).map((part, i) =>
        part.mention ? (
          <span key={i} className="font-medium text-primary">
            {part.text}
          </span>
        ) : (
          linkParts(part.text).map((p, j) =>
            p.href === undefined ? (
              p.text
            ) : (
              <a key={`${i}-${j}`} href={p.href} target="_blank" rel="noopener noreferrer" className="text-primary underline underline-offset-2">
                {p.text}
              </a>
            ),
          )
        ),
      )}
    </p>
  );
}

/** True when "Show" can take the reader to the thread's place: it is attached, and its tab is still in the workbook. */
export function canShowThread(anchor: Pick<CommentThread["anchor"], "r" | "tab" | "detached">, hasTab: (key: string) => boolean): boolean {
  return anchor.r !== null && anchor.detached === null && hasTab(anchor.tab);
}

const EMPTY: MentionDraft = { text: "", spans: [] };

function TextForm({
  label,
  initial = EMPTY,
  submitLabel,
  buttonName,
  onSubmit,
  onCancel,
  findPeople,
  onShare,
}: {
  label: string;
  initial?: MentionDraft;
  submitLabel: string;
  buttonName?: string;
  onSubmit: (body: string, mentions: string[]) => Promise<string | null>;
  onCancel?: () => void;
  findPeople?: FindPeople | null;
  onShare?: () => void;
}) {
  const [draft, setDraft] = useState(initial);
  const text = draft.text;
  const box = useRef<HTMLTextAreaElement>(null);
  const picker = useMentionPicker({ draft, onDraft: setDraft, find: findPeople, onShare, box });
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errorId = useId();
  const send = async () => {
    if (pending || text.trim() === "") return;
    setPending(true);
    setError(null);
    const sent = draft;
    const { body, mentions } = encodeMentions(sent);
    const answer = await onSubmit(body, mentions);
    setPending(false);
    // Clear only what was sent: text typed while the save was on its way stays.
    if (answer === null) setDraft(now => (now === sent ? EMPTY : now));
    else setError(answer);
  };
  return (
    <form
      role="group"
      aria-label={label}
      className="mt-2 flex flex-col gap-1"
      onSubmit={event => {
        event.preventDefault();
        void send();
      }}
    >
      <textarea
        aria-label={label}
        aria-describedby={error === null ? undefined : errorId}
        className="min-h-14 w-full resize-y rounded-md border bg-background px-2 py-1 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
        value={text}
        ref={box}
        {...picker.inputProps}
        onKeyDown={event => {
          if (picker.onKeyDown(event)) return;
          if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
            event.preventDefault();
            void send();
          }
        }}
      />
      {picker.list}
      {error !== null && (
        <p id={errorId} role="alert" className="text-xs text-destructive">
          {error}
        </p>
      )}
      <div className="flex justify-end gap-2">
        {onCancel !== undefined && (
          <Button type="button" size="sm" variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        )}
        <Button type="submit" size="sm" variant="outline" aria-label={buttonName} disabled={pending || text.trim() === ""}>
          {submitLabel}
        </Button>
      </div>
    </form>
  );
}

function CommentItem({ thread, comment, actions, findPeople }: { thread: string; comment: Comment; actions: ThreadActions; findPeople?: FindPeople | null }) {
  const [editing, setEditing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (comment.deleted) {
    return <li className="py-1.5 text-sm italic text-muted-foreground">Comment deleted</li>;
  }
  const who = comment.author.name;
  return (
    <li className="py-1.5">
      <div className="flex items-baseline gap-2">
        <span className="text-sm font-medium">{who}</span>
        <span className="text-xs text-muted-foreground">
          {when(comment.created_at)}
          {comment.edited_at !== null && " · edited"}
        </span>
      </div>
      {editing ? (
        <TextForm
          label="Edit comment"
          initial={decodeMentions(comment.body, comment.mentions)}
          submitLabel="Save"
          findPeople={findPeople}
          onShare={actions.onShare}
          onCancel={() => setEditing(false)}
          onSubmit={async (body, mentions) => {
            const answer = await actions.edit(thread, comment.id, body, mentions);
            if (answer === null) setEditing(false);
            return answer;
          }}
        />
      ) : (
        <CommentText body={comment.body} people={comment.mentions} />
      )}
      {!editing && actions.readOnly !== true && (comment.can.edit || comment.can.delete) && (
        <div className="mt-1 flex gap-1">
          {comment.can.edit && (
            <Button type="button" size="sm" variant="ghost" className="h-6 px-2 text-xs" aria-label={`Edit comment by ${who}`} onClick={() => setEditing(true)}>
              Edit
            </Button>
          )}
          {comment.can.delete && !confirming && (
            <Button type="button" size="sm" variant="ghost" className="h-6 px-2 text-xs" aria-label={`Delete comment by ${who}`} onClick={() => setConfirming(true)}>
              Delete
            </Button>
          )}
          {confirming && (
            <span role="group" aria-label="Delete this comment?" className="flex items-center gap-1 text-xs">
              Delete this comment?
              <Button
                type="button"
                size="sm"
                variant="destructive"
                className="h-6 px-2 text-xs"
                onClick={async () => {
                  const answer = await actions.remove(thread, comment.id);
                  setConfirming(false);
                  setError(answer);
                }}
              >
                Delete
              </Button>
              <Button type="button" size="sm" variant="ghost" className="h-6 px-2 text-xs" onClick={() => setConfirming(false)}>
                Keep
              </Button>
            </span>
          )}
        </div>
      )}
      {error !== null && (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      )}
    </li>
  );
}

/** One thread: where it is, its comments, and the buttons the server's `can` allows (never more). */
export function CommentThreadView({ thread, tabName, actions }: { thread: CommentThread; tabName: (key: string) => string | undefined; actions: ThreadActions }) {
  const [error, setError] = useState<string | null>(null);
  const where = actions.placeText?.(thread) ?? placeText(thread.anchor, tabName);
  const findPeople = actions.findPeopleFor === undefined ? actions.findPeople : actions.findPeopleFor(thread.id);
  const detached = thread.anchor.detached !== null;
  const headingId = useId();
  return (
    <article aria-labelledby={headingId} data-name="comment-thread" data-thread-id={thread.id} tabIndex={-1} className="border-b p-3 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
      <div className="flex items-center gap-2">
        <h3 id={headingId} className="min-w-0 flex-1 truncate text-xs font-medium text-muted-foreground">
          {detached ? (
            where
          ) : (
            <button type="button" className="underline-offset-2 hover:underline focus-visible:underline" aria-label={`Show ${where}`} onClick={() => actions.show(thread)}>
              {where}
            </button>
          )}
        </h3>
        {thread.can.resolve && actions.readOnly !== true && (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            className="h-6 px-2 text-xs"
            aria-label={`${thread.resolved === null ? "Resolve" : "Reopen"} thread at ${where}`}
            onClick={async () => setError(await actions.resolve(thread.id, thread.resolved === null))}
          >
            {thread.resolved === null ? "Resolve" : "Reopen"}
          </Button>
        )}
      </div>
      {thread.resolved !== null && <p className="text-xs text-muted-foreground">{`Resolved by ${thread.resolved.by.name}`}</p>}
      {error !== null && (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      )}
      <ul className="mt-1">
        {thread.comments.map(c => (
          <CommentItem key={c.id} thread={thread.id} comment={c} actions={actions} findPeople={findPeople} />
        ))}
      </ul>
      {thread.can.reply && actions.readOnly !== true && (
        <TextForm
          label="Reply"
          submitLabel="Reply"
          buttonName={`Reply to thread at ${where}`}
          findPeople={findPeople}
          onShare={actions.onShare}
          onSubmit={(body, mentions) => actions.reply(thread.id, body, mentions)}
        />
      )}
    </article>
  );
}
