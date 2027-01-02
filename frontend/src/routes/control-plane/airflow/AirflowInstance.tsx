import { useState, type ReactNode } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Play, Square, Trash2, Wind } from "lucide-react";

import {
  useAirflowCheckInstance,
  useAirflowGetInstance,
  useAirflowStartInstance,
  useAirflowStopInstance,
} from "@/api/generated/airflow/airflow";
import type { AirflowInstanceDetail } from "@/api/generated/model";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { errorText } from "@/lib/errorText";
import { errorStatus } from "@/lib/httpStatus";
import { Forbidden, isForbidden } from "@/routes/Forbidden";
import { BlockedBox } from "./BlockedBox";
import { CreationSteps } from "./CreationSteps";
import { DeleteInstanceDialog } from "./DeleteInstanceDialog";
import { IsolationChecks } from "./IsolationChecks";
import { StateBadge } from "./StateBadge";
import { invalidateAirflow, refreshInterval, useAirflowCan } from "./airflowQueries";
import { componentText, CREATING_PHASES, isCreating, isKnownPhase, tierText } from "./airflowTexts";

const BACK = { to: "/control-plane/airflow", label: "Airflow" };

function Card({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="rounded-lg border p-4 text-sm">
      <h2 className="mb-2 text-base font-semibold">{title}</h2>
      {children}
    </section>
  );
}

export default function AirflowInstance() {
  const id = useParams().id!;
  // The key drops a dialog or an error of the instance shown before.
  return <Instance key={id} id={id} />;
}

