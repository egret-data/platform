import { useState } from "react";
import { useParams, useSearchParams } from "react-router-dom";
import { Calendar, Clock, Package, User } from "lucide-react";
import { useAirflowListWorkspaceInstances } from "@/api/generated/airflow/airflow";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { DetailFact } from "@/components/layout/DetailFact";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { errorText } from "@/lib/errorText";
import { errorStatus } from "@/lib/httpStatus";
import { Forbidden } from "@/routes/Forbidden";
import { NotFound } from "@/routes/NotFound";
import { listPath, releasePath, type PipelineTab } from "./airflowPaths";
import type { AirflowGridRun, AirflowPipeline } from "./airflowRunTypes";
import { CodeView } from "./CodeView";
import { OverviewTab } from "./OverviewTab";
import { PipelineSwitch } from "./PipelineSwitch";
import { RunGrid } from "./RunGrid";
import { RunButton, RunNowDialog } from "./RunNowDialog";
import { RunSummaryCard } from "./RunSummaryCard";
import { dayTime, runsSchedules } from "./runTexts";
import { useGrid, usePipeline } from "./runsApi";
import { SourceNote } from "./SourceNote";
import { TasksTab } from "./TasksTab";

const TABS: { value: PipelineTab; label: string }[] = [
  { value: "overview", label: "Overview" },
  { value: "runs", label: "Runs" },
  { value: "tasks", label: "Tasks" },
  { value: "code", label: "Code" },
];
const COUNTS = [14, 25, 50];

function nextRun(p: AirflowPipeline, planned: boolean) {
  if (p.overdue_since) return `Overdue since ${dayTime(p.overdue_since)}`;
  if (p.switch === "off_after_run") return "Off after the current run";
  if (p.switch !== "on") return "Paused";
  return planned && p.next_run_at ? dayTime(p.next_run_at) : "—";
}

function Refused({ error }: { error: unknown }) {
  if (errorStatus(error) === 403) return <Forbidden />;
  return <NotFound />;
}

const gone = (e: unknown) => errorStatus(e) === 403 || errorStatus(e) === 404;

function Failed({ error, retry }: { error: unknown; retry: () => void }) {
  return (
    <Alert variant="destructive">
      <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
        <span>{errorText(error, "The pipeline could not be read.")}</span>
        <Button variant="outline" size="sm" onClick={retry}>Retry</Button>
      </AlertDescription>
    </Alert>
  );
}

function RunsTab({ ws, env, dag }: { ws: string; env: string; dag: string }) {
  const [params, setParams] = useSearchParams();
  const count = COUNTS.includes(Number(params.get("runs"))) ? Number(params.get("runs")) : 14;
  const before = params.get("before");
  const asked = params.get("run");
  const read = useGrid(ws, env, dag, count, before);
  const [kept, setKept] = useState<AirflowGridRun | null>(null);

  const set = (values: Record<string, string | null>) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        for (const [k, v] of Object.entries(values)) {
          if (v === null) next.delete(k);
          else next.set(k, v);
        }
        return next;
      },
      { replace: true },
    );

  const runs = read.data?.runs ?? [];
  const found = asked ? runs.find((r) => r.run.id === asked) : runs[runs.length - 1];
  // A chosen run that has left the window is kept as it was last seen.
  if (asked && found && found !== kept) setKept(found);
  const chosen = found ?? (asked && kept?.run.id === asked ? kept : undefined);

  if (gone(read.error)) return <Refused error={read.error} />;
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-end gap-2">
        {before ? <Button variant="outline" size="sm" onClick={() => set({ before: null })}>Newest runs</Button> : null}
        {read.data?.before ? (
          <Button variant="outline" size="sm" onClick={() => set({ before: read.data!.before })}>Older runs</Button>
        ) : null}
        <Select value={String(count)} onValueChange={(v) => set({ runs: v === "14" ? null : v })}>
          <SelectTrigger aria-label="How many runs" className="w-40"><SelectValue /></SelectTrigger>
          <SelectContent>
            {COUNTS.map((n) => <SelectItem key={n} value={String(n)}>{`Last ${n} runs`}</SelectItem>)}
          </SelectContent>
        </Select>
      </div>
      {read.isError ? <Failed error={read.error} retry={() => void read.refetch()} /> : null}
      {read.isPending ? <ListSkeleton cols={8} /> : null}
      {read.data && runs.length === 0 ? <p className="text-sm text-muted-foreground">No runs yet.</p> : null}
      {read.data && runs.length > 0 ? (
        <div className="grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_20rem]">
          <div className="min-w-0 rounded-md border p-3">
            <RunGrid
              ws={ws}
              dag={dag}
              tasks={read.data.tasks}
              runs={runs}
              chosenId={chosen?.run.id ?? null}
              onChoose={(run) => set({ run })}
            />
            {read.data.truncated ? <p className="text-xs text-muted-foreground">Only the first 1,000 tasks are shown.</p> : null}
          </div>
          {chosen ? <RunSummaryCard ws={ws} chosen={chosen} /> : null}
        </div>
      ) : null}
    </div>
  );
}

