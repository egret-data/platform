import type { CSSProperties, ReactNode } from "react";
import { Link } from "react-router-dom";
import { useDraggable } from "@dnd-kit/core";
import type { DbtPlanningIssue } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { LabelChip, PersonAvatar, StateIcon, SubIssueProgress, TypeBadge } from "./IssueBadges";
import { MoveMenu } from "./MoveMenu";
import { issuePath } from "./planUi";

export function IssueCardBody({
  ws,
  issue,
  trailing,
}: {
  ws: string;
  issue: DbtPlanningIssue;
  trailing?: ReactNode;
}) {
  return (
    <>
      <span
        data-card-head
        className="flex min-w-0 flex-wrap items-center gap-1.5 text-xs text-muted-foreground"
      >
        <StateIcon issue={issue} size={15} />
        <span className="tabular-nums">{issue.key}</span>
        <span className="ml-auto flex shrink-0 items-center gap-1">
          <span className="flex -space-x-1.5">
            {issue.assignees.map((person) => (
              <PersonAvatar key={person.id} person={person} className="ring-2 ring-card" />
            ))}
          </span>
          {trailing}
        </span>
      </span>
      <Link
        to={issuePath(ws, issue.number)}
        data-card-focus
        className="focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset break-words text-left leading-snug hover:text-primary hover:underline"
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

/** One card of the board: the whole card is the thing to drag (keyboard Space too), with Move to in its first row. */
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
    attributes: { role: "article" },
  });
  const style = { opacity: isDragging ? 0.5 : undefined } as CSSProperties;
  const setRef = (node: HTMLElement | null) => {
    if (!canWrite) return;
    setNodeRef(node);
    setActivatorNodeRef(node);
  };

  return (
    <article
      ref={setRef}
      data-name={`card ${issue.key}`}
      aria-busy={pending.has(issue.number) || undefined}
      style={style}
      {...(canWrite ? listeners : {})}
      {...(canWrite ? attributes : {})}
      className={cn(
        "group grid gap-1.5 rounded-md border border-border bg-card p-3 text-sm shadow-xs motion-reduce:transition-none",
        canWrite &&
          "cursor-grab focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
      )}
    >
      <IssueCardBody
        ws={ws}
        issue={issue}
        trailing={
          canWrite ? (
            <span className="opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 [@media(hover:none)]:opacity-100">
              <MoveMenu issue={issue} onMove={onMove} />
            </span>
          ) : null
        }
      />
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
