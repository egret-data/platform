import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { Workflow } from "lucide-react";
import type { AirflowWorkspaceEnvironment } from "@/api/generated/model";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ENTITY_LINK_CLASS } from "@/components/ui/entity-link";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PHONE_VIEWPORT_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";
import { errorText } from "@/lib/errorText";
import { errorStatus } from "@/lib/httpStatus";
import { Forbidden } from "@/routes/Forbidden";
import { NotFound } from "@/routes/NotFound";
import { listPath, pipelinePath } from "./airflowPaths";
import type { AirflowPipeline } from "./airflowRunTypes";
import { useSwitch } from "./PipelineSwitch";
import { RecentRuns } from "./RecentRuns";
import { RunButton, RunNowDialog } from "./RunNowDialog";
import { runState } from "./runStates";
import { ago, clock, dayTime, runsSchedules, until } from "./runTexts";
import { usePipelines, type ListFilter } from "./runsApi";
import { SourceNote } from "./SourceNote";

const TABS = [
  { value: "all", label: "All", empty: "" },
  { value: "failed", label: "Failed", empty: "No pipeline failed." },
  { value: "paused", label: "Paused", empty: "No pipeline is paused." },
] as const;

const NO_DAGS = "No DAGs yet. Add a file to the DAG folder of your project and deploy a release.";
const NO_AIRFLOW = "This environment does not use Airflow.";

function Name({ ws, p }: { ws: string; p: AirflowPipeline }) {
  return (
    <div className="min-w-0">
      <Link to={pipelinePath(ws, p.environment.id, p.dag_id)} className={`${ENTITY_LINK_CLASS} break-all font-medium`}>
        {p.dag_id}
      </Link>
      <p className="text-xs text-muted-foreground">{p.project.name}</p>
      {!p.in_release ? <p className="text-xs text-muted-foreground">Not in the current release</p> : null}
      {p.broken ? <p className="text-xs text-muted-foreground">The file does not load</p> : null}
    </div>
  );
}

function LastRun({ p }: { p: AirflowPipeline }) {
  const run = p.last_run;
  if (!run) return <span className="text-muted-foreground">Never run</span>;
  const shown = runState(run);
  return (
    <div className="space-y-0.5">
      <StatusBadge tone={shown.tone} icon={shown.icon}>{shown.label}</StatusBadge>
      <p className="text-xs text-muted-foreground">{ago(run.started_at ?? run.run_after)}</p>
    </div>
  );
}

function NextRun({ p, planned }: { p: AirflowPipeline; planned: boolean }) {
  if (p.overdue_since) {
    return <StatusBadge tone="highlight">{`Should have started at ${clock(p.overdue_since)}`}</StatusBadge>;
  }
  if (p.switch === "off_after_run") return <span className="text-muted-foreground">Off after the current run</span>;
  if (p.switch !== "on") return <StatusBadge tone="highlight">Paused</StatusBadge>;
  if (!planned || !p.next_run_at) return <span className="text-muted-foreground">—</span>;
  return (
    <div className="tabular-nums">
      <p>{dayTime(p.next_run_at)}</p>
      <p className="text-xs text-muted-foreground">{until(p.next_run_at)}</p>
    </div>
  );
}

const Bars = ({ ws, p }: { ws: string; p: AirflowPipeline }) => <RecentRuns ws={ws} dag={p.dag_id} runs={p.recent} />;

type Row = { ws: string; p: AirflowPipeline; planned: boolean; onRun: (p: AirflowPipeline) => void };

const rowKey = (p: AirflowPipeline) => `${p.environment.id}/${p.project.id}/${p.dag_id}`;

function TableRow({ ws, p, planned, onRun }: Row) {
  const { control, note } = useSwitch(ws, p);
  return (
    <>
      <tr className="border-b last:border-b-0">
        <td className="px-3 py-2">{control}</td>
        <td className="max-w-[16rem] px-3 py-2"><Name ws={ws} p={p} /></td>
        <td className="px-3 py-2">{p.schedule ?? "No schedule"}</td>
        <td className="px-3 py-2"><LastRun p={p} /></td>
        <td className="px-3 py-2"><Bars ws={ws} p={p} /></td>
        <td className="whitespace-nowrap px-3 py-2"><NextRun p={p} planned={planned} /></td>
        <td className="px-3 py-2">{p.owner ?? "—"}</td>
        <td className="px-3 py-2 text-right"><RunButton pipeline={p} onRun={onRun} /></td>
      </tr>
      {note ? (
        <tr className="border-b last:border-b-0">
          <td colSpan={8} className="px-3 pb-2">{note}</td>
        </tr>
      ) : null}
    </>
  );
}

function PipelineTable({ ws, items, planned, onRun }: Omit<Row, "p"> & { items: AirflowPipeline[] }) {
  return (
    <ScrollX className="rounded-md border">
      {/* Hand-written (FE-PAGE-4): a row holds controls of its own and a sentence may follow it. */}
      <table className="w-full text-sm">
        <thead className="border-b text-left text-xs text-muted-foreground">
          <tr>
            {["On", "DAG", "Schedule", "Last run", "Recent runs", "Next run", "Owner"].map((h) => (
              <th key={h} scope="col" className="px-3 py-2 font-medium">{h}</th>
            ))}
            <th scope="col" className="px-3 py-2"><span className="sr-only">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          {items.map((p) => <TableRow key={rowKey(p)} ws={ws} p={p} planned={planned} onRun={onRun} />)}
        </tbody>
      </table>
    </ScrollX>
  );
}

