import { useState } from "react";
import type { CommentAnchor, CommentThread } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { CommentBox } from "./CommentBox";
import { CommentThreadView, type ThreadActions } from "./CommentThreadView";
import type { Comments } from "./useComments";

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
}

type Filter = "open" | "resolved" | "detached";

const EMPTY: Record<Filter, string> = { open: "No open comments.", resolved: "No resolved comments.", detached: "No detached comments." };

/** The comments pane (spec §10): a box for a new comment, the Open / Resolved / Detached filter, the threads and paging. */
export default function CommentsPanel({ comments, target, tabName, onShow, focusKey }: CommentsPanelProps) {
  const [filter, setFilter] = useState<Filter>("open");
  const attached = comments.open.filter(t => t.anchor.detached === null);
  const detached = comments.open.filter(t => t.anchor.detached !== null);
  const shown = filter === "open" ? attached : filter === "detached" ? detached : (comments.resolved ?? []);
  const next = filter === "resolved" ? comments.resolvedNext : comments.openNext;
  const actions: ThreadActions = { reply: comments.reply, resolve: comments.resolve, edit: comments.edit, remove: comments.remove, show: onShow };

  const choose = (f: Filter) => {
    setFilter(f);
    if (f === "resolved") void comments.loadResolved();
  };
  const filters: { id: Filter; label: string }[] = [
    { id: "open", label: `Open (${attached.length})` },
    { id: "resolved", label: "Resolved" },
    { id: "detached", label: `Detached (${detached.length})` },
  ];

  return (
    <div data-name="comments-panel" className="flex min-h-0 flex-col">
      {comments.canComment && (
        <CommentBox
          target={target?.label ?? null}
          value={comments.draft}
          onChange={comments.setDraft}
          focusKey={focusKey}
          onSubmit={async text => (target === null ? "Select a cell on a sheet tab to comment on it." : comments.create(target.anchor, text))}
        />
      )}
      <div role="group" aria-label="Show" className="flex gap-1 border-b p-2">
        {filters.map(f => (
          <Button key={f.id} type="button" size="sm" variant="ghost" aria-pressed={filter === f.id} className={cn("h-7 px-2 text-xs", filter === f.id && "bg-muted font-semibold")} onClick={() => choose(f.id)}>
            {f.label}
          </Button>
        ))}
      </div>
      {comments.error !== null && (
        <p role="alert" className="p-3 text-sm text-destructive">
          {comments.error}
        </p>
      )}
      <div className="min-h-0 flex-1 overflow-y-auto">
        {shown.length === 0 && comments.error === null ? (
          <p className="p-3 text-sm text-muted-foreground">{filter === "resolved" && comments.resolved === null ? "Loading…" : EMPTY[filter]}</p>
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
