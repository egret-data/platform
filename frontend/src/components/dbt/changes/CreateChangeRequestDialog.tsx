import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { ApiError } from "@/api/client";
import { invalidatePullRequests } from "@/api/pullRequests";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Checkbox } from "@/components/ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { BranchPicker } from "@/components/dbt/changes/BranchPicker";
import {
  getDbtListChangeRequestsQueryKey,
  useDbtCreateChangeRequest,
  useDbtGitPush,
  useDbtListBranches,
  useDbtListProjects,
} from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtProjectDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";

const titleOf = (branch: string) => branch.replace(/[-_/]+/g, " ").trim();
const notConnected = (error: unknown) => error instanceof ApiError && error.code === "git_host_not_connected";
const noConnection = (name: string) => `Pull requests need a GitHub connection. ${name} has none.`;

/**
 * Create a pull request. From a branch (the Studio, an issue) the head is filled in; from the list
 * the person picks the project and the branch. A branch must already be on the remote: when the
 * server says it is not (`branch_not_on_remote`) the dialog offers Push, which needs the Studio
 * session (`canPush`), and creates the request again once the push went through.
 */
export function CreateChangeRequestDialog({
  ws,
  projectId,
  branch,
  defaultBase,
  open,
  onOpenChange,
  onCreated,
  canPush = false,
  initialDescription = "",
}: {
  ws: string;
  /** Left out: the person picks one of the workspace's projects. */
  projectId?: string;
  /** Left out: the person picks a branch of the Git host. */
  branch?: string;
  defaultBase?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (cr: DbtChangeRequestDto, projectId: string) => void;
  /** The Studio session can push the branch; without one the dialog can only say so. */
  canPush?: boolean;
  initialDescription?: string;
}) {
  const can = useWorkspacePermission();
  // With the head filled in, the caller already asked for the right.
  const refused = branch === undefined && !can("dbt:cr:create");
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        {refused ? (
          <>
            <DialogHeader>
              <DialogTitle>Open a pull request</DialogTitle>
              <DialogDescription>You need the dbt:cr:create permission to open a pull request.</DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
                Close
              </Button>
            </DialogFooter>
          </>
        ) : (
          <PullRequestForm
            ws={ws}
            projectId={projectId}
            branch={branch}
            defaultBase={defaultBase}
            onCancel={() => onOpenChange(false)}
            onCreated={onCreated}
            canPush={canPush}
            initialDescription={initialDescription}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function PullRequestForm({
  ws,
  projectId,
  branch,
  defaultBase,
  onCancel,
  onCreated,
  canPush,
  initialDescription,
}: {
  ws: string;
  projectId?: string;
  branch?: string;
  defaultBase?: string;
  onCancel: () => void;
  onCreated: (cr: DbtChangeRequestDto, projectId: string) => void;
  canPush: boolean;
  initialDescription: string;
}) {
  const qc = useQueryClient();
  const create = useDbtCreateChangeRequest();
  const push = useDbtGitPush();
  const projectsQ = useDbtListProjects(ws, { query: { retry: false, enabled: projectId === undefined } });
  const projects: DbtProjectDto[] = projectsQ.data?.status === 200 ? projectsQ.data.data : [];
  const [pickedProject, setPickedProject] = useState<string | null>(null);
  const project = projectId ?? pickedProject ?? projects[0]?.id ?? "";
  const current = projects.find((p) => p.id === project);
  const [pickedHead, setPickedHead] = useState("");
  const head = branch ?? pickedHead;
  const [typedTitle, setTypedTitle] = useState<string | null>(null);
  const title = typedTitle ?? titleOf(head);
  const [description, setDescription] = useState(initialDescription);
  const [typedBase, setTypedBase] = useState<string | null>(null);
  const base = typedBase ?? defaultBase ?? current?.default_branch ?? "";
  const [draft, setDraft] = useState(false);
  const [error, setError] = useState<unknown>(null);

  // Without a head the branches come from the Git host; this first answer also says whether there is
  // a connection and a branch at all.
  const branchesQ = useDbtListBranches(ws, project, {}, { query: { retry: false, enabled: branch === undefined && project !== "" } });
  const branches = branchesQ.data?.status === 200 ? branchesQ.data.data : undefined;
  const nothingToMerge = branches && !branches.truncated && branches.items.every((b) => b === base);
  const blocked =
    branch !== undefined
      ? null
      : projectsQ.isSuccess && projects.length === 0
        ? "Connect a Git repository in Develop first."
        : branchesQ.isError
          ? notConnected(branchesQ.error)
            ? noConnection(current?.name ?? "This project")
            : dbtErrorMessage(branchesQ.error, "Could not list the branches.")
          : nothingToMerge
            ? `${current?.name ?? "This project"} has no branch besides ${base}. Push one from Studio first.`
            : null;

  const needsPush = dbtErrorKind(error) === "branch_not_on_remote";
  const busy = create.isPending || push.isPending;
  const problem = head === "" ? "Pick the branch to merge." : title.trim() === "" ? "Give the pull request a title." : null;

  async function submit() {
    setError(null);
    try {
      const r = await create.mutateAsync({
        workspace: ws,
        id: project,
        data: { branch: head, base: base.trim() || null, title: title.trim(), description: description.trim() || null, draft },
      });
      if (r.status !== 201) throw new Error("Unexpected answer from the server.");
      await qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, project) });
      await invalidatePullRequests(qc, ws);
      toast.success(`Pull request #${r.data.number} created`);
      onCreated(r.data, project);
    } catch (e) {
      setError(e);
    }
  }

  async function pushAndRetry() {
    setError(null);
    try {
      await push.mutateAsync({ workspace: ws, id: project, data: {} });
    } catch (e) {
      setError(e);
      return;
    }
    toast.success(`Pushed ${head}`);
    await submit();
  }

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!problem && !busy && !blocked) void submit();
  };

  return (
    <form onSubmit={onSubmit} className="space-y-4">
      <DialogHeader>
        <DialogTitle>Open a pull request</DialogTitle>
        <DialogDescription>
          {head ? (
            <>
              Opens a pull request for <span className="font-mono">{head}</span> on the Git host and starts CI on it.
            </>
          ) : (
            "Opens a pull request on the Git host and starts CI on it."
          )}
        </DialogDescription>
      </DialogHeader>
      {projectId === undefined && projects.length > 1 ? (
        <div className="space-y-1.5">
          <Label htmlFor="cr-project">Project</Label>
          <Select
            value={project}
            onValueChange={(v) => {
              setPickedProject(v);
              setPickedHead("");
              setTypedBase(null);
              setError(null);
            }}
          >
            <SelectTrigger id="cr-project">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {projects.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      ) : null}
      {blocked ? (
        <p className="text-sm text-muted-foreground">{blocked}</p>
      ) : (
        <>
          <div className="space-y-1.5">
            <Label htmlFor="cr-base">Base branch</Label>
            <Input id="cr-base" className="font-mono" value={base} onChange={(e) => setTypedBase(e.target.value)} />
          </div>
          {branch === undefined && project !== "" ? <BranchPicker key={project} ws={ws} projectId={project} base={base} value={pickedHead} onChange={setPickedHead} /> : null}
          <div className="space-y-1.5">
            <Label htmlFor="cr-title">Title</Label>
            <Input id="cr-title" value={title} onChange={(e) => setTypedTitle(e.target.value)} autoFocus={branch !== undefined} aria-invalid={typedTitle !== null && title.trim() === "" ? true : undefined} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="cr-desc">Description (optional)</Label>
            <Textarea id="cr-desc" rows={4} value={description} onChange={(e) => setDescription(e.target.value)} />
          </div>
          <div className="flex items-center gap-2">
            <Checkbox id="cr-draft" checked={draft} onCheckedChange={(v) => setDraft(v === true)} />
            <Label htmlFor="cr-draft" className="font-normal">
              Open as a draft
            </Label>
          </div>
        </>
      )}
      {error ? (
        <Alert variant="destructive" role="alert">
          <AlertDescription>
            {notConnected(error) ? noConnection(current?.name ?? "This project") : dbtErrorMessage(error, "Could not create the pull request.")}
            {needsPush && !canPush ? " Push it from the Studio's Git panel." : null}
          </AlertDescription>
        </Alert>
      ) : null}
      <DialogFooter>
        <Button type="button" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        {needsPush && canPush ? (
          <Button type="button" disabled={busy} onClick={() => void pushAndRetry()}>
            {push.isPending ? "Pushing…" : "Push branch and create"}
          </Button>
        ) : (
          <Button type="submit" disabled={busy || problem !== null || blocked !== null} title={blocked ?? problem ?? undefined}>
            {create.isPending ? "Creating…" : "Create pull request"}
          </Button>
        )}
      </DialogFooter>
    </form>
  );
}
