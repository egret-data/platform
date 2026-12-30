import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { Milestone as MilestoneIcon, MoreHorizontal } from "lucide-react";
import { ApiError } from "@/api/client";
import {
  usePlanningDeleteMilestone,
  usePlanningMilestones,
  usePlanningUpdateMilestone,
} from "@/api/planning";
import type {
  DbtPlanningMilestone,
  DbtPlanningMilestoneState,
} from "@/api/generated/model";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { StatePage } from "@/components/layout/StatePage";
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { cn } from "@/lib/utils";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { MilestoneDialog } from "./MilestoneDialog";
import { NewIssueDialog } from "./NewIssueDialog";
import { toggleTerm } from "./searchTerms";
import { usePlanShortcuts } from "./usePlanShortcuts";
import {
  PLAN_READ_REASON,
  issuesPath,
  milestoneTitle,
  planErrorMessage,
} from "./planUi";

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

function parseDate(value: string): { y: number; m: number; d: number } | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return null;
  const y = Number(match[1]);
  const m = Number(match[2]);
  const d = Number(match[3]);
  if (m < 1 || m > 12 || d < 1 || d > 31) return null;
  return { y, m, d };
}

/** "Due by January 31" or "Past due by 3 days", judged in the person's own time zone. */
export function dueLine(due: string | null, now = new Date()): { text: string; overdue: boolean } | null {
  if (!due) return null;
  const parts = parseDate(due);
  if (!parts) return null;
  const today = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate());
  const date = Date.UTC(parts.y, parts.m - 1, parts.d);
  if (date < today) {
    const days = Math.round((today - date) / 86_400_000);
    return { overdue: true, text: `Past due by ${days} ${days === 1 ? "day" : "days"}` };
  }
  return { overdue: false, text: `Due by ${MONTHS[parts.m - 1]} ${parts.d}` };
}

function progressOf(milestone: DbtPlanningMilestone): number {
  const total = milestone.open_issues + milestone.closed_issues;
  return total === 0 ? 0 : Math.round((100 * milestone.closed_issues) / total);
}

function losingSentence(milestone: DbtPlanningMilestone): string {
  const count = milestone.open_issues + milestone.closed_issues;
  if (count === 0) return "No issues use this milestone. Its issues, if any, stay in the workspace.";
  return `${count} ${count === 1 ? "issue" : "issues"} will lose this milestone. Its issues stay in the workspace.`;
}

