import { useRef, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { CircleDot, MessageSquare, Search, User } from "lucide-react";
import { ApiError } from "@/api/client";
import {
  usePlanningIssues,
  usePlanningLabels,
  usePlanningMilestones,
  usePlanningPeople,
} from "@/api/planning";
import type { DbtPlanningIssue, DbtPlanningIssuePage } from "@/api/generated/model";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { StatePage } from "@/components/layout/StatePage";
import { Button } from "@/components/ui/button";
import { EntityLink } from "@/components/ui/entity-link";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { timeAgo } from "@/lib/relativeTime";
import { cn } from "@/lib/utils";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import {
  LabelChip,
  PersonAvatar,
  PullRequestIcon,
  StateIcon,
  SubIssueProgress,
  TypeBadge,
} from "./IssueBadges";
import { FilterMenus } from "./FilterMenus";
import { LabelsDialog } from "./LabelsDialog";
import { NewIssueDialog } from "./NewIssueDialog";
import { SearchBox } from "./SearchBox";
import { hasTerm, toggleTerm } from "./searchTerms";
import { usePlanShortcuts } from "./usePlanShortcuts";
import { useSearch } from "./useSearch";
import { PLAN_READ_REASON, REASON_LABEL, deliveryText, issuePath } from "./planUi";

type TabState = "open" | "closed";

function badSearchTerm(error: unknown): string | null {
  if (!(error instanceof ApiError) || error.code !== "plan_search_invalid") return null;
  const body = error.body as { details?: { term?: unknown } } | undefined;
  return typeof body?.details?.term === "string" ? body.details.term : "";
}

export default function IssuesPage() {
  const ws = useParams().workspace ?? "";
  const can = useWorkspacePermission();
  const canRead = can("dbt:plan:read");
  const canWrite = can("dbt:plan:write");
  const { q, text, setText, commit } = useSearch();
  const list = usePlanningIssues(ws, q, canRead);
  const labelsQ = usePlanningLabels(ws, canRead);
  const milestonesQ = usePlanningMilestones(ws, "all", canRead);
  const peopleQ = usePlanningPeople(ws, "", canRead);
  const [newOpen, setNewOpen] = useState(false);
  const [labelsOpen, setLabelsOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  usePlanShortcuts({
    newIssue: canRead && canWrite ? () => setNewOpen(true) : undefined,
    search: canRead ? () => searchRef.current?.focus() : undefined,
  });
  // Keep the last list on screen when a newer search is refused (spec 10.8).
  const [lastPages, setLastPages] = useState<{ ws: string; pages: DbtPlanningIssuePage[] } | null>(null);
  const currentPages = list.data?.pages;
  if (currentPages && (lastPages?.ws !== ws || lastPages.pages !== currentPages)) {
    setLastPages({ ws, pages: currentPages });
  }

  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;

  if (isForbidden(list.error)) {
    return <Forbidden reason={refusalReason(list.error, PLAN_READ_REASON)} />;
  }

  const status = list.error instanceof ApiError ? list.error.status : undefined;
  const unavailable =
    status === 501 ||
    status === 404 ||
    (list.error instanceof ApiError && list.error.code === "not_implemented");
  if (unavailable && !list.data) {
    return (
      <StatePage eyebrow="Issues" title="Issues aren't available yet" link={{ to: pipelinesPath(ws), label: "Open Pipelines" }}>
        <p>This server does not have the issues API yet. Nothing on this page has changed.</p>
      </StatePage>
    );
  }

  const badTerm = badSearchTerm(list.error);
  const searchError =
    badTerm === null
      ? null
      : badTerm
        ? `"${badTerm}" is not a valid search filter. Pick a value from a filter menu.`
        : "That is not a valid search filter. Pick a value from a filter menu.";
  const pages = currentPages ?? (badTerm !== null && lastPages?.ws === ws ? lastPages.pages : null) ?? [];
  const items = pages.flatMap((page) => page.items);
  const counts = pages[0];
  const showError = list.isError && badTerm === null;
  const hasIssues = ((counts?.open ?? 0) + (counts?.closed ?? 0)) > 0;

  const apply = (next: string) => {
    setText(next);
    commit(next);
  };
  const pickState = (state: TabState) => {
    if (hasTerm(q, "is", state)) return;
    apply(toggleTerm(q, "is", state));
  };
  const assignedToMe = hasTerm(q, "assignee", "@me");

  const empty =
    badTerm !== null ? (
      <div className="py-8" />
    ) : hasIssues ? (
      <EmptyState
        icon={Search}
        title="No results"
        action={
          <Button type="button" variant="link" size="sm" onClick={() => apply("is:open")}>
            Clear filters
          </Button>
        }
      />
    ) : (
      <EmptyState
        variant="dashed"
        icon={CircleDot}
        title="Plan your first piece of work"
        description="Create an issue to track a bug, a feature or a task."
        action={
          canWrite ? (
            <Button type="button" size="sm" onClick={() => setNewOpen(true)}>
              New issue
            </Button>
          ) : undefined
        }
      />
    );

  const stateOnly = list.isLoading || showError || items.length === 0;

  return (
    <ListPageShell
      title="Issues"
      inlineAction
      action={
        canWrite ? (
          <Button type="button" size="sm" onClick={() => setNewOpen(true)}>
            New issue
          </Button>
        ) : undefined
      }
    >
      <div className="mb-4 flex flex-wrap items-center gap-2">
        <SearchBox
          inputRef={searchRef}
          value={text}
          onChange={setText}
          onSubmit={() => commit(text)}
          onClear={() => {
            setText("");
            commit("");
          }}
          error={searchError}
        />
        <Button
          type="button"
          size="sm"
          variant={assignedToMe ? "secondary" : "outline"}
          aria-pressed={assignedToMe}
          onClick={() => apply(toggleTerm(q, "assignee", "@me"))}
        >
          <User aria-hidden="true" className="size-4" />
          Assigned to me
        </Button>
      </div>

      <div className="rounded-md border border-border">
        <div className="flex flex-wrap items-center gap-x-5 gap-y-2 rounded-t-md border-b border-border bg-muted px-4 py-3">
          <div className="flex flex-wrap items-center gap-5">
            <StateTab label="Open" count={counts?.open ?? 0} active={hasTerm(q, "is", "open")} onClick={() => pickState("open")} />
            <StateTab
              label="Closed"
              count={counts?.closed ?? 0}
              active={hasTerm(q, "is", "closed")}
              onClick={() => pickState("closed")}
            />
          </div>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground sm:ml-auto">
            <FilterMenus
              ws={ws}
              q={q}
              onChange={apply}
              labels={labelsQ.data?.items ?? []}
              milestones={milestonesQ.data?.items ?? []}
              people={peopleQ.data?.people ?? []}
              onEditLabels={canWrite ? () => setLabelsOpen(true) : undefined}
            />
          </div>
        </div>

        <div className={stateOnly ? "p-4" : undefined}>
          <ListStates
            isLoading={list.isLoading}
            isError={showError}
            error={list.error}
            errorText="Could not load issues."
            onRetry={() => void list.refetch()}
            hasData={items.length > 0}
            skeletonCols={3}
            empty={empty}
          >
            {items.map((issue) => (
              <IssueRow key={issue.number} issue={issue} ws={ws} onLabel={(name) => apply(toggleTerm(q, "label", name, true))} />
            ))}
            {badTerm === null && list.hasNextPage ? (
              <div className="flex justify-center border-t border-border p-3">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={list.isFetchingNextPage}
                  title={list.isFetchingNextPage ? "Loading the next page…" : undefined}
                  onClick={() => void list.fetchNextPage()}
                >
                  Show more
                </Button>
              </div>
            ) : null}
          </ListStates>
        </div>
      </div>

      {newOpen ? <NewIssueDialog ws={ws} onOpenChange={(open) => !open && setNewOpen(false)} /> : null}
      {labelsOpen ? <LabelsDialog ws={ws} onOpenChange={(open) => !open && setLabelsOpen(false)} /> : null}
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

/** What the one icon of a row says for all its linked pull requests: only what is true of each. */
function iconName(prs: NonNullable<DbtPlanningIssue["pull_requests"]>) {
  const first = prs[0]!;
  if (prs.some((p) => p.state !== first.state)) return { name: `${prs.length} pull requests` };
  const delivery = deliveryText(first);
  return { delivery: prs.every((p) => deliveryText(p) === delivery) ? delivery : undefined };
}

function IssueRow({
  issue,
  ws,
  onLabel,
}: {
  issue: DbtPlanningIssue;
  ws: string;
  onLabel: (name: string) => void;
}) {
  const author = issue.author?.display_name?.trim() || "Deleted user";
  const closed = issue.state === "closed" || issue.status === "done";
  const reason =
    closed && issue.close_reason && issue.close_reason !== "completed" ? ` as ${REASON_LABEL[issue.close_reason]}` : "";
  const meta = closed ? `by ${author} was closed${reason}` : `${author} opened ${timeAgo(issue.created_at)}`;
  const prs = issue.pull_requests;

  return (
    <div
      data-name={`issue ${issue.key}`}
      className="flex gap-2 border-b border-border px-4 py-2.5 last:border-0 hover:bg-muted/40"
    >
      <span className="pt-1">
        <StateIcon issue={issue} />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
          <EntityLink to={issuePath(ws, issue.number)} className="min-w-0 break-words text-base leading-6">
            {issue.title}
          </EntityLink>
          <SubIssueProgress counts={issue.sub_issues} />
          <TypeBadge type={issue.type} />
          {issue.labels.map((label) => (
            <button
              key={label.id}
              type="button"
              aria-label={`Filter by label ${label.name}`}
              onClick={() => onLabel(label.name)}
              className="rounded-full hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
            >
              <LabelChip label={label} />
            </button>
          ))}
        </div>
        <p className="mt-1 text-xs text-muted-foreground">
          <span className="tabular-nums">{issue.key}</span>
          {` · ${meta}`}
          {issue.milestone ? ` · ${issue.milestone.title}` : ""}
        </p>
      </div>
      <div className="hidden shrink-0 items-center gap-3 text-xs text-muted-foreground sm:flex">
        <span className="flex w-8 justify-start">
          {prs === null ? (
            issue.pull_requests_count > 0 ? (
              <span title="Linked pull requests" className="whitespace-nowrap">
                {issue.pull_requests_count} linked pull request{issue.pull_requests_count === 1 ? "" : "s"}
              </span>
            ) : null
          ) : prs.length > 0 ? (
            <Link
              to={prs[0]!.href}
              title="Linked pull requests"
              className="inline-flex items-center gap-1 hover:underline"
            >
              <PullRequestIcon state={prs[0]!.state} {...iconName(prs)} />
              <span className="tabular-nums">{prs.length}</span>
            </Link>
          ) : null}
        </span>
        <span className="flex w-8 justify-start">
          {issue.comments_count > 0 ? (
            <span className="inline-flex items-center gap-1" title="Comments">
              <MessageSquare aria-hidden="true" className="h-3.5 w-3.5" />
              <span aria-hidden="true" className="tabular-nums">
                {issue.comments_count}
              </span>
              <span className="sr-only">
                {issue.comments_count} comment{issue.comments_count === 1 ? "" : "s"}
              </span>
            </span>
          ) : null}
        </span>
        <span className="flex items-center justify-end -space-x-1.5">
          {issue.assignees.map((person) => (
            <PersonAvatar key={person.id} person={person} className="ring-2 ring-background" />
          ))}
        </span>
      </div>
    </div>
  );
}
