import { useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { GitPullRequest } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtListChangeRequests } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtChangeRequestStatus } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { ProjectPicker, useProjectScope } from "@/routes/dbt/deploy/useProjectScope";
import {
  CI_STATE_LABEL,
  CI_STATE_TONE,
  CR_STATUSES,
  CR_STATUS_LABEL,
  CR_STATUS_TONE,
  crLabel,
  crPath,
} from "@/routes/dbt/changes/crStatus";

const authorName = (cr: DbtChangeRequestDto) => cr.author.user?.display_name?.trim() || cr.author.host_login;

/** Count shown beside a tab: the server's answer for that status, capped by the page size. */
function useCount(ws: string, projectId: string, status: DbtChangeRequestStatus, mine: boolean, branch: string, enabled: boolean) {
  const q = useDbtListChangeRequests(
    ws,
    projectId,
    { status, limit: 100, ...(mine ? { mine: true } : {}), ...(branch ? { branch } : {}) },
    { query: { retry: false, enabled } },
  );
  const page = q.data?.status === 200 ? q.data.data : undefined;
  return { query: q, items: page?.items ?? [], count: page ? `${page.items.length}${page.next_cursor ? "+" : ""}` : "" };
}

/**
 * Changes: the change requests of a project with their CI state. The status tabs, "Mine" and the
 * branch filter live in the URL so a link keeps them; the numbers on the tabs come from the API.
 */
