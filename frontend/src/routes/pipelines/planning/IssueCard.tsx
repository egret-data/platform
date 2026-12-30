import type { CSSProperties, ReactNode } from "react";
import { Link } from "react-router-dom";
import { useDraggable } from "@dnd-kit/core";
import { GripVertical } from "lucide-react";
import type { DbtPlanningIssue } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { LabelChip, PersonAvatar, StateIcon, SubIssueProgress, TypeBadge } from "./IssueBadges";
import { MoveMenu } from "./MoveMenu";
import { issuePath } from "./planUi";

export function IssueCardBody({ ws, issue }: { ws: string; issue: DbtPlanningIssue }) {
  return (
    <>
      <span className="flex min-w-0 flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
        <StateIcon issue={issue} size={15} />
        <span className="tabular-nums">{issue.key}</span>
        <span className="ml-auto flex shrink-0 items-center gap-1">
          <span className="flex -space-x-1.5">
            {issue.assignees.map((person) => (
              <PersonAvatar key={person.id} person={person} className="ring-2 ring-card" />
            ))}
          </span>
        </span>
      </span>
      <Link
        to={issuePath(ws, issue.number)}
        data-card-focus
        className="break-words text-left leading-snug hover:text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
      >
        {issue.title.trim() || "Deleted issue"}
      </Link>
      <span className="flex flex-wrap gap-1">
        <SubIssueProgress counts={issue.sub_issues} />
        <TypeBadge type={issue.type} />
        {issue.labels.map((label) => (
          <LabelChip key={label.id} label={label} />
        ))}
      </span>
    </>
  );
}

/** One card of the board: draggable by its handle, with Move to on the card as well. */
export function IssueCard({
  ws,
  issue,
  canWrite,
  pending,
  onMove,
}: {
  ws: string;
  issue: DbtPlanningIssue;
  canWrite: boolean;
  pending: ReadonlySet<number>;
  onMove: (number: number, to: DbtPlanningIssue["status"]) => void;
}) {
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, isDragging } = useDraggable({
    id: issue.number,
    data: { status: issue.status },
    disabled: !canWrite,
  });
  const style = { opacity: isDragging ? 0.5 : undefined } as CSSProperties;

  return (
    <article
      ref={canWrite ? setNodeRef : undefined}
      data-name={`card ${issue.key}`}
      aria-busy={pending.has(issue.number) || undefined}
      style={style}
      className="grid gap-1.5 rounded-md border border-border bg-card p-3 text-sm shadow-xs motion-reduce:transition-none"
    >
      <IssueCardBody ws={ws} issue={issue} />
      {canWrite ? (
        <span className="flex items-center justify-end gap-1">
          <button
            ref={setActivatorNodeRef}
            type="button"
            aria-label={`Drag ${issue.key}`}
            {...listeners}
            {...attributes}
            className="inline-grid size-6 place-items-center rounded-sm text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
          >
            <GripVertical aria-hidden="true" className="size-3.5" />
          </button>
          <MoveMenu issue={issue} onMove={onMove} />
        </span>
      ) : null}
    </article>
  );
}

/** The card drawn under the pointer while dragging. */
export function IssueCardPreview({ ws, issue }: { ws: string; issue: DbtPlanningIssue }): ReactNode {
  return (
    <article className={cn("grid gap-1.5 rounded-md border border-border bg-card p-3 text-sm shadow-lg")}>
      <IssueCardBody ws={ws} issue={issue} />
    </article>
  );
}
