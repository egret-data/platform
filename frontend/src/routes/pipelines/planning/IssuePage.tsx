import { useEffect, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { MoreHorizontal } from "lucide-react";
import { useMe } from "@/api/hooks";
import { ApiError } from "@/api/client";
import { planningKeys, usePlanningDeleteIssue, usePlanningIssue, useUpdatePlanningIssue } from "@/api/planning";
import type { DbtPlanningIssueDetail, DbtPlanningUpdateIssue } from "@/api/generated/model";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { BackLink } from "@/components/layout/DetailHeader";
import { StatePage } from "@/components/layout/StatePage";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";
import { pipelinesPath } from "@/lib/pipelinesRoutes";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { CommentBox } from "./CommentBox";
import { DescriptionBox, TextConflict } from "./DescriptionBox";
import { clearPlanDraft, planDraftKey, readPlanDraft, writePlanDraft, type PlanDraft } from "./planDrafts";
import { IssueSide } from "./IssueSide";
import { useMarkIssueRead } from "./mentions";
import { IssueStateBadge, PullRequestIcon, StateIcon, SubIssueProgress } from "./IssueBadges";
import { NewIssueDialog } from "./NewIssueDialog";
import { SubIssues } from "./SubIssues";
import { Timeline } from "./Timeline";
import { usePlanShortcuts } from "./usePlanShortcuts";
import {
  PLAN_READ_REASON,
  issuePath,
  issuesPath,
  parseIssueKey,
  planErrorMessage,
  staleCurrent,
  type StaleCurrent,
} from "./planUi";

const CHIP_CLASS =
  "inline-flex items-center gap-1.5 rounded-full border border-border px-2.5 py-1 text-xs font-semibold hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset";

function IssueHeader({
  ws,
  issue,
  canEdit,
  canWrite,
  canDelete,
  patch,
  onNewIssue,
  onDelete,
}: {
  ws: string;
  issue: DbtPlanningIssueDetail;
  canEdit: boolean;
  canWrite: boolean;
  canDelete: boolean;
  patch: (data: DbtPlanningUpdateIssue) => Promise<unknown>;
  onNewIssue: () => void;
  onDelete: () => void;
}) {
  const qc = useQueryClient();
  const me = useMe();
  const key = me.data?.user_id ? planDraftKey(me.data.user_id, ws, issue.number, "title") : null;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(issue.title);
  const [baseVersion, setBaseVersion] = useState(issue.text_version);
  const [error, setError] = useState<string | null>(null);
  const [conflict, setConflict] = useState<StaleCurrent | null>(null);
  const [saving, setSaving] = useState(false);
  const [storedDraft, setStoredDraft] = useState<PlanDraft | null>(null);
  const composing = useRef(false);
  const draftRef = useRef(issue.title);

  useEffect(() => {
    if (!key) {
      setStoredDraft(null);
      return;
    }
    const stored = readPlanDraft(key);
    setStoredDraft(stored !== null && stored.text !== issue.title ? stored : null);
  }, [key, issue.title]);

  useUnsavedChangesWarning(editing && draft.trim() !== issue.title);

  const applyTitle = (value: string) => {
    draftRef.current = value;
    setDraft(value);
  };

  const startTitle = (initial = issue.title, startVersion = issue.text_version) => {
    setEditing(true);
    applyTitle(initial);
    setBaseVersion(startVersion);
    setError(null);
    setConflict(null);
    setStoredDraft(initial !== issue.title ? { text: initial, version: startVersion } : null);
  };

  const resumeTitle = () => {
    if (!storedDraft) return;
    const version = storedDraft.version ?? issue.text_version;
    if (version !== issue.text_version) {
      setEditing(true);
      applyTitle(storedDraft.text);
      setBaseVersion(version);
      setError(null);
      setConflict({ title: issue.title, description: issue.description, version: issue.text_version });
      setStoredDraft(storedDraft);
      return;
    }
    startTitle(storedDraft.text, version);
  };

  const change = (value: string) => {
    applyTitle(value);
    if (key) writePlanDraft(key, value, issue.title, baseVersion);
    setStoredDraft(value !== issue.title ? { text: value, version: baseVersion } : null);
  };

  const cancel = () => {
    if (key) clearPlanDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    applyTitle(issue.title);
  };

  const save = async (text = draft, version = baseVersion) => {
    if (saving) return;
    const clean = text.trim();
    if (!clean) {
      setError("Add a title.");
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const saved = (await patch({ title: clean, text_version: version })) as DbtPlanningIssueDetail | undefined;
      const nextVersion = saved?.text_version ?? version + 1;
      if (draftRef.current === text) {
        if (key) clearPlanDraft(key);
        setStoredDraft(null);
        setEditing(false);
        setConflict(null);
      } else {
        setBaseVersion(nextVersion);
        if (key) writePlanDraft(key, draftRef.current, saved?.title ?? clean, nextVersion);
        setStoredDraft({ text: draftRef.current, version: nextVersion });
        setConflict(null);
      }
    } catch (e) {
      const current = staleCurrent(e);
      if (current) {
        setConflict(current);
      } else {
        setError(planErrorMessage(e, "Could not save the title. Try again."));
      }
    } finally {
      setSaving(false);
    }
  };

  const useTheirs = () => {
    if (!conflict) return;
    qc.setQueryData(planningKeys.issue(ws, issue.number), {
      status: 200,
      data: {
        ...issue,
        title: conflict.title,
        description: conflict.description,
        text_version: conflict.version,
      },
    });
    if (key) clearPlanDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    applyTitle(conflict.title);
  };

  const editConflict = () => {
    if (!conflict) return;
    setBaseVersion(conflict.version);
    setConflict(null);
    setError(null);
    if (draft.trim() !== issue.title && key) {
      writePlanDraft(key, draft, issue.title, conflict.version);
      setStoredDraft({ text: draft, version: conflict.version });
    }
  };

  const prs = issue.pull_requests;

  return (
    <header className="mb-4">
      <div className="mb-1">
        <BackLink to={issuesPath(ws)}>Issues</BackLink>
      </div>
      {editing ? (
        conflict ? (
          <div className="grid gap-2">
            <PageTitle className="sr-only">{issue.title}</PageTitle>
            <TextConflict
              mine={draft}
              theirs={conflict.title}
              busy={saving}
              onKeepMine={() => void save(draft, conflict.version)}
              onUseTheirs={useTheirs}
              onEdit={editConflict}
            />
          </div>
        ) : (
          <form
            className="flex flex-wrap items-start gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
          >
            <PageTitle className="sr-only">{issue.title}</PageTitle>
            <div className="grid min-w-0 flex-1 gap-1">
              <Label htmlFor={`issue-title-${issue.number}`} className="sr-only">
                Title
              </Label>
              <Input
                id={`issue-title-${issue.number}`}
                value={draft}
                autoFocus
                onChange={(event) => change(event.target.value)}
                onCompositionStart={() => {
                  composing.current = true;
                }}
                onCompositionEnd={() => {
                  composing.current = false;
                }}
                onKeyDown={(event) => {
                  if (event.key === "Escape") {
                    event.preventDefault();
                    cancel();
                    return;
                  }
                  if (event.key !== "Enter") return;
                  if (event.nativeEvent.isComposing || composing.current || event.keyCode === 229) {
                    event.preventDefault();
                    return;
                  }
                  event.preventDefault();
                  void save();
                }}
                aria-invalid={error ? true : undefined}
                aria-describedby={error ? `issue-title-error-${issue.number}` : undefined}
              />
              {error ? (
                <p id={`issue-title-error-${issue.number}`} role="alert" className="text-xs text-destructive">
                  {error}
                </p>
              ) : null}
            </div>
            <Button type="submit" size="sm" disabled={saving} className="mt-0.5">
              Save
            </Button>
            <Button type="button" size="sm" variant="outline" disabled={saving} className="mt-0.5" onClick={cancel}>
              Cancel
            </Button>
          </form>
        )
      ) : (
        <div className="flex flex-wrap-reverse items-start gap-3">
          <PageTitle className="min-w-0 flex-1 break-words">
            {issue.title}{" "}
            <span className="font-light text-muted-foreground">{issue.key}</span>
          </PageTitle>
          <div className="flex flex-wrap items-center gap-2">
            {canEdit ? (
              <Button type="button" variant="outline" size="sm" onClick={() => startTitle()}>
                Edit
              </Button>
            ) : null}
            {canDelete ? (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <IconButton aria-label="More actions">
                    <MoreHorizontal aria-hidden="true" className="size-4" />
                  </IconButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={onDelete}>Delete issue</DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            ) : null}
            {canWrite ? (
              <Button type="button" size="sm" onClick={onNewIssue}>
                New issue
              </Button>
            ) : null}
          </div>
        </div>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <IssueStateBadge issue={issue} />
        {issue.parent ? (
          <Link to={issuePath(ws, issue.parent.number)} className={CHIP_CLASS} data-name="parent chip">
            <StateIcon issue={issue.parent} size={14} />
            Parent: {issue.parent.title.trim() || "Deleted issue"}
          </Link>
        ) : null}
        {prs ? (
          prs.map((pr) => (
            <Link key={`${pr.project.id}-${pr.number}`} to={pr.href} data-name={`chip #${pr.number}`} className={CHIP_CLASS}>
              <span aria-hidden="true" className="inline-flex">
                <PullRequestIcon state={pr.state} size={14} />
              </span>
              <span>#{pr.number}</span>
            </Link>
          ))
        ) : issue.pull_requests_count > 0 ? (
          <span className={CHIP_CLASS}>
            {issue.pull_requests_count} linked pull request{issue.pull_requests_count === 1 ? "" : "s"}
          </span>
        ) : null}
        <SubIssueProgress counts={issue.sub_issues} />
      </div>
      {!editing && storedDraft !== null ? (
        <div
          role="status"
          className="mt-2 flex flex-wrap items-center gap-2 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs"
        >
          <span>You have an unsaved title draft.</span>
          <Button type="button" size="sm" variant="outline" onClick={resumeTitle}>
            Resume title draft
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={() => {
              if (key) clearPlanDraft(key);
              setStoredDraft(null);
            }}
          >
            Discard title draft
          </Button>
        </div>
      ) : null}
    </header>
  );
}

function IssueView({
  ws,
  issue,
  canWrite,
}: {
  ws: string;
  issue: DbtPlanningIssueDetail;
  canWrite: boolean;
}) {
  const navigate = useNavigate();
  const [newOpen, setNewOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const update = useUpdatePlanningIssue(ws);
  const remove = usePlanningDeleteIssue(ws);
  useMarkIssueRead(ws, issue.number);
  usePlanShortcuts({ newIssue: canWrite ? () => setNewOpen(true) : undefined });
  const patch = async (data: DbtPlanningUpdateIssue): Promise<DbtPlanningIssueDetail | undefined> => {
    const response = await update.mutateAsync({ workspace: ws, n: issue.number, data });
    return (response as { data?: DbtPlanningIssueDetail }).data;
  };
  const canEdit = issue.viewer.can_edit;
  const removeIssue = async () => {
    setDeleteError(null);
    try {
      await remove.mutateAsync({ workspace: ws, n: issue.number });
      setDeleteOpen(false);
      navigate(issuesPath(ws));
    } catch (e) {
      setDeleteError(planErrorMessage(e, "Could not delete the issue. Try again."));
    }
  };
  return (
    <PageContainer width="full">
      <IssueHeader
        ws={ws}
        issue={issue}
        canEdit={canEdit}
        canWrite={canWrite}
        canDelete={issue.viewer.can_delete}
        patch={patch}
        onNewIssue={() => setNewOpen(true)}
        onDelete={() => {
          setDeleteError(null);
          setDeleteOpen(true);
        }}
      />
      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_256px]">
        <div className="grid min-w-0 content-start gap-4">
          <DescriptionBox key={issue.number} ws={ws} issue={issue} canEdit={canEdit} patch={patch} />
          <SubIssues ws={ws} issue={issue} canEdit={canEdit} />
          <section data-name="Activity" className="grid">
            <h2 className="pb-2 text-base font-semibold">Comments</h2>
            <Timeline ws={ws} issueNumber={issue.number} />
            {canWrite ? <CommentBox ws={ws} issue={issue} patch={patch} /> : null}
          </section>
        </div>
        <aside aria-label="Issue details" className="min-w-0">
          <IssueSide ws={ws} issue={issue} canEdit={canEdit} patch={patch} />
        </aside>
      </div>
      {newOpen ? <NewIssueDialog ws={ws} onOpenChange={(open) => !open && setNewOpen(false)} /> : null}
      <AlertDialog open={deleteOpen} onOpenChange={setDeleteOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {issue.key}?</AlertDialogTitle>
            <AlertDialogDescription>
              This issue will be deleted. Its sub-issues become top issues in the workspace.
            </AlertDialogDescription>
          </AlertDialogHeader>
          {deleteError ? (
            <Alert variant="destructive">
              <AlertDescription>{deleteError}</AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
              onClick={() => void removeIssue()}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </PageContainer>
  );
}

function IssueSkeleton({ ws }: { ws: string }) {
  return (
    <PageContainer width="full">
      <div className="mb-1">
        <BackLink to={issuesPath(ws)}>Issues</BackLink>
      </div>
      <div data-testid="issue-skeleton" aria-hidden="true" className="grid gap-4">
        <Skeleton className="h-8 w-2/3" />
        <Skeleton className="h-6 w-32 rounded-full" />
        <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_256px]">
          <Skeleton className="h-48 w-full" />
          <Skeleton className="h-64 w-full" />
        </div>
      </div>
    </PageContainer>
  );
}

export default function IssuePage() {
  const ws = useParams().workspace ?? "";
  const key = useParams().key ?? "";
  const can = useWorkspacePermission();
  const canRead = can("dbt:plan:read");
  const canWrite = can("dbt:plan:write");
  const number = parseIssueKey(key);
  const issueQ = usePlanningIssue(ws, number ?? 0, canRead && number !== null);

  if (!canRead) return <Forbidden reason={PLAN_READ_REASON} />;

  if (number === null) {
    return (
      <StatePage
        eyebrow="Issues"
        title="Issue not found"
        link={{ to: issuesPath(ws), label: "Back to issues" }}
      >
        <p>Issues are named EG-9. That key is not one of them.</p>
      </StatePage>
    );
  }

  if (isForbidden(issueQ.error)) {
    return <Forbidden reason={refusalReason(issueQ.error, PLAN_READ_REASON)} />;
  }

  const status = issueQ.error instanceof ApiError ? issueQ.error.status : undefined;
  if (status === 404) {
    return (
      <StatePage
        eyebrow="Issues"
        title="Issue not found"
        link={{ to: issuesPath(ws), label: "Back to issues" }}
      >
        <p>That issue does not exist or was deleted.</p>
      </StatePage>
    );
  }
  if (status === 501 && !issueQ.data) {
    return (
      <StatePage
        eyebrow="Issues"
        title="Issues aren't available yet"
        link={{ to: pipelinesPath(ws), label: "Open Pipelines" }}
      >
        <p>This server does not have the issues API yet. Nothing on this page has changed.</p>
      </StatePage>
    );
  }

  if (issueQ.isLoading && !issueQ.data) return <IssueSkeleton ws={ws} />;

  if (!issueQ.data) {
    return (
      <PageContainer width="full">
        <div className="mb-1">
          <BackLink to={issuesPath(ws)}>Issues</BackLink>
        </div>
        <PageTitle>Issue</PageTitle>
        <div className="mt-3 grid gap-2">
          <Alert variant="destructive">
            <AlertDescription>{errorText(issueQ.error, "Could not load the issue.")}</AlertDescription>
          </Alert>
          <div>
            <Button type="button" variant="outline" size="sm" onClick={() => void issueQ.refetch()}>
              Retry
            </Button>
          </div>
        </div>
      </PageContainer>
    );
  }

  return <IssueView key={`${ws}:${issueQ.data.number}`} ws={ws} issue={issueQ.data} canWrite={canWrite} />;
}
