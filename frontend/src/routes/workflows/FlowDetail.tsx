import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { lazy, useEffect } from "react";
import { Link, Navigate, useNavigate, useParams } from "react-router-dom";
import { Info, RotateCw } from "lucide-react";
import { useWorkflowGetFlow, useWorkflowListFlowVersions } from "@/api/generated/workflow/workflow";
import { ApiError } from "@/api/client";
import type { FlowDto } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { StateChip } from "@/components/workflows/StateChip";
import { WorkerOffNotice } from "@/components/workflows/WorkerOffNotice";
import { changedSinceVersion, latestVersion, versionSourceOf, VERSION_HELP } from "@/components/workflows/draftState";
import { useFlowEditor } from "@/components/workflows/editor/EditorContext";
import { useFilesHost } from "@/components/workflows/editor/fileTabs";
import { LazyRouteArea } from "@/components/layout/LazyRouteArea";
import { disposeFlowModel } from "@/components/workflows/editor/flowModel";
import { Forbidden } from "@/routes/Forbidden";
import { FlowEditPage, useFlowLayout } from "@/routes/workflows/FlowEditPage";
import { FlowRevisions } from "@/routes/workflows/FlowRevisions";
import ExecutionsList from "@/routes/workflows/ExecutionsList";
import FlowTriggersTab from "@/components/workflows/triggers/FlowTriggersTab";
import { workflowsKeys } from "@/routes/workflows/queryKeys";
import { DetailHeader } from "@/components/layout/DetailHeader";

const FileSessions = lazy(() => import("@/components/workflows/editor/files/FileSessions"));
const FlowMetricsTab = lazy(() => import("@/components/workflows/metrics/FlowMetricsTab"));

export const FLOW_TABS = ["edit", "revisions", "executions", "triggers", "metrics"] as const;
type FlowTab = (typeof FLOW_TABS)[number];
const isFlowTab = (t: string | undefined): t is FlowTab => (FLOW_TABS as readonly string[]).includes(t ?? "");

const errorMessage = (e: unknown, fallback: string) => (e instanceof Error && e.message ? e.message : fallback);

export default function FlowDetail() {
  const { workspace = "", id = "", tab } = useParams();
  if (!isFlowTab(tab)) {
    return <Navigate to={`${legacyWorkflowsBase(workspace)}/flows/${encodeURIComponent(id)}/edit`} replace />;
  }
  return <FlowDetailLoader key={id} ws={workspace} id={id} tab={tab} />;
}

function FlowDetailLoader({ ws, id, tab }: { ws: string; id: string; tab: FlowTab }) {
  const query = useWorkflowGetFlow(ws, id, { query: { queryKey: workflowsKeys.flow(id) } });
  const flow = query.data?.status === 200 ? query.data.data : undefined;
  const listHref = `${legacyWorkflowsBase(ws)}/flows`;

  if (query.isError && !flow) {
    if (query.error instanceof ApiError && query.error.status === 403) return <Forbidden />;
    const notFound = query.error instanceof ApiError && query.error.status === 404;
    return (
      <div className="p-4">
        <h1 className="sr-only">{notFound ? "Flow not found" : "Flow"}</h1>
        {notFound ? (
          <EmptyState
            variant="dashed"
            title="Flow not found"
            description="It may have been deleted, or the link points to another workspace."
            action={
              <Button asChild variant="outline" size="sm">
                <Link to={listHref}>Back to flows</Link>
              </Button>
            }
          />
        ) : (
          <Alert variant="destructive">
            <AlertDescription className="flex flex-wrap items-center gap-3">
              <span>The flow could not be loaded: {errorMessage(query.error, "the request failed")}. Try again.</span>
              <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
                <RotateCw aria-hidden />
                Retry
              </Button>
            </AlertDescription>
          </Alert>
        )}
      </div>
    );
  }
  if (!flow) {
    return (
      <div className="p-4">
        <h1 className="sr-only">Flow</h1>
        <ListSkeleton cols={2} />
      </div>
    );
  }
  return <FlowWorkspace ws={ws} id={id} tab={tab} flow={flow} />;
}

