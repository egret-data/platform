import { useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import {
  Circle,
  CircleCheck,
  CircleDot,
  GitBranch,
  GitPullRequest,
  Link2,
  ListChecks,
  Milestone as MilestoneIcon,
  Pencil,
  Tag,
  User,
  type LucideIcon,
} from "lucide-react";
import type { DbtPlanningEventData, DbtPlanningTimelineEntry } from "@/api/generated/model";
import { usePlanningDeleteComment, usePlanningTimeline, usePlanningUpdateComment } from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { MentionTextarea } from "@/components/mentions/MentionTextarea";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";
import { cn } from "@/lib/utils";
import { timeAgo } from "@/lib/relativeTime";
import { PersonAvatar, LabelChip, PullRequestIcon } from "./IssueBadges";
import { PlanMarkdown } from "./PlanMarkdown";
import { issueMentionFinder, mentionPeople } from "./mentions";
import {
  REASON_LABEL,
  STATUS_LABEL,
  TYPE_LABEL,
  issuePath,
  milestoneTitle,
  personName,
  planErrorMessage,
} from "./planUi";

const EVENT_ICONS: Record<string, LucideIcon> = {
  labeled: Tag,
  unlabeled: Tag,
  assigned: User,
  unassigned: User,
  type_changed: ListChecks,
  milestone_changed: MilestoneIcon,
  status_changed: ListChecks,
  renamed: Pencil,
  description_edited: Pencil,
  parent_changed: Link2,
  sub_issue_added: ListChecks,
  sub_issue_removed: ListChecks,
  closed: CircleCheck,
  reopened: CircleDot,
  pull_request_linked: GitPullRequest,
  pull_request_unlinked: GitPullRequest,
  branch_created: GitBranch,
  branch_removed: GitBranch,
};

function typeWord(value: string | null): string {
  return value ? (TYPE_LABEL[value as keyof typeof TYPE_LABEL] ?? value) : "no type";
}

function statusWord(value: string | null): string {
  return value ? (STATUS_LABEL[value as keyof typeof STATUS_LABEL] ?? value) : "no status";
}

function reasonWord(value: string | null): string {
  return value ? (REASON_LABEL[value as keyof typeof REASON_LABEL] ?? value) : "";
}

function prLink(entry: DbtPlanningTimelineEntry, prefix: string): ReactNode {
  const pr = entry.pull_request;
  if (!pr) return null;
  return (
    <>
      {prefix}
      <Link to={pr.href} title={pr.title} className="inline-flex items-center gap-1 font-medium text-foreground underline">
        <span aria-hidden="true" className="inline-flex">
          <PullRequestIcon state={pr.state} />
        </span>
        <span>#{pr.number}</span>
      </Link>
    </>
  );
}

function eventSentence(entry: DbtPlanningTimelineEntry, ws: string): ReactNode {
  const data: DbtPlanningEventData | null = entry.data;
  const event = entry.event ?? "";
  const label = data?.label ?? null;
  const person = data?.person ?? null;
  const milestoneFrom = data?.milestone_from ?? null;
  const milestoneTo = data?.milestone_to ?? null;
  const issueRef = data?.issue ?? null;

  switch (event) {
    case "labeled":
      return label ? (
        <>
          added label <LabelChip label={label} />
        </>
      ) : (
        <>added a deleted label</>
      );
    case "unlabeled":
      return label ? (
        <>
          removed label <LabelChip label={label} />
        </>
      ) : (
        <>removed a deleted label</>
      );
    case "assigned":
      return <>assigned {person ? personName(person) : "a deleted user"}</>;
    case "unassigned":
      return <>unassigned {person ? personName(person) : "a deleted user"}</>;
    case "type_changed": {
      const from = data?.from ?? null;
      const to = data?.to ?? null;
      if (from && to) return <>changed the type from {typeWord(from)} to {typeWord(to)}</>;
      if (to) return <>set the issue type to {typeWord(to)}</>;
      if (from) return <>removed the issue type {typeWord(from)}</>;
      return <>changed the type</>;
    }
    case "milestone_changed": {
      const from = milestoneFrom ? milestoneTitle(milestoneFrom) : "a deleted milestone";
      const to = milestoneTo ? milestoneTitle(milestoneTo) : "a deleted milestone";
      if (milestoneFrom && milestoneTo) return <>changed the milestone from {from} to {to}</>;
      if (milestoneTo) return <>added this to the {to} milestone</>;
      if (milestoneFrom) return <>removed this from the {from} milestone</>;
      return <>changed the milestone ({to})</>;
    }
    case "status_changed": {
      const from = statusWord(data?.from ?? null);
      const to = statusWord(data?.to ?? null);
      return <>changed the status from {from} to {to}</>;
    }
    case "renamed": {
      const from = data?.from ?? null;
      const to = data?.to ?? null;
      if (from && to) return <>changed the title from “{from}” to “{to}”</>;
      if (to) return <>changed the title to “{to}”</>;
      if (from) return <>changed the title from “{from}”</>;
      return <>changed the title</>;
    }
    case "description_edited":
      return <>edited the description</>;
    case "parent_changed": {
      const from = data?.from ?? null;
      const to = data?.to ?? null;
      if (from && to) return <>changed the parent issue from {from} to {to}</>;
      if (to) return <>added a parent issue {to}</>;
      if (from) return <>removed the parent issue {from}</>;
      return <>changed the parent issue</>;
    }
    case "sub_issue_added":
    case "sub_issue_removed": {
      const verb = event === "sub_issue_added" ? "added" : "removed";
      if (!issueRef) return <>{verb} a deleted sub-issue</>;
      return (
        <>
          {verb} sub-issue{" "}
          <Link to={issuePath(ws, issueRef.number)} className="font-medium text-foreground underline">
            {issueRef.title.trim() || "Deleted issue"}
          </Link>{" "}
          <span className="tabular-nums">{issueRef.key}</span>
        </>
      );
    }
    case "closed": {
      const reason = reasonWord(data?.reason ?? null);
      const wording = reason || "completed";
      if (entry.pull_request) {
        return entry.actor ? (
          <>closed this as {wording} in{prLink(entry, " ")}</>
        ) : (
          <>A pull request closed this issue as {wording}{prLink(entry, ": ")}</>
        );
      }
      if (data?.by_pull_request) {
        return entry.actor ? (
          <>closed this as {wording} by a pull request</>
        ) : (
          <>A pull request closed this issue as {wording}</>
        );
      }
      return <>{reason ? `closed this as ${reason}` : "closed this"}</>;
    }
    case "reopened":
      return <>reopened this</>;
    case "pull_request_linked":
      return entry.actor === null ? (
        <>A pull request that will close this issue was linked{prLink(entry, ": ")}</>
      ) : (
        <>linked a pull request that will close this issue{prLink(entry, " ")}</>
      );
    case "pull_request_unlinked":
      return entry.actor === null ? (
        <>A pull request that will close this issue was unlinked{prLink(entry, ": ")}</>
      ) : (
        <>removed a link to a pull request{prLink(entry, " ")}</>
      );
    case "branch_created":
      return (
        <>
          created the branch{" "}
          <span className="font-mono text-xs text-foreground">{data?.branch?.name ?? "a deleted branch"}</span>
        </>
      );
    case "branch_removed":
      return (
        <>
          removed the branch{" "}
          <span className="font-mono text-xs text-foreground">{data?.branch?.name ?? "a deleted branch"}</span> from
          this issue
        </>
      );
    default:
      return <>updated this issue</>;
  }
}

/** What a comment card needs to know about a comment. */
export interface CommentEntry {
  id: string;
  actor: DbtPlanningTimelineEntry["actor"];
  body_md?: string | null;
  mentions?: DbtPlanningTimelineEntry["mentions"];
  created_at: string;
  edited_at?: string | null;
  deleted?: boolean | null;
  can_edit?: boolean | null;
  can_delete?: boolean | null;
}

/** One comment as the card both timelines show: an issue's and a pull request's. */
export function CommentCard({
  ws,
  entry,
  onSave,
  onDelete,
  verb = "commented",
  editLabel = "Edit comment",
  saveFallback = "Could not save the comment. Try again.",
  emptyText,
  onStartEdit,
  describeError,
  as: Card = "li",
  find,
}: {
  ws: string;
  /** Who `@` offers while editing. */
  find: FindPeople | null;
  entry: CommentEntry;
  onSave: (body: string) => Promise<unknown>;
  onDelete?: () => Promise<unknown>;
  /** What the person did, after their name: a description is "opened". */
  verb?: string;
  editLabel?: string;
  saveFallback?: string;
  /** Shown when there is no text. */
  emptyText?: string;
  onStartEdit?: () => void;
  /** The caller's own words for a refused save; `null` keeps the usual ones. */
  describeError?: (error: unknown) => string | null;
  /** `div` for a card that stands outside a timeline list. */
  as?: "li" | "div";
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(entry.body_md ?? "");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const composing = useRef(false);

  const start = () => {
    setDraft(entry.body_md ?? "");
    setError(null);
    setEditing(true);
    onStartEdit?.();
  };

  const save = async () => {
    if (saving) return;
    const clean = draft.trim();
    if (!clean) {
      setError("Add some text.");
      return;
    }
    setSaving(true);
    setError(null);
    try {
      await onSave(clean);
      setEditing(false);
    } catch (e) {
      setError(describeError?.(e) ?? planErrorMessage(e, saveFallback));
    } finally {
      setSaving(false);
    }
  };

  const confirmDelete = async () => {
    setError(null);
    try {
      await onDelete?.();
    } catch (e) {
      setError(planErrorMessage(e, "Could not delete the comment. Try again."));
    }
  };

  const actor = personName(entry.actor);
  if (entry.deleted) {
    return (
      <li data-name="comment deleted" className="my-2 rounded-md border border-border">
        <div className="flex flex-wrap items-center gap-2 rounded-t-md border-b border-border bg-muted/40 px-3 py-2 text-sm">
          {entry.actor ? <PersonAvatar person={entry.actor} decorative className="h-6 w-6 text-xs" /> : null}
          <span className="font-semibold">{actor}</span>
          <span className="text-muted-foreground">commented {timeAgo(entry.created_at)}</span>
        </div>
        <p className="p-4 text-sm italic text-muted-foreground">This comment was deleted.</p>
      </li>
    );
  }

  return (
    <Card data-name={`comment ${entry.id}`} className="my-2 rounded-md border border-border">
      <div className="flex flex-wrap items-center gap-2 rounded-t-md border-b border-border bg-muted/40 px-3 py-2 text-sm">
        {entry.actor ? <PersonAvatar person={entry.actor} decorative className="h-6 w-6 text-xs" /> : null}
        <span className="font-semibold">{actor}</span>
        <span className="text-muted-foreground">{verb} {timeAgo(entry.created_at)}</span>
        {entry.edited_at ? <span className="text-xs text-muted-foreground">· edited</span> : null}
        <span className="ml-auto flex items-center gap-1">
          {entry.can_edit ? (
            <Button type="button" variant="ghost" size="sm" aria-label={editLabel} onClick={start}>
              Edit
            </Button>
          ) : null}
          {entry.can_delete ? (
            <Button type="button" variant="ghost" size="sm" aria-label="Delete comment" onClick={() => setConfirmOpen(true)}>
              Delete
            </Button>
          ) : null}
        </span>
      </div>
      <div className="grid gap-3 p-4">
        {editing ? (
          <form
            className="grid gap-3"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
          >
            <Label htmlFor={`edit-comment-${entry.id}`} className="sr-only">
              {editLabel}
            </Label>
            <MentionTextarea
              find={find}
              people={mentionPeople(entry.mentions)}
              id={`edit-comment-${entry.id}`}
              aria-label={editLabel}
              rows={4}
              value={draft}
              onChange={setDraft}
              onCompositionStart={() => {
                composing.current = true;
              }}
              onCompositionEnd={() => {
                composing.current = false;
              }}
              onKeyDown={(event) => {
                if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
                if (event.nativeEvent.isComposing || composing.current || event.keyCode === 229) return;
                event.preventDefault();
                void save();
              }}
            />
            <div className="flex flex-wrap gap-2">
              <Button type="submit" size="sm" disabled={saving}>
                Save
              </Button>
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={saving}
                onClick={() => {
                  setEditing(false);
                  setError(null);
                  setDraft(entry.body_md ?? "");
                }}
              >
                Cancel
              </Button>
            </div>
          </form>
        ) : (
          emptyText && !entry.body_md?.trim() ? (
            <p className="text-sm italic text-muted-foreground">{emptyText}</p>
          ) : (
            <PlanMarkdown text={entry.body_md ?? ""} ws={ws} mentions={entry.mentions} />
          )
        )}
        {error ? (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        ) : null}
      </div>
      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete this comment?</AlertDialogTitle>
            <AlertDialogDescription>
              This comment will be deleted and its place kept in the timeline.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
              onClick={() => void confirmDelete()}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Card>
  );
}

function CommentItem({ ws, entry }: { ws: string; entry: DbtPlanningTimelineEntry }) {
  const update = usePlanningUpdateComment(ws);
  const remove = usePlanningDeleteComment(ws);
  return (
    <CommentCard
      ws={ws}
      entry={entry}
      find={issueMentionFinder(ws)}
      onSave={(body) => update.mutateAsync({ workspace: ws, comment: entry.id, data: { body_md: body } })}
      onDelete={() => remove.mutateAsync({ workspace: ws, comment: entry.id })}
    />
  );
}

export function Timeline({ ws, issueNumber }: { ws: string; issueNumber: number }) {
  const timeline = usePlanningTimeline(ws, issueNumber);
  const entries = timeline.data?.pages.flatMap((page) => page.items) ?? [];

  if (timeline.isLoading && entries.length === 0) {
    return (
      <div className="grid gap-2" data-testid="timeline-skeleton" aria-hidden="true">
        <Skeleton className="h-5 w-2/3" />
        <Skeleton className="h-5 w-1/2" />
      </div>
    );
  }

  if (timeline.isError && entries.length === 0) {
    return (
      <div className="grid gap-2">
        <Alert variant="destructive">
          <AlertDescription>{errorText(timeline.error, "Could not load the timeline.")}</AlertDescription>
        </Alert>
        <div>
          <Button type="button" variant="outline" size="sm" onClick={() => void timeline.refetch()}>
            Retry
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className="grid">
      <ol className="grid">
        {entries.map((entry) =>
          entry.kind === "comment" ? (
            <CommentItem key={entry.id} ws={ws} entry={entry} />
          ) : (
            <TimelineEvent key={entry.id} entry={entry} ws={ws} />
          ),
        )}
      </ol>
      {timeline.isError ? (
        <Alert variant="destructive">
          <AlertDescription>{errorText(timeline.error, "Could not load more of the timeline.")}</AlertDescription>
        </Alert>
      ) : null}
      {timeline.hasNextPage ? (
        <div className="flex justify-center py-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={timeline.isFetchingNextPage}
            onClick={() => void timeline.fetchNextPage()}
          >
            Show more entries
          </Button>
        </div>
      ) : null}
    </div>
  );
}

/** The round icon in front of a timeline line. */
export function EventCircle({ icon: Icon, className }: { icon: LucideIcon; className?: string }) {
  return (
    <span aria-hidden="true" className={cn("grid size-7 shrink-0 place-items-center rounded-full", className ?? "bg-muted text-muted-foreground")}>
      <Icon className="size-3.5" />
    </span>
  );
}

/** One line of a timeline that is not a comment. */
export function EventRow({
  name,
  icon: Icon = Circle,
  special = false,
  circleClass,
  children,
}: {
  name: string;
  icon?: LucideIcon;
  special?: boolean;
  /** Token classes of the circle, when the event has a colour of its own. */
  circleClass?: string;
  children: ReactNode;
}) {
  return (
    <li data-name={`event ${name}`} className="flex items-start gap-2 py-2 pl-4 text-sm text-muted-foreground">
      <EventCircle icon={Icon} className={circleClass ?? (special ? "bg-issue-closed text-issue-closed-foreground" : undefined)} />
      <div className="min-w-0 flex-1 break-words">
        <span className="inline-flex flex-wrap items-center gap-1.5">{children}</span>
      </div>
    </li>
  );
}

function TimelineEvent({ entry, ws }: { entry: DbtPlanningTimelineEntry; ws: string }) {
  const event = entry.event ?? "unknown";
  const actor = personName(entry.actor);
  const special = event === "closed" && (entry.data?.reason ?? null) === "completed";
  // A text link, a webhook delivery and a merge on the host carry no person: no name in front.
  const nameless =
    entry.actor === null &&
    (event === "pull_request_linked" ||
      event === "pull_request_unlinked" ||
      (event === "closed" && (entry.data?.by_pull_request === true || entry.pull_request != null)));
  return (
    <EventRow name={event} icon={EVENT_ICONS[event]} special={special}>
      {nameless ? null : (
        <>
          <strong className="font-semibold text-foreground">{actor}</strong>{" "}
        </>
      )}
      <span>{eventSentence(entry, ws)}</span>{" "}
      <span>{timeAgo(entry.created_at)}</span>
    </EventRow>
  );
}
