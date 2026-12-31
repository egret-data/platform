import { useRef, useState } from "react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { Check, CircleDashed, GitPullRequest, Search, User, X } from "lucide-react";
import { ApiError } from "@/api/client";
import { usePullRequests } from "@/api/pullRequests";
import { useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtCiState, DbtPullRequest, DbtPullRequestPage, DbtPullRequestReview } from "@/api/generated/model";
import { CreateChangeRequestDialog } from "@/components/dbt/changes/CreateChangeRequestDialog";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { Button } from "@/components/ui/button";
import { EntityLink } from "@/components/ui/entity-link";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { timeAgo } from "@/lib/relativeTime";
import { cn } from "@/lib/utils";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { CI_STATE_LABEL, crLabel, crPath } from "@/routes/dbt/changes/crStatus";
import { isNarrowed, legacyQuery, withState } from "@/routes/dbt/changes/prSearch";
import { PullRequestIcon } from "@/routes/pipelines/planning/IssueBadges";
import { SearchBox } from "@/routes/pipelines/planning/SearchBox";
import { hasTerm, toggleTerm } from "@/routes/pipelines/planning/searchTerms";
import { issuePath } from "@/routes/pipelines/planning/planUi";
import { usePlanShortcuts } from "@/routes/pipelines/planning/usePlanShortcuts";
import { useSearch } from "@/routes/pipelines/planning/useSearch";

const READ_REASON = "You need the dbt:cr:read permission to see pull requests.";

const REVIEW_LABEL: Record<DbtPullRequestReview, string> = {
  required: "Review required",
  approved: "Approved",
  changes_requested: "Changes requested",
};

function badSearchTerm(error: unknown): string | null {
  if (!(error instanceof ApiError) || error.code !== "plan_search_invalid") return null;
  const body = error.body as { details?: { term?: unknown } } | undefined;
  return typeof body?.details?.term === "string" ? body.details.term : "";
}

/**
 * Pull requests of the whole workspace, searched with text. The search lives in the URL (`q`), and
 * an address from before the search box is read as the search it stands for.
 */
export default function ChangesPage() {
  const ws = useParams().workspace ?? "";
  const can = useWorkspacePermission();
  const [params] = useSearchParams();
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = projectsQ.data?.status === 200 ? projectsQ.data.data : [];

  if (!can("dbt:cr:read")) return <Forbidden reason={READ_REASON} />;
  // `?project=<id>` becomes `project:<name>`, so the name has to be known first.
  const oldProject = params.has("q") ? null : params.get("project");
  if (oldProject && projectsQ.isLoading) return null;
  const defaultQuery = legacyQuery(params, projects.find((p) => p.id === oldProject)?.name);
  return <PullRequestList ws={ws} defaultQuery={defaultQuery} severalProjects={projects.length > 1} noProject={projectsQ.isSuccess && projects.length === 0} />;
}

