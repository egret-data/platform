import { useMemo, useState } from "react";
import { AlertTriangle, KeyRound, Layers, Pencil, Plus, ShieldCheck, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { PINNED_HOVER_CELL, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtListEnvironmentsQueryKey,
  useDbtDeleteEnvironment,
  useDbtGetProject,
  useDbtListEnvironments,
  useDbtListReleases,
} from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { WAP_UNSUPPORTED_ENGINE_TEXT } from "@/components/dbt/dbtErrors";
import { supportsWriteAuditPublish } from "@/components/dbt/engineSupport";
import { useAuth } from "@/auth/useAuth";
import { principalUrl } from "@/routes/governance/people/peopleUrl";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { EnvironmentAccessDialog } from "@/components/dbt/review/EnvironmentAccess";
import { EnvironmentFormDialog } from "@/routes/dbt/deploy/EnvironmentFormDialog";
import { PromotionPolicyDialog } from "@/routes/dbt/deploy/PromotionPolicyDialog";
import { ENGINE_RUNTIME_EXPLAINER, EngineRuntimeSwitch } from "@/routes/dbt/deploy/EngineRuntimeSwitch";
import { WAP_EXPLAINER, WapSwitch } from "@/routes/dbt/deploy/WapSwitch";
import { RUNNING_HEAD, RUNNING_HEAD_HINT, policySummary, releaseLabel } from "@/routes/dbt/deploy/deployStatus";

/** Deployment environments of a project: `dbt:environment:read` lists, `:manage` edits, `:set_run_as` changes who jobs run as. */
const WIDE = "hidden min-[1280px]:table-cell";

export function EnvironmentsTab({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const canManage = can("dbt:environment:manage");
  const canSetRunAs = can("dbt:environment:set_run_as");
  // The grant is a platform write (`policy:update`) on a page that needs `policy:read`; `platform_admin` passes both.
  const { me } = useAuth();
  const canGrant =
    !!me && (me.platform_roles.includes("platform_admin") || (me.permissions.includes("policy:read") && me.permissions.includes("policy:update")));
  const canPolicy = can("dbt:policy:manage");
  const actions = true;
  const qc = useQueryClient();
  const { data: envelope, isLoading, isError, error } = useDbtListEnvironments(ws, projectId, { query: { retry: false } });
  const envs = useMemo(() => (envelope?.status === 200 ? envelope.data : []), [envelope]);
  const projectQ = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = projectQ.data?.status === 200 ? projectQ.data.data : undefined;
  const wapUnavailableReason = project && !supportsWriteAuditPublish(project.capabilities) ? WAP_UNSUPPORTED_ENGINE_TEXT : undefined;
  const [editing, setEditing] = useState<DbtEnvironmentDto | "new" | null>(null);
  const [policyFor, setPolicyFor] = useState<DbtEnvironmentDto | null>(null);
  const [accessFor, setAccessFor] = useState<DbtEnvironmentDto | null>(null);
  const releasesQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: can("dbt:release:read") } });
  const releases = useMemo(() => (releasesQuery.data?.status === 200 ? releasesQuery.data.data.items : []), [releasesQuery.data]);
  const [deleting, setDeleting] = useState<DbtEnvironmentDto | null>(null);
  const remove = useDbtDeleteEnvironment();

  async function onDelete(env: DbtEnvironmentDto) {
    try {
      await remove.mutateAsync({ workspace: ws, id: projectId, env: env.id });
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      toast.success("Environment deleted");
    } catch (err) {
      toast.error(dbtErrorMessage(err, "Could not delete the environment."));
    } finally {
      setDeleting(null);
    }
  }

  const newButton = canManage ? (
    <Button size="sm" onClick={() => setEditing("new")}>
      <Plus className="mr-1 h-4 w-4" /> Environment
    </Button>
  ) : null;

  return (
    <section className="mt-4 space-y-3" aria-label="Environments">
      <div className="flex items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground">Where deployed jobs build your models.</p>
        {envs.length > 0 ? newButton : null}
      </div>
      <ListStates
        isLoading={isLoading}
        isError={isError}
        error={dbtErrorKind(error) === "not_implemented" ? new Error("Environments are not available on this server yet.") : error}
        errorText="Could not load environments."
        hasData={envs.length > 0}
        skeletonCols={10}
        empty={
          <EmptyState
            icon={Layers}
            title="No environments yet"
            description={
              canManage
                ? "Create a staging or production environment to run jobs against."
                : "Ask a workspace admin with dbt:environment:manage to create one."
            }
            action={newButton}
          />
        }
      >
        {/* Seven columns fit from 1280px: prose cells wrap to a readable width and the actions stay in two rows until 1440px. Below 1280px the target, who it runs as and the state fold under the name, so nothing scrolls sideways. */}
        <Table data-testid="environments-table">
          <TableHeader>
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead className={`${WIDE} min-w-36`}>Target</TableHead>
              <TableHead className={WIDE}>Runs as</TableHead>
              <TableHead>Release</TableHead>
              <TableHead>Safe publish</TableHead>
              <TableHead className={`${WIDE} min-w-24`}>State</TableHead>
              {actions ? (
                <TableHead className={`sticky right-0 z-10 border-l bg-background ${PINNED_HOVER_CELL}`}>
                  <span className="sr-only">Actions</span>
                </TableHead>
              ) : null}
            </TableRow>
          </TableHeader>
          <TableBody>
            {envs.map((e) => {
              const runsAs = (
                <div className="flex flex-col items-start gap-0.5">
                  <span className="break-all font-mono text-xs">{e.run_as.principal}</span>
                  {canGrant ? (
                    <Link
                      to={principalUrl({ kind: "user", username: e.run_as.principal }, undefined, "build")}
                      aria-label={`Grant access to ${e.run_as.principal}`}
                      className="text-xs text-primary hover:underline"
                    >
                      Grant access
                    </Link>
                  ) : (
                    <span className="text-xs text-muted-foreground">Data access needs policy:update</span>
                  )}
                </div>
              );
              const target = (
                <>
                  <span className="block max-w-60 break-all font-mono text-xs whitespace-normal">
                    {e.target_catalog}.{e.target_schema}
                  </span>
                  <span className="block font-mono text-xs text-muted-foreground">{e.git_ref ?? "default branch"}</span>
                </>
              );
              const state = (
                <>
                  <span className="block text-sm text-muted-foreground">{e.state ? <RelativeTime iso={e.state.at} /> : "No successful run yet"}</span>
                  <span className="block text-xs text-muted-foreground">
                    {e.job_count} {e.job_count === 1 ? "job" : "jobs"}
                  </span>
                </>
              );
              return (
                <TableRow key={e.id}>
                  <TableCell className="align-top">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium">{e.name}</span>
                      <Badge variant={e.deployment_type === "production" ? "default" : "secondary"}>{e.deployment_type}</Badge>
                    </div>
                    <div className="mt-1">
                      <EngineRuntimeSwitch ws={ws} projectId={projectId} env={e} canChange={canManage} />
                    </div>
                    <div className="mt-2 space-y-2 min-[1280px]:hidden" data-testid={`env-details-${e.name}`}>
                      <div>{target}</div>
                      <div>
                        <span className="block text-xs text-muted-foreground">Runs as</span>
                        {runsAs}
                      </div>
                      <div>{state}</div>
                    </div>
                  </TableCell>
                  <TableCell className={`${WIDE} align-top`}>{target}</TableCell>
                  <TableCell className={`${WIDE} min-w-38 align-top whitespace-normal`}>{runsAs}</TableCell>
                  <TableCell className="align-top text-sm md:min-w-28 whitespace-normal">
                    {e.release_id ? (
                      <span className="font-mono text-xs">{releaseLabel(releases, e.release_id)}</span>
                    ) : (
                      <span className="flex flex-wrap items-center gap-1" title="No release is pinned, so jobs run on the branch head.">
                        <AlertTriangle aria-hidden="true" className="h-4 w-4" /> {RUNNING_HEAD}
                        <span className="text-xs font-normal text-muted-foreground">{RUNNING_HEAD_HINT}</span>
                      </span>
                    )}
                    <span className="mt-1 block text-xs text-muted-foreground">{policySummary(e.promotion_policy, envs)}</span>
                  </TableCell>
                  <TableCell className="align-top">
                    <WapSwitch ws={ws} projectId={projectId} env={e} canChange={canPolicy} disabledReason={wapUnavailableReason} />
                  </TableCell>
                  <TableCell className={`${WIDE} min-w-24 align-top whitespace-normal`}>{state}</TableCell>
                  {actions ? (
                    <TableCell className={`sticky right-0 z-10 border-l bg-background align-top ${PINNED_HOVER_CELL}`}>
                      <div className="flex w-20 flex-wrap justify-end gap-1 min-[1440px]:w-auto min-[1440px]:flex-nowrap">
                        <Button variant="ghost" size="icon" aria-label={`Who can deploy to ${e.name}`} onClick={() => setAccessFor(e)}>
                          <KeyRound className="h-4 w-4" />
                        </Button>
                        {canPolicy ? (
                          <Button variant="ghost" size="icon" aria-label={`Edit promotion policy of ${e.name}`} onClick={() => setPolicyFor(e)}>
                            <ShieldCheck className="h-4 w-4" />
                          </Button>
                        ) : null}
                        {canManage ? (
                          <>
                            <Button variant="ghost" size="icon" aria-label={`Edit ${e.name}`} onClick={() => setEditing(e)}>
                              <Pencil className="h-4 w-4" />
                            </Button>
                            <Button variant="ghost" size="icon" aria-label={`Delete ${e.name}`} onClick={() => setDeleting(e)}>
                              <Trash2 className="h-4 w-4" />
                            </Button>
                          </>
                        ) : null}
                      </div>
                    </TableCell>
                  ) : null}
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
        <div className="mt-4 space-y-3">
          <p className="text-sm text-muted-foreground" data-testid="wap-explainer">
            {WAP_EXPLAINER}
          </p>
          <p className="text-sm text-muted-foreground" data-testid="engine-runtime-explainer">
            {ENGINE_RUNTIME_EXPLAINER}
          </p>
        </div>
      </ListStates>
      {editing ? (
        <EnvironmentFormDialog
          ws={ws}
          projectId={projectId}
          env={editing === "new" ? null : editing}
          canSetRunAs={canSetRunAs}
          onClose={() => setEditing(null)}
        />
      ) : null}
      {accessFor ? <EnvironmentAccessDialog ws={ws} projectId={projectId} envId={accessFor.id} envName={accessFor.name} canEdit={canPolicy} onClose={() => setAccessFor(null)} /> : null}
      {policyFor ? (
        <PromotionPolicyDialog ws={ws} projectId={projectId} env={policyFor} environments={envs} onClose={() => setPolicyFor(null)} />
      ) : null}
      {deleting ? (
        <ConfirmDeleteDialog
          open
          onOpenChange={(o) => (!o ? setDeleting(null) : undefined)}
          title={`Delete ${deleting.name}?`}
          description={
            deleting.job_count > 0
              ? `${deleting.job_count} job(s) still run in this environment, so it cannot be deleted until they are deleted or moved.`
              : "The environment and its saved state are removed. This cannot be undone."
          }
          confirmText={deleting.name}
          confirmDisabledReason={deleting.job_count > 0 ? "Delete or move its jobs first." : undefined}
          onConfirm={() => onDelete(deleting)}
        />
      ) : null}
    </section>
  );
}
