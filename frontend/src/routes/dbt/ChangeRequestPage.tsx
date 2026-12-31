import { invalidatePullRequests } from "@/api/pullRequests";
import { useEffect, useState } from "react";
import { useParams, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  AlertTriangle,
  CheckCircle2,
  ClipboardList,
  ExternalLink,
  Eye,
  FileDiff,
  GitCommitHorizontal,
  ListChecks,
  MessageSquare,
  RefreshCw,
  Zap,
  type LucideIcon,
} from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import {
  getDbtGetChangeRequestQueryKey,
  getDbtGetGateQueryKey,
  getDbtListChangeRequestsQueryKey,
  useDbtChangeRequestPlan,
  useDbtCloseChangeRequest,
  useDbtGetChangeRequest,
  useDbtGetGate,
  useDbtGetCiRun,
  useDbtGetProject,
  useDbtListCrFiles,
  useDbtListReviews,
  useDbtReopenChangeRequest,
  useDbtSyncChangeRequest,
  useDbtUpdateChangeRequest,
} from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDetailDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { ChecksPanel } from "@/components/dbt/changes/ChecksPanel";
import { PlanPanel } from "@/components/dbt/changes/PlanPanel";
import { FilesPanel, filesKey } from "@/components/dbt/review/FilesPanel";
import { useShownHead } from "@/components/dbt/review/shownHead";
import { GateBar } from "@/components/dbt/review/GateBar";
import type { CrTab } from "@/components/dbt/review/GateBar";
import { ImpactPanel } from "@/components/dbt/review/ImpactPanel";
import { ReviewForm, useReviewDraft } from "@/components/dbt/review/ReviewForm";
import { Reviewers } from "@/components/dbt/review/Reviewers";
import { PrCommentBox, PrTimeline } from "@/components/dbt/review/Conversation";
import { useMarkPullRequestRead } from "@/routes/pipelines/planning/mentions";
import { CommitsPanel } from "@/components/dbt/changes/CommitsPanel";
import { gateHeadline, GREEN_BUTTON } from "@/components/dbt/review/reviewStatus";
import { PrDescription } from "@/components/dbt/review/PrDescription";
import { PrHeader, useKnownCommitCount } from "@/components/dbt/review/PrHeader";
import { PreviewPanel } from "@/components/dbt/changes/PreviewPanel";
import { supportsPreview } from "@/components/dbt/engineSupport";
import { CrDesignCard } from "@/routes/pipelines/designs/CrDesignCard";
import { IssuesOfPullRequest } from "@/routes/pipelines/planning/IssuesOfPullRequest";
import {
  CI_STATE_LABEL,
  CI_STATE_TONE,
  SCHEMA_STATE_LABEL,
  SCHEMA_STATE_TONE,
  changesPath,
  crActions,
  crLabel,
  hasSchema,
  isCiActive,
  orderedChecks,
  safeHostUrl,
} from "@/routes/dbt/changes/crStatus";

type PageTab = "conversation" | "commits" | "checks" | "files" | "impact" | "plan" | "preview";
const TABS: readonly PageTab[] = ["conversation", "commits", "checks", "files", "impact", "plan", "preview"];

/** The tab of a `?tab=` value. Links made before the reviews moved into the conversation still work. */
function tabOf(value: string | null): PageTab {
  return TABS.find((t) => t === value) ?? "conversation";
}

/** A tab of the page: its icon, its name, and a count where one is already loaded. */
function PageTabTrigger({ value, icon: Icon, label, count }: { value: PageTab; icon: LucideIcon; label: string; count?: string | number | null }) {
  return (
    <TabsTrigger value={value}>
      <Icon aria-hidden="true" />
      {label}
      {count ? (
        <>
          {" "}
          <span className="rounded-full bg-muted px-1.5 text-xs font-medium tabular-nums text-muted-foreground">{count}</span>
        </>
      ) : null}
    </TabsTrigger>
  );
}