export default function ChangesPage() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  const scope = useProjectScope(ws);
  const projectId = scope.project?.id ?? "";
  const [params, setParams] = useSearchParams();
  const status = CR_STATUSES.find((s) => s === params.get("status")) ?? "open";
  const mine = params.get("mine") === "1";
  const branch = params.get("branch") ?? "";
  const [branchDraft, setBranchDraft] = useState(branch);
  const have = projectId !== "" && can("dbt:cr:read");

  const open = useCount(ws, projectId, "open", mine, branch, have);
  const merged = useCount(ws, projectId, "merged", mine, branch, have);
  const closed = useCount(ws, projectId, "closed", mine, branch, have);
  const current = { open, merged, closed }[status];
  const items = useMemo(() => current.items, [current.items]);

  const refused = [current.query.error, scope.error].find((e) => isForbidden(e));
  if (!can("dbt:cr:read") || refused) {
    return <Forbidden reason={refused ? refusalReason(refused, "You need the dbt:cr:read permission to see change requests.") : "You need the dbt:cr:read permission to see change requests."} />;
  }

  const set = (key: string, v: string | null) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (v) next.set(key, v);
        else next.delete(key);
        return next;
      },
      { replace: true },
    );
  const filtered = mine || branch !== "";
  const notReady = dbtErrorKind(current.query.error) === "not_implemented";

  return (
    <ListPageShell
      title="Changes"
      description="Change requests of the project: what is in review and how CI sees it."
      toolbar={<ProjectPicker projects={scope.projects} value={projectId} onChange={scope.setProject} />}
    >
      <ListStates
        isLoading={scope.isLoading}
        isError={scope.isError}
        error={scope.error}
        errorText="Could not load dbt projects."
        hasData={projectId !== ""}
        skeletonCols={5}
        empty={<EmptyState icon={GitPullRequest} title="No dbt project yet" description="Connect a Git repository in Develop, then its change requests show up here." />}
      >
        <div className="space-y-4">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <Tabs value={status} onValueChange={(v) => set("status", v === "open" ? null : v)}>
              <TabsList variant="underline" aria-label="Status">
                {CR_STATUSES.map((s) => (
                  <TabsTrigger key={s} value={s} data-testid={`changes-tab-${s}`} aria-controls={undefined /* no TabsContent: the list below is the panel, a dangling id fails axe */}>
                    {CR_STATUS_LABEL[s]}
                    <span className="ml-1.5 text-xs tabular-nums text-muted-foreground" data-testid={`changes-count-${s}`}>
                      {{ open, merged, closed }[s].count}
                    </span>
                  </TabsTrigger>
                ))}
              </TabsList>
            </Tabs>
            <form
              className="flex flex-wrap items-end gap-3"
              onSubmit={(e) => {
                e.preventDefault();
                set("branch", branchDraft.trim() || null);
              }}
            >
              <div className="flex items-center gap-2 pb-2">
                <Checkbox id="cr-mine" checked={mine} onCheckedChange={(v) => set("mine", v === true ? "1" : null)} />
                <Label htmlFor="cr-mine" className="font-normal">
                  Mine
                </Label>
              </div>
              <div className="space-y-1">
                <Label htmlFor="cr-branch" className="text-xs text-muted-foreground">
                  Branch
                </Label>
                <Input id="cr-branch" className="w-48 font-mono" placeholder="feature/…" value={branchDraft} onChange={(e) => setBranchDraft(e.target.value)} onBlur={() => set("branch", branchDraft.trim() || null)} />
              </div>
              {filtered ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    setBranchDraft("");
                    setParams((p) => { const n = new URLSearchParams(p); n.delete("mine"); n.delete("branch"); return n; }, { replace: true });
                  }}
                >
                  Clear filters
                </Button>
              ) : null}
            </form>
          </div>

          <ListStates
            isLoading={current.query.isLoading}
            isError={current.query.isError}
            error={notReady ? new Error("Change requests are not available on this server yet.") : current.query.error}
            errorText="Could not load change requests."
            hasData={items.length > 0}
            skeletonCols={5}
            empty={
              <EmptyState
                icon={GitPullRequest}
                title={filtered ? "No change request matches these filters" : `No ${CR_STATUS_LABEL[status].toLowerCase()} change requests`}
                description={filtered ? "Clear a filter to see more." : status === "open" ? "Create one from a branch in Develop. CI starts on it right away." : "They show up here once they are finished."}
              />
            }
          >
            <ScrollX>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Change request</TableHead>
                    <TableHead>Branch</TableHead>
                    <TableHead>Status</TableHead>
                    <TableHead>CI</TableHead>
                    <TableHead className="hidden min-[900px]:table-cell">Author</TableHead>
                    <TableHead className="hidden min-[900px]:table-cell">Updated</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {items.map((cr) => (
                    <TableRow key={cr.id} data-testid={`cr-row-${cr.number}`}>
                      <TableCell className="whitespace-normal">
                        <Link to={crPath(ws, projectId, cr.number)} className="rounded-sm text-sm font-medium underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                          <span className="font-mono text-xs text-muted-foreground">{crLabel(cr.number)}</span> {cr.title}
                        </Link>
                        {cr.draft ? <span className="ml-2 text-xs text-muted-foreground">Draft</span> : null}
                        {/* Below 900px the Author and Updated columns are hidden; the same facts sit under the title. */}
                        <p className="mt-0.5 text-xs text-muted-foreground min-[900px]:hidden" data-testid={`cr-meta-${cr.number}`}>
                          {authorName(cr)} · <RelativeTime iso={cr.updated_at} />
                        </p>
                      </TableCell>
                      <TableCell className="font-mono text-xs">
                        {cr.head_branch} → {cr.base_branch}
                      </TableCell>
                      <TableCell>
                        <StatusBadge tone={CR_STATUS_TONE[cr.status]}>{CR_STATUS_LABEL[cr.status]}</StatusBadge>
                      </TableCell>
                      <TableCell>
                        {cr.status === "open" ? <StatusBadge tone={CI_STATE_TONE[cr.ci.state]}>{CI_STATE_LABEL[cr.ci.state]}</StatusBadge> : <span className="text-muted-foreground">—</span>}
                      </TableCell>
                      <TableCell className="hidden text-sm min-[900px]:table-cell">{authorName(cr)}</TableCell>
                      <TableCell className="hidden text-sm min-[900px]:table-cell">
                        <RelativeTime iso={cr.updated_at} />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </ScrollX>
          </ListStates>
        </div>
      </ListStates>
    </ListPageShell>
  );
}