function Instance({ id }: { id: string }) {
  const can = useAirflowCan();
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const [deleting, setDeleting] = useState(false);
  const [failure, setFailure] = useState<string>();
  const q = useAirflowGetInstance(id, {
    query: {
      retry: false,
      refetchInterval: (query) =>
        refreshInterval(query.state.data?.status === 200 ? [query.state.data.data.instance] : [], query.state.error),
    },
  });
  const check = useAirflowCheckInstance();
  const stop = useAirflowStopInstance();
  const start = useAirflowStartInstance();
  const busy = check.isPending || stop.isPending || start.isPending;

  const shown = q.data?.status === 200 ? q.data.data.instance.phase : undefined;
  // Delete is not safe in every phase, so a phase this build does not know does not offer it.
  const deletable = shown !== undefined && isKnownPhase(shown) && shown !== "deleting" && shown !== "deleted";
  // A dialog left open is dropped for good, not only hidden until the instance can be deleted again.
  if (deleting && shown !== undefined && !deletable) setDeleting(false);

  // The error comes first: a failed refetch still holds the old answer.
  if (isForbidden(q.error)) return <Forbidden reason="This page needs the airflow:read permission." />;
  if (errorStatus(q.error) === 404)
    return (
      <PageContainer>
        <EmptyState
          icon={Wind}
          title="This instance no longer exists"
          action={
            <Button asChild size="sm" variant="outline">
              <Link to={BACK.to}>Back to Airflow</Link>
            </Button>
          }
        />
      </PageContainer>
    );
  const detail: AirflowInstanceDetail | undefined = q.data?.status === 200 ? q.data.data : undefined;
  if (!detail)
    return (
      <PageContainer>
        {q.isError ? (
          <Alert variant="destructive">
            <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
              <span>{errorText(q.error, "Could not load the instance.")}</span>
              <Button variant="outline" size="sm" onClick={() => void q.refetch()}>
                Retry
              </Button>
            </AlertDescription>
          </Alert>
        ) : (
          <ListSkeleton cols={3} />
        )}
      </PageContainer>
    );

  const { instance } = detail;
  const { phase } = instance;
  const manage = can("airflow:manage");
  const live = phase === "running" || phase === "degraded";
  const canStop = manage && (live || isCreating(phase) || phase === "blocked");
  const reached = CREATING_PHASES.find((s) => s === detail.creation_step);
  const step = isCreating(phase) ? (reached ?? phase) : phase === "blocked" ? reached : undefined;

  async function act(call: () => Promise<unknown>) {
    setFailure(undefined);
    try {
      await call();
    } catch (err) {
      setFailure(errorText(err, "Could not do that."));
    }
    invalidateAirflow(qc, id);
  }
  const runCheck = () => void act(() => check.mutateAsync({ id }));
  const notReady = detail.components.filter((c) => !c.ready).map((c) => componentText(c.component));

  return (
    <PageContainer>
      <DetailHeader
        back={BACK}
        title={instance.name}
        titleClassName="min-w-0 break-all"
        status={<StateBadge phase={phase} />}
        description={
          <>
            {instance.workspace_name} · {tierText(instance.tier)}
            {instance.version ? ` · Airflow ${instance.version}` : ""} · created <RelativeTime iso={instance.created_at} />
          </>
        }
        actions={
          <>
            {canStop ? (
              <Button variant="outline" size="sm" disabled={busy} onClick={() => void act(() => stop.mutateAsync({ id }))}>
                <Square aria-hidden="true" /> Stop
              </Button>
            ) : null}
            {manage && phase === "stopped" ? (
              <Button size="sm" disabled={busy} onClick={() => void act(() => start.mutateAsync({ id }))}>
                <Play aria-hidden="true" /> Start
              </Button>
            ) : null}
            {can("airflow:delete") && deletable ? (
              <Button variant="outline" size="sm" disabled={busy} onClick={() => setDeleting(true)}>
                <Trash2 aria-hidden="true" /> Delete
              </Button>
            ) : null}
          </>
        }
      />

      {failure ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{failure}</AlertDescription>
        </Alert>
      ) : null}
      {q.isError ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{errorText(q.error, "Could not read the instance again.")} What is shown may be old.</AlertDescription>
        </Alert>
      ) : null}
      {phase === "stopped" || phase === "stopping" ? (
        <Alert className="mb-4">
          <AlertDescription>
            <p className="font-medium text-foreground">Schedules do not run while the instance is stopped.</p>
            <p>Run history, logs and settings are kept.</p>
          </AlertDescription>
        </Alert>
      ) : null}
      {phase === "deleting" ? (
        <Alert className="mb-4">
          <AlertDescription>Waiting for running tasks to end, then removing the instance.</AlertDescription>
        </Alert>
      ) : null}
      {phase === "degraded" && notReady.length > 0 ? (
        <Alert className="mb-4">
          <AlertDescription>{`Not ready for a while: ${notReady.join(", ")}.`}</AlertDescription>
        </Alert>
      ) : null}
      {phase === "blocked" ? <BlockedBox detail={detail} onRetry={manage ? runCheck : undefined} retrying={busy} /> : null}
      {step ? <CreationSteps step={step} blocked={phase === "blocked"} since={instance.phase_since} /> : null}

      <Tabs value={params.get("tab") === "events" ? "events" : "overview"} onValueChange={(tab) => setParams({ tab }, { replace: true })}>
        <TabsList>
          <TabsTrigger value="overview">Overview</TabsTrigger>
          <TabsTrigger value="events">Events</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="grid items-start gap-4 lg:grid-cols-2">
          <Card title="Components">
            <ul className="divide-y">
              {detail.components.map((c) => (
                <li key={c.component} className="flex justify-between gap-3 py-2">
                  <span>{componentText(c.component)}</span>
                  <span className={c.ready && live ? "" : "text-muted-foreground"}>
                    {phase === "stopped"
                      ? "Not running"
                      : c.ready_replicas != null && c.replicas != null
                        ? `${c.ready_replicas} of ${c.replicas} ready`
                        : c.ready
                          ? "Ready"
                          : "Not ready"}
                  </span>
                </li>
              ))}
            </ul>
            <p className="border-t pt-2">
              {detail.running_task_pods != null
                ? `Tasks running now: ${detail.running_task_pods} of ${instance.max_task_pods}`
                : `Tasks at the same time: up to ${instance.max_task_pods}`}
            </p>
          </Card>
          <IsolationChecks checks={detail.checks} onCheck={manage && live ? runCheck : undefined} checking={busy} />
          <Card title="Environments using it">
            {detail.environments.length > 0 ? (
              <ul>
                {detail.environments.map((e) => (
                  <li key={e.environment_id} className="break-words">
                    {e.project_name} / {e.environment_name}
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-muted-foreground">None yet. An environment is connected in the workspace&apos;s settings.</p>
            )}
          </Card>
          <Card title="Good to know">
            <p className="text-muted-foreground">
              Whoever can deploy a pipeline to this workspace controls everything inside this instance, its run history included. Other
              instances stay out of reach.
            </p>
          </Card>
        </TabsContent>
        <TabsContent value="events">
          <section className="rounded-lg border p-4 text-sm">
            {detail.events.length > 0 ? (
              <ul className="divide-y">
                {detail.events.map((ev, n) => (
                  <li key={`${ev.at}-${n}`} className="flex flex-col gap-1 py-2 sm:flex-row sm:gap-4">
                    <span className="w-32 shrink-0 text-muted-foreground">
                      <RelativeTime iso={ev.at} />
                    </span>
                    <span className="min-w-0 break-words">{ev.message}</span>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-muted-foreground">No events yet.</p>
            )}
          </section>
        </TabsContent>
      </Tabs>

      {deleting && can("airflow:delete") && deletable ? (
        <DeleteInstanceDialog detail={detail} onClose={() => setDeleting(false)} />
      ) : null}
    </PageContainer>
  );
}
