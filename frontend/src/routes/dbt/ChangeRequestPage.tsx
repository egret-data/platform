import { invalidatePullRequests } from "@/api/pullRequests";
import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { ExternalLink, RefreshCw } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtGetChangeRequestQueryKey,
  getDbtListChangeRequestsQueryKey,
  useDbtChangeRequestPlan,
  useDbtCloseChangeRequest,
  useDbtGetChangeRequest,
  useDbtGetGate,
  useDbtGetCiRun,
  useDbtGetProject,
  useDbtReopenChangeRequest,
  useDbtSyncChangeRequest,
} from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDetailDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { ChecksPanel } from "@/components/dbt/changes/ChecksPanel";
import { PlanPanel } from "@/components/dbt/changes/PlanPanel";
import { FilesPanel } from "@/components/dbt/review/FilesPanel";
import { GateBar } from "@/components/dbt/review/GateBar";
import type { CrTab } from "@/components/dbt/review/GateBar";
import { ImpactPanel } from "@/components/dbt/review/ImpactPanel";
import { ReviewsPanel } from "@/components/dbt/review/ReviewsPanel";
import { PreviewPanel } from "@/components/dbt/changes/PreviewPanel";
import { supportsPreview } from "@/components/dbt/engineSupport";
import { CrDesignCard } from "@/routes/pipelines/designs/CrDesignCard";
import { IssuesOfPullRequest } from "@/routes/pipelines/planning/IssuesOfPullRequest";
import { issuePath } from "@/routes/pipelines/planning/planUi";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import {
  CI_STATE_LABEL,
  CI_STATE_TONE,
  CR_STATUS_LABEL,
  CR_STATUS_TONE,
  SCHEMA_STATE_LABEL,
  SCHEMA_STATE_TONE,
  changesPath,
  crActions,
  crLabel,
  eventText,
  hasSchema,
  isCiActive,
  safeHostUrl,
} from "@/routes/dbt/changes/crStatus";

const TABS: readonly CrTab[] = ["overview", "files", "impact", "reviews", "checks", "plan", "preview"];

function Timeline({ cr, ws, showIssues }: { cr: DbtChangeRequestDetailDto; ws: string; showIssues: boolean }) {
  const events = showIssues
    ? cr.timeline.items
    : cr.timeline.items.filter((e) => e.kind !== "issue_linked" && e.kind !== "issue_unlinked");
  if (events.length === 0) return <p className="text-sm text-muted-foreground">Nothing has happened yet.</p>;
  return (
    <ol className="space-y-3 border-l pl-4" data-testid="cr-timeline">
      {events.map((e) => {
        const data = (e.data ?? {}) as Record<string, unknown>;
        const rawIssue = data.issue;
        const linkedIssue =
          (e.kind === "issue_linked" || e.kind === "issue_unlinked") && rawIssue && typeof rawIssue === "object"
            ? (rawIssue as { number?: unknown; key?: unknown; title?: unknown; state?: unknown; close_reason?: unknown })
            : null;
        const hasIssue = linkedIssue && typeof linkedIssue.number === "number" && typeof linkedIssue.title === "string";
        return (
          <li key={e.id} className="relative text-sm">
            <span aria-hidden className="absolute -left-[1.6rem] top-1.5 h-2 w-2 rounded-full bg-border" />
            <p>
              {eventText(e)}
              {hasIssue ? (
                <>
                  {": "}
                  <Link
                    to={issuePath(ws, linkedIssue.number as number)}
                    className="underline hover:text-primary"
                  >
                    {typeof linkedIssue.key === "string" ? linkedIssue.key : `EG-${linkedIssue.number}`} {String(linkedIssue.title)}
                  </Link>
                  {typeof linkedIssue.state === "string" ? (
                    <span className="text-muted-foreground">
                      {" "}
                      ({linkedIssue.state === "closed"
                        ? linkedIssue.close_reason === "completed" || !linkedIssue.close_reason
                          ? "Closed"
                          : `Closed as ${String(linkedIssue.close_reason).replace("_", " ")}`
                        : "Open"})
                    </span>
                  ) : null}
                </>
              ) : null}
              {e.actor ? <span className="text-muted-foreground"> by {personName(e.actor)}</span> : null}
            </p>
            <p className="text-xs text-muted-foreground">
              <RelativeTime iso={e.at} />
            </p>
          </li>
        );
      })}
    </ol>
  );
}