export function PipelinePage() {
  const { workspace = "", envId = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const dag = params.get("dag") ?? "";
  const tab = TABS.find((t) => t.value === params.get("tab"))?.value ?? "runs";
  const read = usePipeline(workspace, envId, dag);
  const instances = useAirflowListWorkspaceInstances(workspace, { query: { retry: false } });
  const envType =
    instances.data?.status === 200 &&
    instances.data.data.environments.find((e) => e.environment_id === envId)?.deployment_type === "staging"
      ? "staging"
      : "production";
  const [toRun, setToRun] = useState<AirflowPipeline | null>(null);

  if (gone(read.error)) return <Refused error={read.error} />;
  const detail = read.data;
  if (!detail) {
    return (
      <PageContainer>
        {read.isError ? <Failed error={read.error} retry={() => void read.refetch()} /> : <ListSkeleton cols={6} />}
      </PageContainer>
    );
  }
  const p = detail.pipeline;
  const failed = p.last_run?.state === "failed" && !p.last_run.interrupted;

  return (
    <PageContainer width="full">
      <DetailHeader
        back={{ to: listPath(workspace, { env: envType === "staging" ? envType : null }), label: "Pipelines" }}
        title={p.dag_id}
        titleClassName="min-w-0 break-all"
        status={failed ? <StatusBadge tone="destructive">Last run failed</StatusBadge> : undefined}
        actions={
          <>
            <PipelineSwitch ws={workspace} pipeline={p} />
            <RunButton pipeline={p} onRun={setToRun} variant="default" />
          </>
        }
        meta={
          <div className="mt-2 grid grid-cols-2 gap-x-6 gap-y-2 text-sm sm:flex sm:flex-wrap">
            <DetailFact icon={Clock} label="Schedule" value={p.schedule ?? "No schedule"} />
            <DetailFact icon={Calendar} label="Next run" value={nextRun(p, runsSchedules(detail.source_state))} />
            <DetailFact icon={User} label="Owner" value={p.owner ?? "—"} />
            <DetailFact
              icon={Package}
              label="Release"
              value={p.release ? `${p.release.label} · ${p.environment.name}` : `— · ${p.environment.name}`}
              to={p.release ? releasePath(workspace, p.project.id, p.release.id) : undefined}
            />
          </div>
        }
      />
      <div className="space-y-3">
        <SourceNote state={detail.source_state} asOf={detail.as_of} />
        {read.isError ? <Failed error={read.error} retry={() => void read.refetch()} /> : null}
        <Tabs
          value={tab}
          // A new history entry each time: Back walks the tabs.
          onValueChange={(v) =>
            setParams((prev) => {
              const next = new URLSearchParams(prev);
              if (v === "runs") next.delete("tab");
              else next.set("tab", v);
              return next;
            })
          }
        >
          <TabsList variant="pill" aria-label="Parts of the pipeline">
            {TABS.map((t) => <TabsTrigger key={t.value} value={t.value}>{t.label}</TabsTrigger>)}
          </TabsList>
          <TabsContent value={tab}>
            {tab === "runs" ? <RunsTab ws={workspace} env={envId} dag={dag} /> : null}
            {tab === "overview" ? <OverviewTab ws={workspace} detail={detail} /> : null}
            {tab === "tasks" ? <TasksTab ws={workspace} env={envId} dag={dag} /> : null}
            {tab === "code" ? <CodeView ws={workspace} env={envId} dag={dag} /> : null}
          </TabsContent>
        </Tabs>
      </div>
      {toRun ? <RunNowDialog ws={workspace} envType={envType} pipeline={toRun} onClose={() => setToRun(null)} /> : null}
    </PageContainer>
  );
}
