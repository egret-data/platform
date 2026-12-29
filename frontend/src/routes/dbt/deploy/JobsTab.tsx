import { useMemo, useState } from "react";
import { CalendarClock, History, Pencil, Play, Plus, Trash2 } from "lucide-react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { Switch } from "@/components/ui/switch";
import { PINNED_HOVER_CELL, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtListJobsQueryKey,
  useDbtDeleteJob,
  useDbtListEnvironments,
  useDbtListJobs,
  useDbtRunJob,
  useDbtUpdateJob,
} from "@/api/generated/dbt/dbt";
import type { DbtJobDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { humanizeCrontab } from "@/lib/humanizeCron";
import { WAP_JOB_REFUSAL, stepsBuildModels } from "@/routes/dbt/deploy/jobSteps";
import { runsListKey } from "@/routes/dbt/deploy/RunsTab";
import { RUN_STATUS_LABEL, RUN_STATUS_TONE } from "@/routes/dbt/deploy/runStatus";
import { JobFormDialog } from "@/routes/dbt/deploy/JobFormDialog";

/** Jobs of a project: `dbt:job:read` lists, `dbt:job:manage` creates, edits, deletes and switches them. */
export function JobsTab({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const canManage = can("dbt:job:manage");
  const canRun = can("dbt:job:run");
  const navigate = useNavigate();
  const qc = useQueryClient();
  const { data: envelope, isLoading, isError, error } = useDbtListJobs(ws, projectId, undefined, { query: { retry: false } });
  const jobs = useMemo(() => (envelope?.status === 200 ? envelope.data : []), [envelope]);
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const environments = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  const envName = (id: string) => environments.find((e) => e.id === id)?.name ?? "—";
  const envOf = (id: string) => environments.find((e) => e.id === id);
  const [editing, setEditing] = useState<DbtJobDto | "new" | null>(null);
  const [deleting, setDeleting] = useState<DbtJobDto | null>(null);
  const remove = useDbtDeleteJob();
  const update = useDbtUpdateJob();
  const runNow = useDbtRunJob();
  const [starting, setStarting] = useState<string | null>(null);

  /** "Run now" queues a run with the job's own steps and ref; the overrides need `dbt:job:manage` and are not offered here. */
  async function onRunNow(job: DbtJobDto) {
    setStarting(job.id);
    try {
      const res = await runNow.mutateAsync({ workspace: ws, id: projectId, job: job.id, data: {} });
      await qc.invalidateQueries({ queryKey: runsListKey(ws, projectId) });
      await qc.invalidateQueries({ queryKey: getDbtListJobsQueryKey(ws, projectId) });
      // Reading a run needs dbt:run:read: without it, say it was queued and stay here.
      if (can("dbt:run:read") && res.status === 202) navigate(`/pipelines/${ws}/runs/${projectId}/${res.data.id}`);
      else toast.success(`${job.name} queued`);
    } catch (err) {
      toast.error(dbtErrorMessage(err, "Could not start the job."));
    } finally {
      setStarting(null);
    }
  }

  async function onToggle(job: DbtJobDto, enabled: boolean) {
    try {
      await update.mutateAsync({ workspace: ws, id: projectId, job: job.id, data: { enabled } });
      await qc.invalidateQueries({ queryKey: getDbtListJobsQueryKey(ws, projectId) });
    } catch (err) {
      toast.error(dbtErrorMessage(err, `Could not ${enabled ? "enable" : "disable"} the job.`));
    }
  }

  async function onDelete(job: DbtJobDto) {
    try {
      await remove.mutateAsync({ workspace: ws, id: projectId, job: job.id });
      await qc.invalidateQueries({ queryKey: getDbtListJobsQueryKey(ws, projectId) });
      toast.success("Job deleted");
    } catch (err) {
      toast.error(dbtErrorMessage(err, "Could not delete the job."));
    } finally {
      setDeleting(null);
    }
  }

  const noEnvironment = !envQuery.isLoading && environments.length === 0;
  const newButton = canManage ? (
    <Button size="sm" onClick={() => setEditing("new")} disabled={noEnvironment}>
      <Plus className="mr-1 h-4 w-4" /> Job
    </Button>
  ) : null;

  return (
    <section className="mt-4 space-y-3" aria-label="Jobs">
      <div className="flex items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground">
          {noEnvironment && canManage ? "Create an environment first: a job runs in one." : "dbt commands that run in an environment, on a schedule or on demand."}
        </p>
        {jobs.length > 0 ? newButton : null}
      </div>
      <ListStates
        isLoading={isLoading}
        isError={isError}
        error={dbtErrorKind(error) === "not_implemented" ? new Error("Jobs are not available on this server yet.") : error}
        errorText="Could not load jobs."
        hasData={jobs.length > 0}
        skeletonCols={6}
        empty={
          <EmptyState
            icon={CalendarClock}
            title="No jobs yet"
            description={canManage ? "Create a job to run dbt on a schedule." : "Ask a workspace admin with dbt:job:manage to create one."}
            action={newButton}
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Environment</TableHead>
                <TableHead>Schedule</TableHead>
                <TableHead>Last run</TableHead>
                <TableHead>Next run</TableHead>
                <TableHead>Enabled</TableHead>
                {canManage || canRun || can("dbt:run:read") ? (
                  <TableHead className={`sticky right-0 z-10 border-l bg-background ${PINNED_HOVER_CELL}`}>
                    <span className="sr-only">Actions</span>
                  </TableHead>
                ) : null}
              </TableRow>
            </TableHeader>
            <TableBody>
              {jobs.map((j) => (
                <TableRow key={j.id}>
                  <TableCell className="font-medium">
                    {j.name}
                    {j.enabled && envOf(j.environment_id)?.wap?.enabled && stepsBuildModels(j.steps) ? (
                      <span className="mt-1 block max-w-80 text-xs font-normal text-muted-foreground" data-testid={`job-wap-stopped-${j.name}`}>
                        {WAP_JOB_REFUSAL}
                      </span>
                    ) : null}
                  </TableCell>
                  <TableCell>{envName(j.environment_id)}</TableCell>
                  <TableCell className="text-sm">
                    {j.schedule ? (
                      <span title={`${j.schedule.cron} (${j.schedule.timezone})`}>
                        {humanizeCrontab(j.schedule.cron)} <span className="text-muted-foreground">({j.schedule.timezone})</span>
                      </span>
                    ) : (
                      <span className="text-muted-foreground">Manual{j.api_trigger ? " or API" : ""}</span>
                    )}
                  </TableCell>
                  <TableCell>
                    {j.last_run ? (
                      <span className="inline-flex items-center gap-2">
                        <StatusBadge tone={RUN_STATUS_TONE[j.last_run.status]}>{RUN_STATUS_LABEL[j.last_run.status]}</StatusBadge>
                        {j.last_run.finished_at ? <RelativeTime iso={j.last_run.finished_at} /> : null}
                      </span>
                    ) : (
                      <span className="text-muted-foreground">Never run</span>
                    )}
                  </TableCell>
                  <TableCell className="text-sm">
                    {j.next_run_at ? <RelativeTime iso={j.next_run_at} /> : <span className="text-muted-foreground">—</span>}
                  </TableCell>
                  <TableCell>
                    <Switch
                      aria-label={`${j.enabled ? "Disable" : "Enable"} ${j.name}`}
                      checked={j.enabled}
                      disabled={!canManage || update.isPending}
                      onCheckedChange={(v) => onToggle(j, v)}
                    />
                  </TableCell>
                  {canManage || canRun || can("dbt:run:read") ? (
                    <TableCell className={`sticky right-0 z-10 border-l bg-background ${PINNED_HOVER_CELL}`}>
                      <div className="flex justify-end gap-1">
                        {can("dbt:run:read") ? (
                          <Button variant="ghost" size="icon" aria-label={`Run history of ${j.name}`} title="Run history" onClick={() => navigate(`?tab=runs&job=${j.id}`)}>
                            <History className="h-4 w-4" />
                          </Button>
                        ) : null}
                        {canRun ? (
                          <Button variant="ghost" size="icon" aria-label={`Run ${j.name} now`} title="Run now" disabled={starting === j.id} onClick={() => void onRunNow(j)}>
                            <Play className="h-4 w-4" />
                          </Button>
                        ) : null}
                        {canManage ? (
                          <Button variant="ghost" size="icon" aria-label={`Edit ${j.name}`} onClick={() => setEditing(j)}>
                            <Pencil className="h-4 w-4" />
                          </Button>
                        ) : null}
                        {canManage ? (
                          <Button variant="ghost" size="icon" aria-label={`Delete ${j.name}`} onClick={() => setDeleting(j)}>
                            <Trash2 className="h-4 w-4" />
                          </Button>
                        ) : null}
                      </div>
                    </TableCell>
                  ) : null}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
      {editing ? (
        <JobFormDialog
          ws={ws}
          projectId={projectId}
          job={editing === "new" ? null : editing}
          environments={environments}
          otherJobs={jobs}
          onClose={() => setEditing(null)}
        />
      ) : null}
      {deleting ? (
        <ConfirmDeleteDialog
          open
          onOpenChange={(o) => (!o ? setDeleting(null) : undefined)}
          title={`Delete ${deleting.name}?`}
          description="The job, its schedule and its run history are removed. This cannot be undone."
          confirmText={deleting.name}
          onConfirm={() => onDelete(deleting)}
        />
      ) : null}
    </section>
  );
}
