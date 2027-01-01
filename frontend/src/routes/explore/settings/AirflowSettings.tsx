import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { Wind } from "lucide-react";

import {
  getAirflowListWorkspaceInstancesQueryKey,
  useAirflowListWorkspaceInstances,
  useAirflowMapEnvironment,
} from "@/api/generated/airflow/airflow";
import { getDbtListEnvironmentsQueryOptions, useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { AirflowWorkspaceInstance, DbtEnvironmentDto } from "@/api/generated/model";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListStates } from "@/components/explore/ListStates";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useWorkspacePermissionState } from "@/hooks/useWorkspaceFeatures";
import { errorText } from "@/lib/errorText";
import { refreshInterval, useAirflowCan } from "@/routes/control-plane/airflow/airflowQueries";
import { isKnownPhase } from "@/routes/control-plane/airflow/airflowTexts";
import { StateBadge } from "@/routes/control-plane/airflow/StateBadge";
import { Forbidden, isForbidden } from "@/routes/Forbidden";

const NONE = "none";

export default function AirflowSettings() {
  const ws = useParams().workspace!;
  const qc = useQueryClient();
  const permissions = useWorkspacePermissionState();
  const canManage = permissions.allowed("dbt:environment:manage");
  const canCreate = useAirflowCan()("airflow:manage");
  const [failure, setFailure] = useState<string>();
  const map = useAirflowMapEnvironment();

  const instancesQ = useAirflowListWorkspaceInstances(ws, {
    query: {
      retry: false,
      // react-query does not poll a hidden tab.
      refetchInterval: (q) =>
        refreshInterval(q.state.data?.status === 200 ? q.state.data.data.instances.map((i) => ({ phase: i.state })) : [], q.state.error),
    },
  });
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = projectsQ.data?.status === 200 ? projectsQ.data.data : [];
  const envQs = useQueries({ queries: projects.map((p) => getDbtListEnvironmentsQueryOptions(ws, p.id, { query: { retry: false } })) });

  const instances = instancesQ.data?.status === 200 ? instancesQ.data.data.instances : [];
  const rows = projects.flatMap((project, n) => {
    const res = envQs[n]?.data;
    const envs: DbtEnvironmentDto[] = res?.status === 200 ? res.data : [];
    return envs.map((env) => ({ env, label: `${project.name} / ${env.name}` }));
  });
  const queries = [instancesQ, projectsQ, ...envQs];
  const error = queries.find((q) => q.isError)?.error;

  if (isForbidden(error)) return <Forbidden level="section" reason="You need the dbt:environment:read permission." />;

  async function connect(env: string, value: string) {
    setFailure(undefined);
    try {
      await map.mutateAsync({ workspace: ws, env, data: { instance_id: value === NONE ? null : value } });
    } catch (err) {
      setFailure(errorText(err, "Could not change the Airflow instance."));
    }
    await qc.invalidateQueries({ queryKey: getAirflowListWorkspaceInstancesQueryKey(ws) });
  }

  return (
    <section aria-labelledby="airflow-title">
      <h2 id="airflow-title" className="text-base font-semibold">
        Airflow
      </h2>
      <p className="mb-4 text-sm text-muted-foreground">Which Airflow runs the pipelines of each dbt environment.</p>
      {failure ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{failure}</AlertDescription>
        </Alert>
      ) : null}
      <ListStates
        isLoading={permissions.loading || queries.some((q) => q.isLoading)}
        isError={error !== undefined}
        error={error}
        errorText="Could not load the Airflow settings."
        onRetry={() => queries.forEach((q) => void q.refetch())}
        hasData={instances.length > 0 && rows.length > 0}
        skeletonCols={3}
        empty={
          instances.length === 0 ? (
            <EmptyState
              variant="dashed"
              icon={Wind}
              title="No Airflow instance yet"
              description="Ask an administrator to create one."
              action={
                canCreate ? (
                  <Button asChild size="sm" variant="outline">
                    <Link to="/control-plane/airflow">Create one in Control Plane</Link>
                  </Button>
                ) : null
              }
            />
          ) : (
            <EmptyState variant="dashed" icon={Wind} title="No environments yet" description="Add one to a dbt project, then connect it here." />
          )
        }
      >
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Environment</TableHead>
              <TableHead>Airflow instance</TableHead>
              <TableHead>Status</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map(({ env, label }) => {
              const current = instances.find((i) => i.environments.some((e) => e.environment_id === env.id));
              const tier = env.deployment_type === "production" ? "production" : "non_production";
              const fits = (i: AirflowWorkspaceInstance) =>
                i.id === current?.id || (i.tier === tier && isKnownPhase(i.state) && i.state !== "deleting" && i.state !== "deleted");
              return (
                <TableRow key={env.id}>
                  <TableCell className="whitespace-normal [overflow-wrap:anywhere]">{label}</TableCell>
                  <TableCell>
                    {canManage ? (
                      <Select value={current?.id ?? NONE} disabled={map.isPending} onValueChange={(v) => void connect(env.id, v)}>
                        <SelectTrigger aria-label={`Airflow of ${label}`} className="w-32 sm:w-48">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value={NONE}>Not connected</SelectItem>
                          {instances.filter(fits).map((i) => (
                            <SelectItem key={i.id} value={i.id}>
                              {i.name}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    ) : (
                      (current?.name ?? <span className="text-muted-foreground">Not connected</span>)
                    )}
                  </TableCell>
                  <TableCell>{current ? <StateBadge phase={current.state} /> : <span className="text-muted-foreground">–</span>}</TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </ListStates>
      <p className="mt-3 text-xs text-muted-foreground">
        A production environment uses the production instance, every other one the non-production instance.
      </p>
    </section>
  );
}
