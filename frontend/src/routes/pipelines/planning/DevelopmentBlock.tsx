import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { useQueries } from "@tanstack/react-query";
import { Check, Settings } from "lucide-react";
import type {
  DbtChangeRequestDto,
  DbtPlanningBranch,
  DbtPlanningIssueDetail,
  DbtPlanningPullRef,
  DbtPlanningPullState,
  DbtProjectDto,
} from "@/api/generated/model";
import { getDbtListChangeRequestsQueryOptions, useDbtListProjects } from "@/api/generated/dbt/dbt";
import {
  usePlanningLinkPullRequest,
  usePlanningRemoveBranch,
  usePlanningUnlinkPullRequest,
} from "@/api/planning";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { errorText } from "@/lib/errorText";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { cn } from "@/lib/utils";
import { BranchList } from "./BranchList";
import { CreateBranchDialog } from "./CreateBranchDialog";
import { PullRequestIcon } from "./IssueBadges";
import { deliveryText, planErrorMessage } from "./planUi";

const NO_GIT_CONNECTION = "No dbt project here has a GitHub connection, so no pull request can be linked.";
const NO_GIT_CONNECTION_AT_ALL =
  "No dbt project here has a GitHub connection, so no branch can be created and no pull request can be linked.";
const FROM_DESCRIPTION = "Linked by the description. Edit it to remove the link.";

function pullStateOf(cr: DbtChangeRequestDto): DbtPlanningPullState {
  if (cr.status === "merged") return "merged";
  if (cr.status === "closed") return "closed";
  return cr.draft ? "draft" : "open";
}

function Option({
  checked,
  disabled = false,
  onClick,
  children,
}: {
  checked: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={checked}
      disabled={disabled}
      onClick={onClick}
      className="flex w-full items-start gap-2 rounded-sm px-2 py-1.5 text-left text-sm enabled:hover:bg-accent disabled:opacity-70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
    >
      <Check
        aria-hidden="true"
        className={cn("mt-0.5 size-3.5 shrink-0", checked ? "opacity-100" : "invisible")}
      />
      <span className="min-w-0 flex-1">{children}</span>
    </button>
  );
}