function Card({ ws, p, planned, onRun }: Row) {
  const { control, note } = useSwitch(ws, p);
  return (
    <li className="space-y-3 rounded-md border p-3 text-sm">
      <div className="flex items-start justify-between gap-3">
        <Name ws={ws} p={p} />
        <div className="shrink-0">{control}</div>
      </div>
      {note}
      <p className="text-muted-foreground">{[p.schedule ?? "No schedule", p.owner].filter(Boolean).join(" · ")}</p>
      <div className="flex flex-wrap items-end justify-between gap-3">
        <LastRun p={p} />
        <Bars ws={ws} p={p} />
      </div>
      <div className="flex items-center justify-between gap-3 border-t pt-3">
        <span className="text-muted-foreground">Next run</span>
        <div className="text-right"><NextRun p={p} planned={planned} /></div>
      </div>
      <div className="flex justify-end"><RunButton pipeline={p} onRun={onRun} /></div>
    </li>
  );
}

export function AirflowPipelinesPage({ environments }: { environments: AirflowWorkspaceEnvironment[] }) {
  const { workspace = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const env = params.get("env") === "staging" ? "staging" : "production";
  const tab = TABS.find((t) => t.value === params.get("tab")) ?? TABS[0];
  const project = params.get("project");
  const phone = useIsNarrowViewport(PHONE_VIEWPORT_PX);
  const filter: ListFilter = { env_type: env, project, state: tab.value };
  const read = usePipelines(workspace, filter);
  const [toRun, setToRun] = useState<AirflowPipeline | null>(null);

  const set = (key: string, value: string | null) =>
    setParams((prev) => {
      const next = new URLSearchParams(prev);
      if (value === null) next.delete(key);
      else next.set(key, value);
      return next;
    });

  // A refused or vanished read takes the rows with it: react-query would keep showing them.
  if (errorStatus(read.error) === 403) return <Forbidden />;
  if (errorStatus(read.error) === 404) return <NotFound />;

  const head = read.data?.pages[0];
  const items = read.data?.pages.flatMap((p) => p.items) ?? [];
  const release = items[0]?.release;
  const oneRelease = release && items.every((i) => i.release?.id === release.id) ? release.label : null;
  const projects = [...new Map(environments.map((e) => [e.project_id, e.project_name])).entries()];
  const hasAirflow = environments.some(
    (e) => e.deployment_type === env && e.instance_id && (!project || e.project_id === project),
  );

  const body = () => {
    if (!head) return read.isError ? null : <ListSkeleton cols={6} />;
    if (items.length === 0) {
      const title = head.source_state === "none" || !hasAirflow ? NO_AIRFLOW : head.counts.all === 0 ? NO_DAGS : tab.empty;
      return <EmptyState icon={Workflow} title={title} />;
    }
    const planned = runsSchedules(head.source_state);
    if (!phone) return <PipelineTable ws={workspace} items={items} planned={planned} onRun={setToRun} />;
    return (
      <ul className="space-y-3">
        {items.map((p) => <Card key={rowKey(p)} ws={workspace} p={p} planned={planned} onRun={setToRun} />)}
      </ul>
    );
  };

  return (
    <ListPageShell
      title="Pipelines"
      description={
        <>
          {`The DAGs that run in the chosen environment${oneRelease ? `, from release ${oneRelease}` : ""}.`}
          <span className="block">
            {"Your YAML pipelines are in "}
            <Link to={`${listPath(workspace, {})}?list=yaml`} className="font-medium text-foreground underline underline-offset-4">
              their own list
            </Link>
            .
          </span>
        </>
      }
      action={
        <>
          {projects.length > 1 ? (
            <Select value={project ?? "all"} onValueChange={(v) => set("project", v === "all" ? null : v)}>
              <SelectTrigger aria-label="Project" className="w-40"><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All projects</SelectItem>
                {projects.map(([id, name]) => <SelectItem key={id} value={id}>{name}</SelectItem>)}
              </SelectContent>
            </Select>
          ) : null}
          <Select value={env} onValueChange={(v) => set("env", v === "production" ? null : v)}>
            <SelectTrigger aria-label="Environment" className="w-36"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem value="production">Production</SelectItem>
              <SelectItem value="staging">Staging</SelectItem>
            </SelectContent>
          </Select>
        </>
      }
    >
      <div className="space-y-3">
        {head ? <SourceNote state={head.source_state} asOf={head.as_of} /> : null}
        <Tabs value={tab.value} onValueChange={(v) => set("tab", v === "all" ? null : v)}>
          <TabsList variant="pill" aria-label="Which pipelines">
            {TABS.map((t) => (
              <TabsTrigger key={t.value} value={t.value}>
                {t.label}
                {head ? <span className="ml-1.5 tabular-nums">{` ${head.counts[t.value]}`}</span> : null}
              </TabsTrigger>
            ))}
          </TabsList>
          <TabsContent value={tab.value} className="space-y-3">
            {read.isError ? (
              <Alert variant="destructive">
                <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
                  <span>{errorText(read.error, "The pipelines could not be read.")}</span>
                  <Button variant="outline" size="sm" onClick={() => void read.refetch()}>Retry</Button>
                </AlertDescription>
              </Alert>
            ) : null}
            {body()}
            {read.hasNextPage ? (
              <Button variant="outline" size="sm" disabled={read.isFetchingNextPage} onClick={() => void read.fetchNextPage()}>
                Show more
              </Button>
            ) : null}
          </TabsContent>
        </Tabs>
      </div>
      {toRun ? <RunNowDialog ws={workspace} envType={env} pipeline={toRun} onClose={() => setToRun(null)} /> : null}
    </ListPageShell>
  );
}
