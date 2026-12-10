import { useMemo, useState } from "react";
import { AlertTriangle, KeyRound, Layers, Pencil, Plus, ShieldCheck, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtListEnvironmentsQueryKey,
  useDbtDeleteEnvironment,
  useDbtListEnvironments,
  useDbtListReleases,
} from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { useAuth } from "@/auth/useAuth";
import { principalUrl } from "@/routes/governance/people/peopleUrl";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { EnvironmentAccessDialog } from "@/components/dbt/review/EnvironmentAccess";
import { EnvironmentFormDialog } from "@/routes/dbt/deploy/EnvironmentFormDialog";
import { PromotionPolicyDialog } from "@/routes/dbt/deploy/PromotionPolicyDialog";
import { WAP_EXPLAINER, WapSwitch } from "@/routes/dbt/deploy/WapSwitch";
import { RUNNING_HEAD, policySummary, releaseLabel } from "@/routes/dbt/deploy/deployStatus";

/** Deployment environments of a project: `dbt:environment:read` lists, `:manage` edits, `:set_run_as` changes who jobs run as. */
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
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Type</TableHead>
                <TableHead>Git ref</TableHead>
                <TableHead>Target</TableHead>
                <TableHead>Runs as</TableHead>
                <TableHead>Release</TableHead>
                <TableHead>Policy</TableHead>
                <TableHead>Safe publish</TableHead>
                <TableHead>Jobs</TableHead>
                <TableHead>State</TableHead>
                {actions ? <TableHead className="w-32" /> : null}
              </TableRow>
            </TableHeader>
            <TableBody>
              {envs.map((e) => (
                <TableRow key={e.id}>
                  <TableCell className="font-medium">{e.name}</TableCell>
                  <TableCell>
                    <Badge variant={e.deployment_type === "production" ? "default" : "secondary"}>{e.deployment_type}</Badge>
                  </TableCell>
                  <TableCell className="font-mono text-xs">{e.git_ref ?? "default branch"}</TableCell>
                  <TableCell className="font-mono text-xs">
                    {e.target_catalog}.{e.target_schema}
                  </TableCell>
                  <TableCell>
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
                  </TableCell>
                  <TableCell className="text-sm">
                    {e.release_id ? (
                      <span className="font-mono text-xs">{releaseLabel(releases, e.release_id)}</span>
                    ) : (
                      <span className="inline-flex items-center gap-1" title="No release is pinned, so jobs run on the branch head.">
                        <AlertTriangle aria-hidden="true" className="h-4 w-4" /> {RUNNING_HEAD}
                      </span>
                    )}
                  </TableCell>
                  <TableCell className="text-sm">{policySummary(e.promotion_policy, envs)}</TableCell>
                  <TableCell>
                    <WapSwitch ws={ws} projectId={projectId} env={e} canChange={canPolicy} />
                  </TableCell>
                  <TableCell>{e.job_count}</TableCell>
                  <TableCell className="text-sm text-muted-foreground">
                    {e.state ? <RelativeTime iso={e.state.at} /> : "No successful run yet"}
                  </TableCell>
                  {actions ? (
                    <TableCell>
                      <div className="flex justify-end gap-1">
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
              ))}
            </TableBody>
          </Table>
        </ScrollX>
        <p className="text-sm text-muted-foreground" data-testid="wap-explainer">
          {WAP_EXPLAINER}
        </p>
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