export default function MilestonesPage() {
  const ws = useParams().workspace ?? "";
  const can = useWorkspacePermission();
  const canRead = can("dbt:plan:read");
  const canWrite = can("dbt:plan:write");
  const [params, setParams] = useSearchParams();
  const state: DbtPlanningMilestoneState = params.get("state") === "closed" ? "closed" : "open";
  const milestonesQ = usePlanningMilestones(ws, state, canRead);
  const update = usePlanningUpdateMilestone(ws);
  const remove = usePlanningDeleteMilestone(ws);
  const [dialog, setDialog] = useState<{ milestone?: DbtPlanningMilestone } | null>(null);
  const [deleting, setDeleting] = useState<DbtPlanningMilestone | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [newIssueOpen, setNewIssueOpen] = useState(false);
  usePlanShortcuts({ newIssue: canRead && canWrite ? () => setNewIssueOpen(true) : undefined });

  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;

  if (isForbidden(milestonesQ.error)) {
    return <Forbidden reason={refusalReason(milestonesQ.error, PLAN_READ_REASON)} />;
  }

  const status = milestonesQ.error instanceof ApiError ? milestonesQ.error.status : undefined;
  const unavailable =
    status === 501 ||
    status === 404 ||
    (milestonesQ.error instanceof ApiError && milestonesQ.error.code === "not_implemented");
  if (unavailable && !milestonesQ.data) {
    return (
      <StatePage
        eyebrow="Milestones"
        title="Milestones aren't available yet"
        link={{ to: pipelinesPath(ws), label: "Open Pipelines" }}
      >
        <p>This server does not have the milestones API yet. Nothing on this page has changed.</p>
      </StatePage>
    );
  }

  const items = milestonesQ.data?.items ?? [];
  const openCount = milestonesQ.data?.open ?? 0;
  const closedCount = milestonesQ.data?.closed ?? 0;

  const pickState = (next: DbtPlanningMilestoneState) => {
    if (next === state) return;
    setParams((previous) => {
      const following = new URLSearchParams(previous);
      following.set("state", next);
      return following;
    });
  };

  const setClosed = async (milestone: DbtPlanningMilestone, closed: boolean) => {
    setError(null);
    try {
      await update.mutateAsync({ workspace: ws, milestone: milestone.id, data: { closed } });
    } catch (e) {
      setError(planErrorMessage(e, "Could not save the milestone. Try again."));
    }
  };

  const confirmDelete = async () => {
    if (!deleting || deleteBusy) return;
    setDeleteError(null);
    setDeleteBusy(true);
    try {
      await remove.mutateAsync({ workspace: ws, milestone: deleting.id });
      setDeleting(null);
    } catch (e) {
      setDeleteError(planErrorMessage(e, "Could not delete the milestone. Try again."));
    } finally {
      setDeleteBusy(false);
    }
  };

  const empty =
    state === "closed" ? (
      <EmptyState icon={MilestoneIcon} title="No closed milestones" />
    ) : (
      <EmptyState
        variant="dashed"
        icon={MilestoneIcon}
        title="No milestones yet"
        description="A milestone groups issues with a due date."
        action={
          canWrite ? (
            <Button type="button" size="sm" onClick={() => setDialog({})}>
              New milestone
            </Button>
          ) : undefined
        }
      />
    );

  return (
    <ListPageShell
      title="Milestones"
      inlineAction
      action={
        canWrite ? (
          <Button type="button" size="sm" onClick={() => setDialog({})}>
            New milestone
          </Button>
        ) : undefined
      }
    >
      <div className="mb-3 flex flex-wrap items-center gap-5">
        <StateTab label="Open" count={openCount} active={state === "open"} onClick={() => pickState("open")} />
        <StateTab label="Closed" count={closedCount} active={state === "closed"} onClick={() => pickState("closed")} />
      </div>
      {error ? (
        <Alert variant="destructive" className="mb-3">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      <div className="rounded-md border border-border">
        <ListStates
          isLoading={milestonesQ.isLoading}
          isError={milestonesQ.isError}
          error={milestonesQ.error}
          errorText="Could not load milestones."
          onRetry={() => void milestonesQ.refetch()}
          hasData={items.length > 0}
          skeletonCols={3}
          empty={empty}
        >
          <ul className="grid">
            {items.map((milestone) => {
              const title = milestoneTitle(milestone);
              const due = dueLine(milestone.due_date);
              const percent = progressOf(milestone);
              return (
                <li
                  key={milestone.id}
                  data-name={`milestone ${title}`}
                  className="flex flex-wrap items-center gap-4 border-b border-border px-4 py-4 last:border-0"
                >
                  <span className="min-w-40 flex-1">
                    <Link
                      to={`${issuesPath(ws)}?q=${encodeURIComponent(toggleTerm("is:open", "milestone", title))}`}
                      className="text-lg font-medium hover:text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                    >
                      {title}
                    </Link>
                    {due ? (
                      <p className={cn("mt-1 text-xs", due.overdue ? "font-medium text-destructive" : "text-muted-foreground")}>
                        {due.text}
                      </p>
                    ) : null}
                    {milestone.description ? (
                      <p className="mt-1 break-words text-sm text-muted-foreground">{milestone.description}</p>
                    ) : null}
                  </span>
                  <span className="grid w-full gap-1.5 text-xs text-muted-foreground sm:w-64">
                    <span
                      role="progressbar"
                      aria-label={`${title} progress`}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={percent}
                      className="h-2 overflow-hidden rounded-full bg-secondary"
                    >
                      <span className="block h-full bg-success" style={{ width: `${percent}%` }} />
                    </span>
                    <span>
                      <b className="font-semibold text-foreground">{percent}%</b> complete ·{" "}
                      <b className="font-semibold text-foreground">{milestone.open_issues}</b> open ·{" "}
                      <b className="font-semibold text-foreground">{milestone.closed_issues}</b> closed
                    </span>
                  </span>
                  {canWrite ? (
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <IconButton aria-label={`More actions for ${title}`}>
                          <MoreHorizontal aria-hidden="true" className="size-4" />
                        </IconButton>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end">
                        <DropdownMenuItem onSelect={() => setDialog({ milestone })}>Edit</DropdownMenuItem>
                        {milestone.closed ? (
                          <DropdownMenuItem onSelect={() => void setClosed(milestone, false)}>Reopen</DropdownMenuItem>
                        ) : (
                          <DropdownMenuItem onSelect={() => void setClosed(milestone, true)}>Close</DropdownMenuItem>
                        )}
                        <DropdownMenuItem
                          onSelect={() => {
                            setDeleteError(null);
                            setDeleting(milestone);
                          }}
                        >
                          Delete
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </ListStates>
      </div>

      {dialog ? (
        <MilestoneDialog
          key={dialog.milestone?.id ?? "new"}
          ws={ws}
          milestone={dialog.milestone}
          onOpenChange={(open) => !open && setDialog(null)}
        />
      ) : null}
      {newIssueOpen ? <NewIssueDialog ws={ws} onOpenChange={(open) => !open && setNewIssueOpen(false)} /> : null}

      <AlertDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDeleting(null);
            setDeleteError(null);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {deleting ? milestoneTitle(deleting) : "milestone"}?</AlertDialogTitle>
            <AlertDialogDescription>{deleting ? losingSentence(deleting) : ""}</AlertDialogDescription>
          </AlertDialogHeader>
          {deleteError ? (
            <Alert variant="destructive">
              <AlertDescription>{deleteError}</AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
              disabled={deleteBusy}
              onClick={(event) => {
                event.preventDefault();
                void confirmDelete();
              }}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </ListPageShell>
  );
}

function StateTab({
  label,
  count,
  active,
  onClick,
}: {
  label: string;
  count: number;
  active: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      data-name={`state ${label}`}
      aria-pressed={active}
      onClick={onClick}
      className={cn(
        "inline-flex items-center gap-2 rounded-md text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
        active ? "font-semibold text-foreground" : "text-muted-foreground hover:text-foreground",
      )}
    >
      {label}{" "}
      <span className="rounded-full bg-secondary px-2 text-xs font-semibold leading-5 tabular-nums text-secondary-foreground">
        {count}
      </span>
    </button>
  );
}