/** One pull request: the conversation with its merge box, commits, CI checks, files, plan, and a preview for who may. */
export default function ChangeRequestPage() {
  const { workspace: ws = "", projectId = "", n: nParam = "" } = useParams();
  const n = Number(nParam);
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const tab = tabOf(params.get("tab"));
  // Where a jump to the conversation ends up: the merge box or the review form.
  const [jump, setJump] = useState<"merge-box" | "your-review-h" | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const review = useReviewDraft();
  const [closing, setClosing] = useState(false);
  const [linkOpen, setLinkOpen] = useState(false);
  const [askOpen, setAskOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // `dbt.preview_enabled` is not visible to the client; the first 404 from the preview route switches the tab off for this session.
  const previewOffKey = `egret.dbt.previewOff.${ws}`;
  const [previewOff, setPreviewOff] = useState(() => { try { return sessionStorage.getItem(previewOffKey) === "1"; } catch { return false; } });
  const [previewModel, setPreviewModel] = useState<string | undefined>(undefined);
  const switchPreviewOff = () => { try { sessionStorage.setItem(previewOffKey, "1"); } catch { /* storage may be blocked */ } setPreviewOff(true); };
  const close = useDbtCloseChangeRequest();
  const reopen = useDbtReopenChangeRequest();
  const sync = useDbtSyncChangeRequest();
  const update = useDbtUpdateChangeRequest();

  const query = useDbtGetChangeRequest(ws, projectId, n, {
    query: {
      retry: false,
      enabled: Number.isInteger(n),
      refetchInterval: (q) => (q.state.data?.status === 200 && isCiActive(q.state.data.data.ci.state) ? 4000 : false),
    },
  });
  const cr = query.data?.status === 200 ? query.data.data : undefined;
  useMarkPullRequestRead(ws, projectId, cr?.number);
  const runId = cr?.ci.run_id ?? "";
  const runQuery = useDbtGetCiRun(ws, projectId, n, runId, {
    query: { retry: false, enabled: runId !== "", refetchInterval: (q) => (q.state.data?.status === 200 && isCiActive(q.state.data.data.status) ? 4000 : false) },
  });
  const run = runQuery.data?.status === 200 ? runQuery.data.data : undefined;
  const gateQuery = useDbtGetGate(ws, projectId, n, {
    query: { retry: false, enabled: cr !== undefined, refetchInterval: cr && isCiActive(cr.ci.state) ? 4000 : false },
  });
  const gate = gateQuery.data?.status === 200 ? gateQuery.data.data : undefined;
  const head = useShownHead(`${projectId}/${n}`, cr?.head_sha);
  const planQuery = useDbtChangeRequestPlan(ws, projectId, n, { query: { retry: false, enabled: cr !== undefined } });
  const plan = planQuery.data?.status === 200 ? planQuery.data.data : undefined;
  const reviewsQuery = useDbtListReviews(ws, projectId, n, { query: { retry: false, enabled: cr !== undefined } });
  const projectQuery = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = projectQuery.data?.status === 200 ? projectQuery.data.data : undefined;
  const commits = useKnownCommitCount(ws, projectId, n);
  // Read what Files changed loaded; no request only for a number.
  const filesQuery = useDbtListCrFiles(ws, projectId, n, { query: { queryKey: filesKey(ws, projectId, n, head.sha ?? ""), enabled: false, retry: false } });
  const files = filesQuery.data?.status === 200 ? filesQuery.data.data : undefined;
  const back = { to: changesPath(ws, projectId), label: "Pull requests" };

  useEffect(() => {
    if (!jump || tab !== "conversation") return;
    // The content of a tab mounts one render after the tab changes, so look for the target after that.
    const timer = setTimeout(() => {
      // Someone who may not review has no form: the merge box says why.
      const target = document.getElementById(jump) ?? (jump === "your-review-h" && gate ? document.getElementById("merge-box") : null);
      if (!target) return;
      target.scrollIntoView?.({ block: "start" });
      target.focus({ preventScroll: true });
      setJump(null);
    });
    return () => clearTimeout(timer);
  }, [jump, tab, gate]);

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
  const setTab = (t: string) => setParams((p) => { const next = new URLSearchParams(p); if (t === "conversation") next.delete("tab"); else next.set("tab", t); return next; }, { replace: true });
  const goTo = (t: CrTab) => {
    if (t === "reviews") {
      setTab("conversation");
      setJump("your-review-h");
    } else {
      setTab(t === "overview" ? "conversation" : t);
    }
  };
  const reviewList = reviewsQuery.data?.status === 200 ? reviewsQuery.data.data.items : undefined;
  const detail = cr as DbtChangeRequestDetailDto;
  // Only a whole timeline can be counted.
  const comments = detail.timeline.next_cursor ? null : detail.timeline.items.filter((e) => e.comment && !e.comment.deleted).length;
  const mayReview = cr.status === "open" && gate?.viewer.can_review === true;
  const shownSha = head.sha ?? cr.head_sha;
  // A push since the reader arrived; a merged or closed pull request gets none.
  const moved = cr.status === "open" && [cr.head_sha, gate?.head_sha].some((sha) => sha !== undefined && sha !== shownSha);
  const reloadHead = async () => {
    review.setError(null);
    await Promise.all(
      [getDbtGetChangeRequestQueryKey(ws, projectId, n), getDbtGetGateQueryKey(ws, projectId, n)].map((queryKey) => qc.invalidateQueries({ queryKey })),
    );
    head.reload();
  };
  const shown = { sha: shownSha, moved, onReload: () => void reloadHead() };
  const canComment = can("dbt:cr:create");
  const askForReview = () => {
    // The menu hangs from the gear beside Reviewers, which may be off screen.
    document.getElementById("reviewers-h")?.scrollIntoView?.({ block: "center" });
    setAskOpen(true);
  };

  return (
    <PageContainer width="narrow">
      <PrHeader
        back={back}
        cr={detail}
        commits={commits}
        pullHref={(number) => `/pipelines/${ws}/changes/${projectId}/${number}`}
        onRename={
          cr.status === "open" && cr.viewer_can.edit
            ? async (title, expected_title) => {
                try {
                  await update.mutateAsync({ workspace: ws, id: projectId, n, data: { title, expected_title } });
                } finally {
                  await qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, n) });
                }
              }
            : undefined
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

      {gate || gateQuery.isError ? (
        <div className="sticky top-0 z-10 mb-2 border-b bg-background py-2">
          <button
            type="button"
            data-testid="merge-line"
            className="flex min-h-11 w-full items-center gap-2 rounded-sm text-left text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring sm:min-h-0"
            onClick={() => {
              setTab("conversation");
              setJump("merge-box");
            }}
          >
            {cr.status === "merged" || gate?.can_merge ? (
              <CheckCircle2 className="h-4 w-4 shrink-0 text-success" aria-hidden />
            ) : (
              <AlertTriangle className="h-4 w-4 shrink-0 text-highlight" aria-hidden />
            )}
            <span className="min-w-0 truncate">{gate ? gateHeadline(cr, gate) : "Could not load the merge status"}</span>
            <span className="ml-auto shrink-0 text-primary">Go to merge status</span>
          </button>
        </div>
      ) : null}

      <Tabs value={tab === "preview" && !showPreview ? "conversation" : tab} onValueChange={setTab}>
        <div className="flex flex-col-reverse items-start gap-x-4 gap-y-2 border-b sm:flex-row sm:items-center">
          <TabsList variant="underline" aria-label="Pull request sections" className="w-full min-w-0 border-b-0 sm:w-auto sm:flex-1">
            <PageTabTrigger value="conversation" icon={MessageSquare} label="Conversation" count={comments} />
            <PageTabTrigger value="commits" icon={GitCommitHorizontal} label="Commits" count={commits?.text} />
            <PageTabTrigger value="checks" icon={ListChecks} label="Checks" count={run ? orderedChecks(run).length : null} />
            <PageTabTrigger value="files" icon={FileDiff} label="Files changed" count={files?.files.length} />
            <PageTabTrigger value="impact" icon={Zap} label="Impact" />
            <PageTabTrigger value="plan" icon={ClipboardList} label="Plan" />
            {showPreview ? <PageTabTrigger value="preview" icon={Eye} label="Preview" /> : null}
          </TabsList>
          <button type="button" className="shrink-0 rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" data-testid="ci-pill" aria-label={`${CI_STATE_LABEL[cr.ci.state]}. Open checks`} onClick={() => setTab("checks")}>
            <StatusBadge tone={CI_STATE_TONE[cr.ci.state]}>{CI_STATE_LABEL[cr.ci.state]}</StatusBadge>
          </button>
        </div>

        <TabsContent value="conversation" className="pt-4">
          <div className="grid grid-cols-[minmax(0,1fr)] gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
            <div className="min-w-0 space-y-4">
              <PrDescription ws={ws} projectId={projectId} cr={cr} />
              <section aria-label="Timeline">
                <PrTimeline ws={ws} projectId={projectId} cr={detail} showIssues={can("dbt:plan:read")} />
              </section>
              <div id="merge-box" tabIndex={-1} className="scroll-mt-16 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                <GateBar
                  ws={ws}
                  projectId={projectId}
                  cr={cr}
                  hostUrl={hostUrl}
                  onTab={goTo}
                  onAsk={canComment && cr.status === "open" ? askForReview : undefined}
                  design={cr.design}
                  onLinkDesign={() => setLinkOpen(true)}
                />
              </div>
              <ReviewForm ws={ws} projectId={projectId} cr={cr} gate={gate} draft={review} shown={shown.sha} onReload={shown.moved ? shown.onReload : undefined} />
              {canComment ? <PrCommentBox ws={ws} projectId={projectId} n={n} onClose={actions.close ? () => setClosing(true) : undefined} /> : null}
            </div>
            <aside aria-label="Pull request details" className="min-w-0 divide-y [&>*]:py-4 [&>*:first-child]:pt-0">
              <Reviewers ws={ws} projectId={projectId} n={n} gate={gate} gateSettled={gate !== undefined || gateQuery.isError} reviews={reviewList} open={cr.status === "open"} askOpen={askOpen} onAskOpenChange={setAskOpen} />
              <IssuesOfPullRequest ws={ws} projectId={projectId} crNumber={n} merged={cr.status === "merged"} />
              <CrDesignCard ws={ws} projectId={projectId} n={n} design={cr.design} pickerOpen={linkOpen} onPickerOpenChange={setLinkOpen} />
              <section aria-labelledby="cr-details-h" className="space-y-2">
                <h2 id="cr-details-h" className="text-base font-semibold">
                  Details
                </h2>
                <dl className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-3 gap-y-2 text-sm">
                  <dt className="text-muted-foreground">Head commit</dt>
                  <dd className="font-mono text-xs">{cr.head_sha.slice(0, 7)}</dd>
                  {hasSchema(cr) ? (
                    <>
                      <dt className="text-muted-foreground">CI schema</dt>
                      <dd data-testid="cr-schema" className="flex flex-wrap items-center gap-2">
                        {cr.schema.name ? <span className="break-all font-mono text-xs">{cr.schema.name}</span> : null}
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
              </section>
            </aside>
          </div>
        </TabsContent>
        <TabsContent value="commits" className="pt-4">
          <CommitsPanel ws={ws} projectId={projectId} n={n} />
        </TabsContent>
        <TabsContent value="checks" className="pt-4">
          <ChecksPanel ws={ws} projectId={projectId} cr={cr} run={run} onPreviewRows={showPreview ? (name) => { setPreviewModel(name); setTab("preview"); } : undefined} />
        </TabsContent>
        <TabsContent value="files" className="space-y-4 pt-4">
          <FilesPanel
            ws={ws}
            projectId={projectId}
            n={n}
            hostUrl={hostUrl}
            shown={shown}
            action={
              mayReview ? (
                <Button size="sm" className={GREEN_BUTTON} aria-expanded={reviewing} onClick={() => setReviewing((v) => !v)}>
                  Review changes
                </Button>
              ) : null
            }
            below={
              mayReview && reviewing ? (
                <div className="rounded-md border p-4">
                  <ReviewForm ws={ws} projectId={projectId} cr={cr} gate={gate} draft={review} shown={shown.sha} />
                </div>
              ) : null
            }
          />
        </TabsContent>
        <TabsContent value="impact" className="pt-4">
          <ImpactPanel ws={ws} projectId={projectId} n={n} />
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
