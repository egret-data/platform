import { useState } from "react";
import { Link } from "react-router-dom";
import { useDroppable } from "@dnd-kit/core";
import { Circle, Plus } from "lucide-react";
import type { DbtPlanningBoardColumn, DbtPlanningStatus } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { IssueCard } from "./IssueCard";
import { STATUS_LABEL, STATUS_SEARCH, issuesPath } from "./planUi";

const STATUS_DOT: Record<DbtPlanningStatus, string> = {
  todo: "text-success",
  in_progress: "text-highlight",
  in_review: "text-issue-review",
  done: "text-issue-closed",
};

/** One labelled list of the board, with its cards, Show all and Add item. */
export function BoardColumn({
  ws,
  column,
  canWrite,
  pending,
  onMove,
  onAdd,
}: {
  ws: string;
  column: DbtPlanningBoardColumn;
  canWrite: boolean;
  pending: ReadonlySet<number>;
  onMove: (number: number, to: DbtPlanningStatus) => void;
  onAdd: (status: DbtPlanningStatus, title: string) => Promise<string | null>;
}) {
  const { setNodeRef, isOver } = useDroppable({ id: column.status, data: { status: column.status } });
  const label = STATUS_LABEL[column.status];
  const [title, setTitle] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const errorId = `board-add-error-${column.status}`;

  const submit = async () => {
    if (busy) return;
    const clean = title.trim();
    if (!clean) return;
    setBusy(true);
    setError(null);
    const message = await onAdd(column.status, clean);
    setBusy(false);
    if (message) {
      setError(message);
      return;
    }
    setTitle("");
  };

  return (
    <section
      ref={setNodeRef}
      aria-label={label}
      data-name={`column ${label}`}
      className={cn(
        "flex min-h-[420px] w-full min-w-0 shrink-0 snap-start flex-col rounded-md border border-border bg-muted/40 sm:w-64 lg:w-0 lg:flex-1",
        isOver && "ring-2 ring-ring",
      )}
    >
      <h2 className="flex items-center gap-2 px-3 py-3 text-base font-semibold">
        <Circle
          aria-hidden="true"
          width={13}
          height={13}
          strokeWidth={3}
          className={cn("shrink-0", STATUS_DOT[column.status])}
        />
        <span>{label}</span>
        <span className="rounded-full bg-secondary px-2 text-xs font-semibold leading-5 tabular-nums text-secondary-foreground">
          {column.total}
        </span>
      </h2>
      <div className="grid flex-1 content-start gap-2 px-2 pb-2">
        {column.items.map((issue) => (
          <IssueCard
            key={issue.number}
            ws={ws}
            issue={issue}
            canWrite={canWrite}
            pending={pending}
            onMove={onMove}
          />
        ))}
      </div>
      {column.total > column.items.length ? (
        <Link
          to={`${issuesPath(ws)}?q=${encodeURIComponent(`status:${STATUS_SEARCH[column.status]}`)}`}
          className="block px-4 py-2 text-center text-sm text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          Show all {column.total}
        </Link>
      ) : null}
      {canWrite ? (
        <form
          className="grid gap-1 p-2"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          <label className="flex items-center gap-1 px-2 text-muted-foreground">
            <Plus aria-hidden="true" className="size-3.5 shrink-0" />
            <input
              aria-label={`Add item to ${label}`}
              placeholder="Add item"
              value={title}
              disabled={busy}
              aria-invalid={error ? true : undefined}
              aria-describedby={error ? errorId : undefined}
              onChange={(event) => setTitle(event.target.value)}
              className="h-8 min-w-0 flex-1 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
            />
          </label>
          {error ? (
            <p id={errorId} role="alert" className="px-2 text-xs text-destructive">
              {error}
            </p>
          ) : null}
        </form>
      ) : null}
    </section>
  );
}