function FlowWorkspace({
  ws,
  id,
  tab,
  flow,
}: {
  ws: string;
  id: string;
  tab: FlowTab;
  flow: FlowDto;
}) {
  const navigate = useNavigate();
  const base = legacyWorkflowsBase(ws);
  const versionsQuery = useWorkflowListFlowVersions(ws, id, { query: { queryKey: workflowsKeys.versions(id) } });
  const versions = versionsQuery.data?.status === 200 ? versionsQuery.data.data : undefined;
  const pageLayout = useFlowLayout(id);
  const files = useFilesHost({ ws, flowKey: id, namespace: flow.namespace, readOnly: true, flowLayout: pageLayout });
  const flowLayout = files.flowLayout;
  const editor = useFlowEditor({
    workspace: ws,
    flowId: id,
    initialSource: flow.source,
    readOnly: true,
    files: files.host,
    onRevealCode: flowLayout.revealCode,
  });
  useEffect(() => () => disposeFlowModel(id), [id]);

  const latest = versions ? latestVersion(versions) : undefined;
  const latestSource = versionSourceOf(latest);
  let changesPill: string | null = null;
  if (versionsQuery.isError) changesPill = "Versions unknown";
  else if (latest && latestSource === undefined) changesPill = "Versions unknown";
  else if (latest && latestSource !== undefined && changedSinceVersion(flow.source, latestSource)) {
    changesPill = `Changes since v${latest.version}`;
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <DetailHeader
        className="px-4 pt-4"
        back={{ to: `${base}/flows`, label: "Flows" }}
        title={flow.flow_id}
        titleClassName="min-w-0 truncate"
        status={
          <div className="flex flex-wrap items-center gap-2">
            <StateChip state={flow.state} kind="flow" />
            <span className="inline-flex items-center gap-1 text-sm text-muted-foreground tabular-nums" data-testid="flow-latest-version">
              {flow.latest_version != null ? `Version v${flow.latest_version}` : "Draft, no version yet"}
              <TooltipProvider>
                <Tooltip>
                  <TooltipTrigger asChild>
                    <button
                      type="button"
                      aria-label="What is a version?"
                      className="rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <Info aria-hidden className="h-3.5 w-3.5" />
                    </button>
                  </TooltipTrigger>
                  <TooltipContent className="max-w-xs">{VERSION_HELP}</TooltipContent>
                </Tooltip>
              </TooltipProvider>
            </span>
            {flow.concurrency?.limit != null && (
              <span className="text-sm text-muted-foreground tabular-nums" data-testid="flow-concurrency">
                {`Concurrency: limit ${flow.concurrency.limit} (${flow.concurrency.behavior ?? "QUEUE"})`}
              </span>
            )}
            {changesPill && <Badge variant="outline">{changesPill}</Badge>}
          </div>
        }
        description={flow.namespace}
      />
      {!flow.worker_enabled && <WorkerOffNotice className="mx-4 mt-3 w-auto" />}
      <Tabs
        value={tab}
        onValueChange={(t) => navigate(`${base}/flows/${encodeURIComponent(id)}/${t}`)}
        className="mt-3 flex min-h-0 flex-1 flex-col"
      >
        <TabsList className="mx-4 self-start">
          <TabsTrigger value="edit">Source</TabsTrigger>
          <TabsTrigger value="revisions">Revisions</TabsTrigger>
          <TabsTrigger value="executions">Executions</TabsTrigger>
          <TabsTrigger value="triggers">Triggers</TabsTrigger>
          <TabsTrigger value="metrics">Metrics</TabsTrigger>
        </TabsList>
        <TabsContent value="edit" className="min-h-0 flex-1">
          <FlowEditPage ctx={editor} flowLayout={flowLayout} />
        </TabsContent>
        <TabsContent value="revisions" className="min-h-0 flex-1 overflow-auto p-4">
          <FlowRevisions ws={ws} flowId={id} savedSource={flow.source} />
        </TabsContent>
        <TabsContent value="executions" className="min-h-0 flex-1 overflow-auto p-4">
          <ExecutionsList pinnedFlowId={id} />
        </TabsContent>
        <TabsContent value="triggers" className="min-h-0 flex-1 overflow-auto p-4">
          <FlowTriggersTab ws={ws} flowId={id} source={flow.source} manage={flow.can_manage} />
        </TabsContent>
        <TabsContent value="metrics" className="min-h-0 flex-1 overflow-auto p-4">
          <LazyRouteArea area="Metrics" fallback={<ListSkeleton cols={2} />}>
            <FlowMetricsTab ws={ws} namespace={flow.namespace} flowKey={flow.flow_id} />
          </LazyRouteArea>
        </TabsContent>
      </Tabs>
      {files.openPaths.length > 0 && (
        <LazyRouteArea area="Files" fallback={null}>
          <FileSessions key={`${id}:${flow.namespace}`} ws={ws} namespace={flow.namespace} paths={files.openPaths} store={files.host.store} />
        </LazyRouteArea>
      )}
    </div>
  );
}