function PullRequestList({ ws, defaultQuery, severalProjects, noProject }: { ws: string; defaultQuery: string; severalProjects: boolean; noProject: boolean }) {
  const nav = useNavigate();
  // The first address decides: once `q` is written the old parameters no longer matter.
  const [fallback] = useState(defaultQuery);
  const { q, text, setText, commit } = useSearch(fallback);
  const list = usePullRequests(ws, q);
  const [creating, setCreating] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  usePlanShortcuts({ search: () => searchRef.current?.focus() });
  // Keep the last list on screen when a newer search is refused (spec 10.8).
  const [lastPages, setLastPages] = useState<{ ws: string; pages: DbtPullRequestPage[] } | null>(null);
  const currentPages = list.data?.pages;
  if (currentPages && (lastPages?.ws !== ws || lastPages.pages !== currentPages)) {
    setLastPages({ ws, pages: currentPages });
  }

  if (isForbidden(list.error)) return <Forbidden reason={refusalReason(list.error, READ_REASON)} />;

  const badTerm = badSearchTerm(list.error);
  const searchError =
    badTerm === null
      ? null
      : `${badTerm ? `"${badTerm}" is not` : "That is not"} a valid search filter. Use is:, review:, author:, project: or head:.`;
  const pages = currentPages ?? (badTerm !== null && lastPages?.ws === ws ? lastPages.pages : null) ?? [];
  const items = pages.flatMap((page) => page.items);
  const counts = pages[0];
  const showError = list.isError && badTerm === null;

  const apply = (next: string) => {
    setText(next);
    commit(next);
  };
  const mine = hasTerm(q, "author", "@me");
  const merged = hasTerm(q, "is", "merged");
  const closedTab = hasTerm(q, "is", "closed") || merged;
  const openTab = hasTerm(q, "is", "open");

  const empty =
    badTerm !== null ? (
      <div className="py-8" />
    ) : noProject ? (
      <EmptyState icon={GitPullRequest} title="No dbt project yet" description="Connect a Git repository in Develop, then its pull requests show up here." />
    ) : isNarrowed(q) || merged ? (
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
        icon={GitPullRequest}
        title={closedTab ? "No closed pull requests" : "No open pull requests"}
        description={closedTab ? "They show up here once they are finished." : "Create one from a branch. CI starts on it right away."}
      />
    );

  return (
    <ListPageShell
      title="Pull requests"
      inlineAction
      action={
        <Button type="button" size="sm" onClick={() => setCreating(true)}>
          New pull request
        </Button>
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
        <Button type="button" size="sm" variant={mine ? "secondary" : "outline"} aria-pressed={mine} onClick={() => apply(toggleTerm(q, "author", "@me"))}>
          <User aria-hidden="true" className="size-4" />
          Mine
        </Button>
      </div>

      <div className="rounded-md border border-border">
        <div className="flex flex-wrap items-center gap-5 rounded-t-md border-b border-border bg-muted px-4 py-3">
          <StateTab label="Open" count={counts?.open ?? 0} active={openTab} onClick={() => apply(withState(q, "open"))} />
          <StateTab label="Closed" count={counts?.closed ?? 0} active={closedTab} onClick={() => apply(withState(q, "closed"))} />
          {closedTab ? (
            <Button type="button" size="sm" className="ml-auto h-6" variant={merged ? "secondary" : "ghost"} aria-pressed={merged} onClick={() => apply(withState(q, merged ? "closed" : "merged"))}>
              Merged
            </Button>
          ) : null}
        </div>

        <div className={list.isLoading || showError || items.length === 0 ? "p-4" : undefined}>
          <ListStates
            isLoading={list.isLoading}
            isError={showError}
            error={list.error}
            errorText="Could not load pull requests."
            onRetry={() => void list.refetch()}
            hasData={items.length > 0}
            skeletonCols={3}
            empty={empty}
          >
            {items.map((pr) => (
              <PullRequestRow key={`${pr.project.id}-${pr.number}`} pr={pr} ws={ws} showProject={severalProjects} />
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

      {creating ? (
        <CreateChangeRequestDialog
          ws={ws}
          open
          onOpenChange={setCreating}
          onCreated={(cr, projectId) => {
            setCreating(false);
            nav(crPath(ws, projectId, cr.number));
          }}
        />
      ) : null}
    </ListPageShell>
  );
}

function StateTab({ label, count, active, onClick }: { label: string; count: number; active: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={onClick}
      className={cn(
        "inline-flex items-center gap-2 rounded-md text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
        active ? "font-semibold text-foreground" : "text-muted-foreground hover:text-foreground",
      )}
    >
      {label} <span className="rounded-full bg-secondary px-2 text-xs font-semibold leading-5 tabular-nums text-secondary-foreground">{count}</span>
    </button>
  );
}

function CiMark({ state }: { state: DbtCiState }) {
  const label = CI_STATE_LABEL[state];
  const bad = state === "failed" || state === "errored" || state === "cancelled";
  const Icon = state === "passed" ? Check : bad ? X : CircleDashed;
  return (
    <span role="img" aria-label={label} title={label} className="inline-flex align-text-bottom">
      <Icon aria-hidden="true" className={cn("size-3.5", state === "passed" ? "text-success" : bad ? "text-destructive" : "text-muted-foreground")} />
    </span>
  );
}

function PullRequestRow({ pr, ws, showProject }: { pr: DbtPullRequest; ws: string; showProject: boolean }) {
  const author = pr.author.user?.display_name?.trim() || pr.author.host_login;
  const when =
    pr.state === "merged"
      ? `by ${author} was merged`
      : pr.state === "closed"
        ? `by ${author} was closed`
        : `${author} opened ${timeAgo(pr.created_at)}`;
  const open = pr.state === "open" || pr.state === "draft";

  return (
    <div data-testid={`cr-row-${pr.number}`} className="flex gap-2 border-b border-border px-4 py-2.5 last:border-0 hover:bg-muted/40">
      <span className="pt-1">
        <PullRequestIcon state={pr.state} />
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
          <EntityLink to={crPath(ws, pr.project.id, pr.number)} className="min-w-0 break-words text-base leading-6">
            {pr.title}
          </EntityLink>
          {open && pr.ci !== "none" ? <CiMark state={pr.ci} /> : null}
        </div>
        <p className="mt-1 text-xs text-muted-foreground">
          <span className="tabular-nums">{crLabel(pr.number)}</span>
          {showProject ? ` · ${pr.project.name}` : ""}
          {` · ${when}`}
          {pr.state === "draft" ? " · Draft" : ""}
          {pr.review ? ` · ${REVIEW_LABEL[pr.review]}` : ""}
        </p>
      </div>
      {pr.issues?.length ? (
        <div className="flex max-w-40 shrink-0 flex-wrap items-center justify-end gap-x-2 text-xs">
          {pr.issues.map((issue) => (
            <EntityLink key={issue.number} to={issuePath(ws, issue.number)} title={issue.title} className="tabular-nums">
              {issue.key}
            </EntityLink>
          ))}
        </div>
      ) : null}
    </div>
  );
}
