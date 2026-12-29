import { useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { AlertTriangle, CalendarClock, Plus, RefreshCw, Rocket, Undo2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtListDeployments, useDbtListEnvironments, useDbtListReleases } from "@/api/generated/dbt/dbt";
import type { DbtDeploymentStatus, DbtEnvironmentDto, DbtListDeploymentsParams } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { CreateReleaseDialog } from "@/routes/dbt/deploy/CreateReleaseDialog";
import { DeployReleaseDialog } from "@/routes/dbt/deploy/DeployReleaseDialog";
import { RedeployDialog } from "@/routes/dbt/deploy/RedeployDialog";
import { RedeployScheduleDialog } from "@/routes/dbt/deploy/RedeployScheduleDialog";
import { ProjectPicker, useProjectScope } from "@/routes/dbt/deploy/useProjectScope";
import {
  DEPLOYMENT_STATUSES,
  DEPLOYMENT_STATUS_LABEL,
  DEPLOYMENT_STATUS_TONE,
  RUNNING_HEAD,
  RUNNING_HEAD_HINT,
  latestByEnvironment,
  personName,
  policySummary,
  statusDetail,
  releaseLabel,
} from "@/routes/dbt/deploy/deployStatus";

const ALL = "all";
const notReady = (e: unknown, what: string) =>
  dbtErrorKind(e) === "not_implemented" ? new Error(`${what} are not available on this server yet.`) : e;

/**
 * Deploy: what each environment runs, the releases to choose from, and the deployments that put
 * them there. `dbt:release:read` sees it; `dbt:deploy` starts, rolls back, approves and cancels.
 */
export default function DeployPage() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  const canDeploy = can("dbt:deploy");
  const canCreate = can("dbt:release:create");
  const scope = useProjectScope(ws);
  const projectId = scope.project?.id ?? "";
  const [params, setParams] = useSearchParams();
  const envFilter = params.get("env") ?? ALL;
  const statusParam = params.get("status");
  const statusFilter = DEPLOYMENT_STATUSES.find((s) => s === statusParam) ?? ALL;
  const [dialog, setDialog] = useState<{ kind: "promote" | "rollback"; env?: string; release?: string } | null>(null);
  const [creating, setCreating] = useState(false);
  const [redeploying, setRedeploying] = useState<DbtEnvironmentDto | null>(null);
  const [scheduling, setScheduling] = useState<DbtEnvironmentDto | null>(null);

  const have = projectId !== "";
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: have && can("dbt:environment:read") } });
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: have } });
  const depParams: DbtListDeploymentsParams = {
    limit: 50,
    ...(envFilter !== ALL ? { environment: envFilter } : {}),
    ...(statusFilter !== ALL ? { status: [statusFilter as DbtDeploymentStatus] } : {}),
  };
  const depQuery = useDbtListDeployments(ws, projectId, depParams, { query: { retry: false, enabled: have } });
  // The newest deployment per environment comes from an unfiltered read, so a filter does not blank the table above.
  const latestQuery = useDbtListDeployments(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: have } });

  const envs = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const deployments = useMemo(() => (depQuery.data?.status === 200 ? depQuery.data.data.items : []), [depQuery.data]);
  const latestAll = useMemo(() => (latestQuery.data?.status === 200 ? latestQuery.data.data.items : []), [latestQuery.data]);
  const latest = useMemo(() => latestByEnvironment(latestAll), [latestAll]);
  const envName = (id: string) => envs.find((e) => e.id === id)?.name ?? id.slice(0, 8);
  const dep = (id: string) => `${projectId}/deployments/${id}`;

  const refused = [relQuery.error, scope.error].find((e) => isForbidden(e));
  if (refused) return <Forbidden reason={refusalReason(refused, "You need the dbt:release:read permission to see deployments.")} />;

  const setFilter = (key: "env" | "status", v: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (v === ALL) next.delete(key);
        else next.set(key, v);
        return next;
      },
      { replace: true },
    );

  const noReleases = !relQuery.isLoading && releases.length === 0;
  const noEnvAccess = envs.length > 0 && envs.every((e) => e.viewer_can?.request === false);
  const deployDisabled = noReleases ? "There is no release to deploy yet." : envs.length === 0 ? "Create an environment first." : noEnvAccess ? "You are not on the deploy access list of any environment." : undefined;
  const deployButton = canDeploy ? (
    <Button size="sm" disabled={deployDisabled !== undefined} title={deployDisabled} onClick={() => setDialog({ kind: "promote" })}>
      <Rocket className="mr-1 h-4 w-4" /> Deploy release…
    </Button>
  ) : null;

  return (
    <ListPageShell
      title="Deploy"
      description="Which release each environment runs, and how it got there."
      toolbar={<ProjectPicker projects={scope.projects} value={projectId} onChange={scope.setProject} />}
      action={deployButton}
    >
      <ListStates
        isLoading={scope.isLoading}
        isError={scope.isError}
        error={notReady(scope.error, "Projects")}
        errorText="Could not load dbt projects."
        hasData={have}
        skeletonCols={5}
        empty={<EmptyState icon={Rocket} title="No dbt project yet" description="Connect a Git repository in Develop, then its releases show up here." />}
      >
        <div className="space-y-8">
          <section aria-labelledby="deploy-envs" className="space-y-2">
            <h2 id="deploy-envs" className="text-base font-semibold">
              Environments
            </h2>
            <ListStates
              isLoading={envQuery.isLoading}
              isError={envQuery.isError}
              error={notReady(envQuery.error, "Environments")}
              errorText="Could not load environments."
              hasData={envs.length > 0}
              skeletonCols={5}
              empty={
                <EmptyState
                  icon={Rocket}
                  title="No environments yet"
                  description={
                    can("dbt:environment:read")
                      ? "Create a staging or production environment in Project settings."
                      : "You need the dbt:environment:read permission to see environments."
                  }
                />
              }
            >
              <ScrollX>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Environment</TableHead>
                      <TableHead>Release</TableHead>
                      <TableHead>Latest deployment</TableHead>
                      <TableHead>Policy</TableHead>
                      {canDeploy ? <TableHead className="w-px whitespace-nowrap"><span className="sr-only">Actions</span></TableHead> : null}
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {envs.map((e) => {
                      const last = latest.get(e.id);
                      const rollbackTo = last?.status === "active" ? (last.from_release_id ?? undefined) : undefined;
                      return (
                        <TableRow key={e.id}>
                          <TableCell className="font-medium">
                            {e.name} <Badge variant={e.deployment_type === "production" ? "default" : "secondary"}>{e.deployment_type}</Badge>
                          </TableCell>
                          <TableCell>
                            {e.release_id ? (
                              <span className="font-mono text-xs">{releaseLabel(releases, e.release_id)}</span>
                            ) : (
                              <span className="inline-flex items-center gap-1 text-sm text-foreground">
                                <AlertTriangle aria-hidden="true" className="h-4 w-4" /> {RUNNING_HEAD}
                                <span className="text-xs font-normal text-muted-foreground">{RUNNING_HEAD_HINT}</span>
                              </span>
                            )}
                          </TableCell>
                          <TableCell className="text-sm whitespace-normal">
                            {last ? (
                              <span className="inline-flex flex-wrap items-center gap-2">
                                <Link to={dep(last.id)} className="underline-offset-2 hover:underline">
                                  <StatusBadge tone={DEPLOYMENT_STATUS_TONE[last.status]}>{DEPLOYMENT_STATUS_LABEL[last.status]}</StatusBadge>
                                </Link>
                                <RelativeTime iso={last.updated_at} />
                                {statusDetail(last) ? <span className="basis-full text-muted-foreground">{statusDetail(last)}</span> : null}
                              </span>
                            ) : (
                              <span className="text-muted-foreground">None yet</span>
                            )}
                          </TableCell>
                          <TableCell className="text-sm whitespace-normal">{policySummary(e.promotion_policy, envs)}</TableCell>
                          {canDeploy ? (
                            <TableCell className="whitespace-nowrap">
                              <div className="flex justify-end gap-1">
                                {e.has_redeploy_schedule || (e.wap?.enabled && e.release_id) ? (
                                  <span className="flex items-center gap-0.5">
                                    {e.wap?.enabled && e.release_id ? (
                                      <Button
                                        variant="ghost"
                                        size="sm"
                                        className="shrink-0"
                                        disabled={e.viewer_can?.request === false}
                                        title={
                                          e.viewer_can?.request === false
                                            ? `You are not on the access list of ${e.name} for requesting deployments.`
                                            : `Run ${releaseLabel(releases, e.release_id)} again through the audit`
                                        }
                                        aria-label={`Run the current release again in ${e.name}`}
                                        onClick={() => setRedeploying(e)}
                                      >
                                        <RefreshCw className="mr-1 h-4 w-4" /> Run again
                                      </Button>
                                    ) : null}
                                    <Button
                                      variant="ghost"
                                      size="sm"
                                      className="shrink-0"
                                      aria-label={`Schedule running the current release again in ${e.name}`}
                                      title={`Schedule running ${releaseLabel(releases, e.release_id)} again`}
                                      onClick={() => setScheduling(e)}
                                    >
                                      <CalendarClock className="mr-1 h-4 w-4" /> Schedule
                                    </Button>
                                  </span>
                                ) : null}
                                <Button
                                  variant="ghost"
                                  size="sm"
                                  className="shrink-0"
                                  disabled={!e.release_id || e.viewer_can?.rollback === false}
                                  title={
                                    e.viewer_can?.rollback === false
                                      ? `You are not on the access list of ${e.name} for rolling back.`
                                      : e.release_id
                                        ? undefined
                                        : "No release is pinned, so there is nothing to roll back."
                                  }
                                  aria-label={`Roll back ${e.name}`}
                                  onClick={() => setDialog({ kind: "rollback", env: e.id, release: rollbackTo })}
                                >
                                  <Undo2 className="mr-1 h-4 w-4" /> Roll back
                                </Button>
                              </div>
                            </TableCell>
                          ) : null}
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              </ScrollX>
            </ListStates>
          </section>

          <section aria-labelledby="deploy-releases" className="space-y-2">
            <div className="flex items-center justify-between gap-3">
              <h2 id="deploy-releases" className="text-base font-semibold">
                Releases
              </h2>
              {canCreate ? (
                <Button variant="outline" size="sm" onClick={() => setCreating(true)}>
                  <Plus className="mr-1 h-4 w-4" /> Create release
                </Button>
              ) : null}
            </div>
            <ListStates
              isLoading={relQuery.isLoading}
              isError={relQuery.isError}
              error={notReady(relQuery.error, "Releases")}
              errorText="Could not load releases."
              hasData={releases.length > 0}
              skeletonCols={5}
              empty={<EmptyState icon={Rocket} title="No releases yet" description={canCreate ? "Create one from a commit SHA, then deploy it to an environment." : "A release is built from a commit. Ask someone who can create releases."} />}
            >
              <ScrollX>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Release</TableHead>
                      <TableHead>Commit</TableHead>
                      <TableHead>Running in</TableHead>
                      <TableHead>Source</TableHead>
                      <TableHead>Created</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {releases.map((r) => (
                      <TableRow key={r.id}>
                        <TableCell className="font-medium">{r.label}</TableCell>
                        <TableCell className="font-mono text-xs">{r.sha.slice(0, 7)}</TableCell>
                        <TableCell className="text-sm">{r.running_in.length > 0 ? r.running_in.map((x) => x.name).join(", ") : "—"}</TableCell>
                        <TableCell className="text-sm">{r.source === "ci" ? "CI" : "Manual"}</TableCell>
                        <TableCell className="text-sm">
                          <RelativeTime iso={r.created_at} />
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </ScrollX>
            </ListStates>
          </section>

          <section aria-labelledby="deploy-history" className="space-y-2">
            <h2 id="deploy-history" className="text-base font-semibold">
              Deployments
            </h2>
            <div className="flex flex-wrap items-end gap-3">
              {envs.length > 0 ? (
                <div className="space-y-1">
                  <Label htmlFor="dep-env" className="text-xs text-muted-foreground">
                    Environment
                  </Label>
                  <Select value={envFilter} onValueChange={(v) => v && setFilter("env", v)}>
                    <SelectTrigger id="dep-env" className="w-44">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={ALL}>All environments</SelectItem>
                      {envs.map((e) => (
                        <SelectItem key={e.id} value={e.id}>
                          {e.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              ) : null}
              <div className="space-y-1">
                <Label htmlFor="dep-status" className="text-xs text-muted-foreground">
                  Status
                </Label>
                <Select value={statusFilter} onValueChange={(v) => v && setFilter("status", v)}>
                  <SelectTrigger id="dep-status" className="w-52">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL}>All statuses</SelectItem>
                    {DEPLOYMENT_STATUSES.map((s) => (
                      <SelectItem key={s} value={s}>
                        {DEPLOYMENT_STATUS_LABEL[s]}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              {envFilter !== ALL || statusFilter !== ALL ? (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setParams((p) => { const n = new URLSearchParams(p); n.delete("env"); n.delete("status"); return n; }, { replace: true })}
                >
                  Clear filters
                </Button>
              ) : null}
            </div>
            <ListStates
              isLoading={depQuery.isLoading}
              isError={depQuery.isError}
              error={notReady(depQuery.error, "Deployments")}
              errorText="Could not load deployments."
              hasData={deployments.length > 0}
              skeletonCols={3}
              empty={
                <EmptyState
                  icon={Rocket}
                  title={envFilter !== ALL || statusFilter !== ALL ? "No deployment matches these filters" : "No deployments yet"}
                  description={envFilter !== ALL || statusFilter !== ALL ? "Clear a filter to see more." : "Deploy a release to an environment to see it here."}
                />
              }
            >
              <ScrollX>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Deployment</TableHead>
                      <TableHead>Status</TableHead>
                      <TableHead>Requested by</TableHead>
                      <TableHead>Updated</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {deployments.map((d) => (
                      <TableRow key={d.id}>
                        <TableCell>
                          <Link to={dep(d.id)} className="rounded-sm text-sm font-medium underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                            {envName(d.environment_id)}:{" "}
                            <span className="font-mono text-xs">
                              {d.from_release_id ? `${releaseLabel(releases, d.from_release_id)} → ` : ""}
                              {releaseLabel(releases, d.release_id)}
                            </span>
                          </Link>{" "}
                          <Badge variant="outline">
                            {d.kind === "rollback" ? "Rollback" : d.kind === "redeploy" ? `Rerun of ${releaseLabel(releases, d.release_id)}` : "Promote"}
                          </Badge>
                        </TableCell>
                        <TableCell>
                          <StatusBadge tone={DEPLOYMENT_STATUS_TONE[d.status]}>{DEPLOYMENT_STATUS_LABEL[d.status]}</StatusBadge>
                          {statusDetail(d) ? <p className="mt-1 text-xs text-muted-foreground">{statusDetail(d)}</p> : null}
                        </TableCell>
                        <TableCell className="text-sm">{d.requested_by ? personName(d.requested_by) : "—"}</TableCell>
                        <TableCell className="text-sm">
                          <RelativeTime iso={d.updated_at} />
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </ScrollX>
            </ListStates>
          </section>
        </div>
      </ListStates>
      {creating ? <CreateReleaseDialog ws={ws} projectId={projectId} onClose={() => setCreating(false)} /> : null}
      {redeploying ? (
        <RedeployDialog
          ws={ws}
          projectId={projectId}
          env={redeploying}
          releaseText={redeploying.release_id ? releaseLabel(releases, redeploying.release_id) : "the current release"}
          onClose={() => setRedeploying(null)}
        />
      ) : null}
      {scheduling ? (
        <RedeployScheduleDialog
          ws={ws}
          projectId={projectId}
          env={scheduling}
          releases={releases}
          onClose={() => setScheduling(null)}
        />
      ) : null}
      {dialog ? (
        <DeployReleaseDialog
          ws={ws}
          projectId={projectId}
          kind={dialog.kind}
          releases={releases}
          environments={envs}
          initialEnv={dialog.env}
          initialRelease={dialog.release}
          deployments={latestAll}
          onClose={() => setDialog(null)}
        />
      ) : null}
    </ListPageShell>
  );
}