export function DevelopmentBlock({ ws, issue }: { ws: string; issue: DbtPlanningIssueDetail }) {
  const can = useWorkspacePermission();
  const canCr = can("dbt:cr:read");
  const canLink = issue.viewer.can_link;
  const canEdit = issue.viewer.can_edit;
  const link = usePlanningLinkPullRequest(ws);
  const unlink = usePlanningUnlinkPullRequest(ws);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [error, setError] = useState<string | null>(null);
  const branches = canCr ? issue.branches : [];
  const branchProjects = issue.viewer.branch_projects;
  const [creating, setCreating] = useState(false);
  const section = useRef<HTMLElement>(null);
  const created = useRef(false);
  const removed = useRef<DbtPlanningBranch | null>(null);
  const removeFromIssue = usePlanningRemoveBranch(ws);
  // The "x" goes with its branch: once it has, the focus moves to what is left.
  useEffect(() => {
    const gone = removed.current;
    if (!gone || branches.some((b) => b.name === gone.name && b.project.id === gone.project.id)) return;
    removed.current = null;
    section.current?.querySelector<HTMLElement>("[data-branch-copy], [data-create-branch]")?.focus();
  });
  const projectsQ = useDbtListProjects(ws, {
    query: { retry: false, enabled: canCr && (canLink || branches.length > 0) },
  });
  const projects = projectsQ.data?.status === 200 ? projectsQ.data.data : [];
  const pullRequests = issue.pull_requests;
  const multipleProjects =
    new Set((pullRequests ?? []).map((pr) => pr.project.id)).size > 1 || projects.length > 1;
  const noConnection = canCr && canEdit && !canLink && (pullRequests?.length ?? 0) === 0;
  const count = issue.pull_requests_count;
  const nothingYet = canCr && pullRequests?.length === 0 && branches.length === 0;
  const busy = link.isPending || unlink.isPending;

  const run = async (action: () => Promise<unknown>, fallback: string) => {
    setError(null);
    try {
      await action();
      setOpen(false);
    } catch (e) {
      setError(planErrorMessage(e, fallback));
    }
  };

  const remove = (pr: DbtPlanningPullRef) =>
    void run(
      () => unlink.mutateAsync({ workspace: ws, n: issue.number, project: pr.project.id, cr: pr.number }),
      "Could not unlink the pull request.",
    );

  const add = (project: DbtProjectDto, cr: DbtChangeRequestDto) =>
    void run(
      () => link.mutateAsync({ workspace: ws, n: issue.number, project: project.id, cr: cr.number }),
      "Could not link the pull request.",
    );

  const removeBranch = async (branch: DbtPlanningBranch) => {
    setError(null);
    removed.current = branch;
    try {
      await removeFromIssue.mutateAsync({
        workspace: ws,
        n: issue.number,
        data: { project_id: branch.project.id, name: branch.name },
      });
    } catch (e) {
      removed.current = null;
      setError(planErrorMessage(e, "Could not remove the branch from this issue."));
    }
  };

  // A branch never stands in the way of another one; a linked pull request does.
  const canCreate = canCr && pullRequests?.length === 0 && issue.viewer.can_create_branch;
  const createButton = (
    <button
      type="button"
      data-create-branch=""
      onClick={() => {
        created.current = false;
        setCreating(true);
      }}
      className="justify-self-start rounded-sm text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      Create a branch
    </button>
  );

  const linkedKeys = new Set((pullRequests ?? []).map((pr) => `${pr.project.id}:${pr.number}`));
  const candidateQueries = useQueries({
    queries:
      canCr && canLink && open
        ? projects.map((project) =>
            getDbtListChangeRequestsQueryOptions(ws, project.id, { limit: 100 }, { query: { retry: false } }),
          )
        : [],
  });
  const term = search.trim().toLowerCase();
  const candidates = projects.flatMap((project, index) => {
    const q = candidateQueries[index];
    const page = q?.data?.status === 200 ? q.data.data : undefined;
    return (page?.items ?? [])
      .filter((cr) => !linkedKeys.has(`${project.id}:${cr.number}`))
      .filter((cr) => !term || `${cr.number} ${cr.title}`.toLowerCase().includes(term))
      .map((cr) => ({ project, cr }));
  });
  const loadingCandidates = projectsQ.isLoading || candidateQueries.some((q) => q.isLoading);
  const failures = [
    ...(projectsQ.isError ? [errorText(projectsQ.error, "Could not load dbt projects to link a pull request.")] : []),
    ...candidateQueries.flatMap((q) =>
      q.isError ? [errorText(q.error, "Could not load pull requests to link.")] : [],
    ),
  ].filter((message, index, all) => all.indexOf(message) === index);

  return (
    <section ref={section} data-name="Development" className="border-b border-border py-3 last:border-0">
      <div className="flex items-center justify-between text-xs font-semibold text-muted-foreground">
        <h2>Development</h2>
        {canCr && canLink && pullRequests !== null ? (
          <Popover open={open} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
              <IconButton aria-label="Edit development">
                <Settings aria-hidden="true" className="size-3.5" />
              </IconButton>
            </PopoverTrigger>
            <PopoverContent align="end" className="w-80 p-2">
              <Label htmlFor="dev-pr-search" className="sr-only">
                Search pull requests
              </Label>
              <Input
                id="dev-pr-search"
                aria-label="Search pull requests"
                placeholder="Search pull requests"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
              <div role="menu" className="mt-2 max-h-72 overflow-y-auto">
                {(pullRequests ?? []).length > 0 ? (
                  <p className="border-b border-border px-2 py-1.5 text-xs font-semibold text-muted-foreground">
                    Linked pull requests
                  </p>
                ) : null}
                {(pullRequests ?? []).map((pr) => (
                  <Option
                    key={`${pr.project.id}-${pr.number}`}
                    checked
                    disabled={pr.from_description || busy}
                    onClick={() => remove(pr)}
                  >
                    <span className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <PullRequestIcon state={pr.state} />
                      <span className="min-w-0 truncate">
                        #{pr.number} {pr.title}
                      </span>
                      {multipleProjects ? (
                        <span className="text-xs text-muted-foreground">{pr.project.name}</span>
                      ) : null}
                    </span>
                    {pr.from_description ? (
                      <span className="mt-1 block text-xs text-muted-foreground">{FROM_DESCRIPTION}</span>
                    ) : null}
                  </Option>
                ))}
                <p className="border-b border-border px-2 py-1.5 text-xs font-semibold text-muted-foreground">
                  Link a pull request
                </p>
                {failures.map((message) => (
                  <p key={message} role="alert" className="px-2 py-3 text-sm text-destructive">
                    {message}
                  </p>
                ))}
                {candidates.map(({ project, cr }) => (
                  <Option key={`${project.id}-${cr.number}`} checked={false} disabled={busy} onClick={() => add(project, cr)}>
                    <span className="flex min-w-0 items-center gap-1.5">
                      <PullRequestIcon state={pullStateOf(cr)} />
                      <span className="truncate">
                        #{cr.number} {cr.title}
                      </span>
                    </span>
                  </Option>
                ))}
                {!loadingCandidates && failures.length === 0 && candidates.length === 0 ? (
                  <p className="px-2 py-3 text-sm text-muted-foreground">Nothing to choose</p>
                ) : null}
              </div>
            </PopoverContent>
          </Popover>
        ) : null}
      </div>
      <div className="mt-2 grid gap-2 text-sm">
        {!canCr || pullRequests === null ? (
          count > 0 ? (
            <span className="text-muted-foreground">
              {count} linked pull request{count === 1 ? "" : "s"}
            </span>
          ) : (
            <span className="text-muted-foreground">No linked pull requests</span>
          )
        ) : pullRequests.length > 0 ? (
          <ul className="grid gap-2">
            {pullRequests.map((pr) => {
              const stage = deliveryText(pr);
              const title = pr.title.trim() || "Untitled pull request";
              const detail = [`#${pr.number}`, multipleProjects ? pr.project.name : null, stage]
                .filter(Boolean)
                .join(" · ");
              return (
                <li key={`${pr.project.id}-${pr.number}`} className="flex items-start gap-2">
                  <span className="mt-0.5 inline-flex shrink-0">
                    <PullRequestIcon state={pr.state} />
                  </span>
                  <div className="min-w-0 flex-1">
                    <Link
                      to={pr.href}
                      aria-label={`#${pr.number} ${title}`}
                      className="block break-words font-medium hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                    >
                      {title}
                    </Link>
                    <span className="mt-0.5 block break-words text-xs text-muted-foreground">{detail}</span>
                  </div>
                </li>
              );
            })}
          </ul>
        ) : noConnection ? (
          <p className="text-muted-foreground">
            {branchProjects?.length === 0 ? NO_GIT_CONNECTION_AT_ALL : NO_GIT_CONNECTION}
          </p>
        ) : nothingYet && canCreate ? (
          <p className="text-muted-foreground">{createButton} for this issue or link a pull request.</p>
        ) : branches.length === 0 ? (
          <p className="text-muted-foreground">No linked pull requests</p>
        ) : null}
        {branches.length > 0 ? (
          <BranchList
            ws={ws}
            issueKey={issue.key}
            branches={branches}
            projects={projects}
            showProject={projects.length > 1}
            onRemove={branchProjects ? (branch) => void removeBranch(branch) : undefined}
            removing={removeFromIssue.isPending}
          />
        ) : null}
        {branches.length > 0 && canCreate ? createButton : null}
        {error ? (
          <p role="alert" className="text-xs text-destructive">
            {error}
          </p>
        ) : null}
      </div>
      {creating ? (
        <CreateBranchDialog
          ws={ws}
          issueNumber={issue.number}
          projects={branchProjects ?? []}
          suggestedName={issue.viewer.branch_name ?? ""}
          onClose={() => setCreating(false)}
          onCreated={() => {
            created.current = true;
          }}
          onCloseAutoFocus={(event) => {
            // After a creation, land on the new branch: it is the last one of the list.
            if (!created.current) return;
            const made = [...(section.current?.querySelectorAll<HTMLElement>("[data-branch-copy]") ?? [])].at(-1);
            if (!made) return;
            event.preventDefault();
            made.focus();
          }}
        />
      ) : null}
    </section>
  );
}