/** One change request: overview with its timeline, the CI checks, the plan, and a preview for who may. */
export default function ChangeRequestPage() {
  const { workspace: ws = "", projectId = "", n: nParam = "" } = useParams();
  const n = Number(nParam);
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const tab = TABS.find((t) => t === params.get("tab")) ?? "overview";
  const [closing, setClosing] = useState(false);
  const [linkOpen, setLinkOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // `dbt.preview_enabled` is not visible to the client; the first 404 from the preview route switches the tab off for this session.
  const previewOffKey = `egret.dbt.previewOff.${ws}`;
  const [previewOff, setPreviewOff] = useState(() => { try { return sessionStorage.getItem(previewOffKey) === "1"; } catch { return false; } });
  const [previewModel, setPreviewModel] = useState<string | undefined>(undefined);
  const switchPreviewOff = () => { try { sessionStorage.setItem(previewOffKey, "1"); } catch { /* storage may be blocked */ } setPreviewOff(true); };
  const close = useDbtCloseChangeRequest();
  const reopen = useDbtReopenChangeRequest();
  const sync = useDbtSyncChangeRequest();

  const query = useDbtGetChangeRequest(ws, projectId, n, {
    query: {
      retry: false,
      enabled: Number.isInteger(n),
      refetchInterval: (q) => (q.state.data?.status === 200 && isCiActive(q.state.data.data.ci.state) ? 4000 : false),
    },
  });
  const cr = query.data?.status === 200 ? query.data.data : undefined;
  const runId = cr?.ci.run_id ?? "";
  const runQuery = useDbtGetCiRun(ws, projectId, n, runId, {
    query: { retry: false, enabled: runId !== "", refetchInterval: (q) => (q.state.data?.status === 200 && isCiActive(q.state.data.data.status) ? 4000 : false) },
  });
  const run = runQuery.data?.status === 200 ? runQuery.data.data : undefined;
  const gateQuery = useDbtGetGate(ws, projectId, n, { query: { retry: false, enabled: cr !== undefined } });
  const gate = gateQuery.data?.status === 200 ? gateQuery.data.data : undefined;
  const planQuery = useDbtChangeRequestPlan(ws, projectId, n, { query: { retry: false, enabled: cr !== undefined } });
  const plan = planQuery.data?.status === 200 ? planQuery.data.data : undefined;
  const projectQuery = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = projectQuery.data?.status === 200 ? projectQuery.data.data : undefined;
  const back = { to: changesPath(ws, projectId), label: "Pull requests" };

  async function act(fn: () => Promise<unknown>, done: string, fallback: string) {
    setError(null);
    try {
      await fn();
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, n) }),
        qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, projectId) }),
        invalidatePullRequests(qc, ws),
      ]);
      toast.success(done);
    } catch (e) {
      setError(dbtErrorMessage(e, fallback));
    }
  }

  if (!can("dbt:cr:read") || (query.isError && isForbidden(query.error))) {
    return <Forbidden reason={query.error ? refusalReason(query.error, "You need the dbt:cr:read permission to see pull requests.") : "You need the dbt:cr:read permission to see pull requests."} />;
  }
  if (query.isLoading) {
    return (
      <PageContainer>
        <ListSkeleton cols={3} />
      </PageContainer>
    );
  }
  if (query.isError || !cr) {
    const gone = dbtErrorKind(query.error) === "change_request_not_found" || dbtErrorKind(query.error) === "not_found";
    return (
      <PageContainer>
        <DetailHeader back={back} title="Pull request" />
        <Alert variant="destructive">
          <AlertDescription>{gone ? "This pull request does not exist." : dbtErrorMessage(query.error, "Could not load the pull request.")}</AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const actions = crActions(cr);
  const hostUrl = safeHostUrl(cr.host.url);
  const hostName = cr.host.kind === "github" ? "GitHub" : "the Git host";
  const showPreview = actions.preview && !previewOff && supportsPreview(project?.capabilities);
  const setTab = (t: string) => setParams((p) => { const next = new URLSearchParams(p); if (t === "overview") next.delete("tab"); else next.set("tab", t); return next; }, { replace: true });

  return (
    <PageContainer width="narrow">
      <DetailHeader
        back={back}
        title={`${crLabel(cr.number)} ${cr.title}`}
        status={
          <span className="flex items-center gap-2">
            <StatusBadge tone={CR_STATUS_TONE[cr.status]}>{CR_STATUS_LABEL[cr.status]}</StatusBadge>
            {cr.draft ? <StatusBadge tone="neutral">Draft</StatusBadge> : null}
          </span>
        }
        description={
          <span className="font-mono text-xs">
            {cr.head_branch} → {cr.base_branch}
          </span>
        }
        actions={
          <>
            {hostUrl ? (
              <Button variant="ghost" size="sm" asChild>
                <a href={hostUrl} target="_blank" rel="noreferrer">
                  <ExternalLink className="mr-1 h-4 w-4" /> View on {hostName}
                </a>
              </Button>
            ) : null}
            {actions.close ? (
              <Button variant="outline" size="sm" onClick={() => setClosing(true)}>
                Close
              </Button>
            ) : null}
            {actions.reopen ? (
              <Button size="sm" disabled={reopen.isPending} onClick={() => void act(() => reopen.mutateAsync({ workspace: ws, id: projectId, n }), "Pull request reopened", "Could not reopen the pull request.")}>
                Reopen
              </Button>
            ) : null}
          </>
        }
      />
      {error ? (
        <Alert variant="destructive" role="alert" className="mb-4">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      {cr.sync.state !== "ok" ? (
        <Alert className="mb-4">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{cr.sync.state === "disconnected" ? "The Git host is not reachable, so this page may be out of date." : "This page may be out of date with the Git host."}</span>
            {actions.edit ? (
              <Button variant="outline" size="sm" disabled={sync.isPending} onClick={() => void act(() => sync.mutateAsync({ workspace: ws, id: projectId, n }), "Synced with the Git host", "Could not sync with the Git host.")}>
                <RefreshCw className="mr-1 h-4 w-4" /> Sync now
              </Button>
            ) : null}
          </AlertDescription>
        </Alert>
      ) : null}

      <GateBar
        ws={ws}
        projectId={projectId}
        cr={cr}
        hostUrl={hostUrl}
        onTab={(t) => setTab(t)}
        design={cr.design}
        onLinkDesign={() => { setTab("overview"); setLinkOpen(true); }}
      />

      <Tabs value={tab === "preview" && !showPreview ? "overview" : tab} onValueChange={setTab}>
        <div className="flex items-center gap-x-4 border-b">
        <TabsList variant="underline" aria-label="Pull request sections" className="min-w-0 flex-1 border-b-0">
          <TabsTrigger value="overview">Overview</TabsTrigger>
          <TabsTrigger value="files">Files</TabsTrigger>
          <TabsTrigger value="impact">Impact</TabsTrigger>
          <TabsTrigger value="reviews">Reviews</TabsTrigger>
          <TabsTrigger value="checks">Checks</TabsTrigger>
          <TabsTrigger value="plan">Plan</TabsTrigger>
          {showPreview ? <TabsTrigger value="preview">Preview</TabsTrigger> : null}
        </TabsList>
        <button type="button" className="shrink-0 rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" data-testid="ci-pill" aria-label={`${CI_STATE_LABEL[cr.ci.state]}. Open checks`} onClick={() => setTab("checks")}>
          <StatusBadge tone={CI_STATE_TONE[cr.ci.state]}>{CI_STATE_LABEL[cr.ci.state]}</StatusBadge>
        </button>
        </div>

        <TabsContent value="overview" className="space-y-8 pt-4">
          {cr.description ? <p className="whitespace-pre-wrap break-words text-sm">{cr.description}</p> : null}
          <dl className="grid grid-cols-[8rem_1fr] gap-x-4 gap-y-2 text-sm">
            <dt className="text-muted-foreground">Author</dt>
            <dd>{cr.author.user ? personName(cr.author.user) : cr.author.host_login}</dd>
            <dt className="text-muted-foreground">Head commit</dt>
            <dd className="font-mono text-xs">{cr.head_sha.slice(0, 7)}</dd>
            <dt className="text-muted-foreground">CI</dt>
            <dd>
              <StatusBadge tone={CI_STATE_TONE[cr.ci.state]}>{CI_STATE_LABEL[cr.ci.state]}</StatusBadge>
            </dd>
            {hasSchema(cr) ? (
              <>
                <dt className="text-muted-foreground">CI schema</dt>
                <dd data-testid="cr-schema" className="flex flex-wrap items-center gap-2">
                  {cr.schema.name ? <span className="font-mono text-xs">{cr.schema.name}</span> : null}
                  <StatusBadge tone={SCHEMA_STATE_TONE[cr.schema.state]}>{SCHEMA_STATE_LABEL[cr.schema.state]}</StatusBadge>
                </dd>
              </>
            ) : null}
            {cr.host.mergeable === false ? (
              <>
                <dt className="text-muted-foreground">Merge</dt>
                <dd>Has conflicts with {cr.base_branch}; resolve them on {hostName}.</dd>
              </>
            ) : null}
          </dl>
          <IssuesOfPullRequest ws={ws} projectId={projectId} crNumber={n} merged={cr.status === "merged"} />
          <CrDesignCard ws={ws} projectId={projectId} n={n} design={cr.design} pickerOpen={linkOpen} onPickerOpenChange={setLinkOpen} />
          <section aria-labelledby="cr-timeline" className="space-y-3">
            <h2 id="cr-timeline" className="text-base font-semibold">
              Timeline
            </h2>
            <Timeline cr={cr as DbtChangeRequestDetailDto} ws={ws} showIssues={can("dbt:plan:read")} />
          </section>
        </TabsContent>
        <TabsContent value="files" className="pt-4">
          <FilesPanel ws={ws} projectId={projectId} n={n} hostUrl={hostUrl} />
        </TabsContent>
        <TabsContent value="impact" className="pt-4">
          <ImpactPanel ws={ws} projectId={projectId} n={n} />
        </TabsContent>
        <TabsContent value="reviews" className="pt-4">
          <ReviewsPanel ws={ws} projectId={projectId} cr={cr} gate={gate} />
        </TabsContent>
        <TabsContent value="checks" className="pt-4">
          <ChecksPanel ws={ws} projectId={projectId} cr={cr} run={run} onPreviewRows={showPreview ? (name) => { setPreviewModel(name); setTab("preview"); } : undefined} />
        </TabsContent>
        <TabsContent value="plan" className="pt-4">
          <PlanPanel ws={ws} projectId={projectId} n={n} ciState={cr.ci.state} onOpenChecks={() => setTab("checks")} />
        </TabsContent>
        {showPreview ? (
          <TabsContent value="preview" className="pt-4">
            <PreviewPanel ws={ws} projectId={projectId} n={n} plan={plan} onSwitchedOff={switchPreviewOff} initialModel={previewModel} />
          </TabsContent>
        ) : null}
      </Tabs>

      <ConfirmActionDialog
        open={closing}
        onOpenChange={setClosing}
        title={`Close ${crLabel(cr.number)}?`}
        description="The pull request is closed on the Git host and its CI schema is dropped. You can reopen it later."
        confirmLabel="Close pull request"
        onConfirm={() => void act(() => close.mutateAsync({ workspace: ws, id: projectId, n }), "Pull request closed", "Could not close the pull request.")}
      />
    </PageContainer>
  );
}
