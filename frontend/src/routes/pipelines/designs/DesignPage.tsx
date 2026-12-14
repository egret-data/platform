import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { toast } from "sonner";
import { Download } from "lucide-react";
import { downloadTextFile } from "@/lib/downloadTextFile";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { MarkdownPreview } from "@/components/dbt/studio/FilePreview";
import { Forbidden } from "@/routes/Forbidden";
import { NotFound } from "@/routes/NotFound";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { fullTimestamp, timeAgo } from "@/lib/relativeTime";
import { errorText } from "@/lib/errorText";
import {
  exportDesign, isApiStatus, useCreateDesignComment, useDeleteDesign, useDesign, useDesignAction, useDesignComments,
  useDesignHistory, useDesignsAvailable, useUpdateDesign, type DesignAction,
} from "@/api/designs";
import type { DbtDesignDetailDto } from "@/api/generated/model";
import { DesignStateBadge, designErrorText } from "./designUi";

const DONE: Record<DesignAction, string> = {
  submit: "Submitted for review.",
  withdraw: "Withdrawn. The design is a draft again.",
  reopen: "Reopened as a draft.",
  approve: "Approved.",
  reject: "Changes requested.",
};

/** One design: its document, the actions its state allows, the discussion and the history. */
export default function DesignPage() {
  const { workspace: ws = "", projectId = "", name = "" } = useParams();
  const available = useDesignsAvailable(ws);
  const q = useDesign(ws, projectId, name);
  const comments = useDesignComments(ws, projectId, name);
  const [tab, setTab] = useState("overview");
  const history = useDesignHistory(ws, projectId, name, tab === "history");
  const action = useDesignAction(ws, projectId, name);
  const del = useDeleteDesign(ws, projectId, name);
  const navigate = useNavigate();
  const [editing, setEditing] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [rejecting, setRejecting] = useState(false);
  const [approving, setApproving] = useState(false);
  const [confirm, setConfirm] = useState<null | "reopen" | "delete">(null);

  if (!available && !q.isSuccess) return q.isLoading ? null : <NotFound />;
  if (q.isError) {
    if (isApiStatus(q.error, 403)) return <Forbidden reason="You need permission to read this design." />;
    if (isApiStatus(q.error, 404)) return <NotFound />;
    return (
      <PageContainer>
        <Alert variant="destructive">
          <AlertDescription>
            {errorText(q.error, "Could not load the design.")} <Button size="sm" variant="outline" onClick={() => void q.refetch()}>Retry</Button>
          </AlertDescription>
        </Alert>
      </PageContainer>
    );
  }
  const d = q.data;
  if (!d) {
    return (
      <PageContainer>
        <Skeleton className="mb-3 h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </PageContainer>
    );
  }
  const v = d.viewer;
  const run = (a: DesignAction, body?: { comment?: string } | { reason: string }, after?: () => void) =>
    action.mutate({ action: a, body }, {
      onSuccess: () => { toast.success(DONE[a]); after?.(); },
      onError: (e) => toast.error(designErrorText(e, errorText(e, "Could not update the design."))),
    });

  const onExport = () => {
    setExporting(true);
    exportDesign(ws, projectId, name)
      .then((r) => { downloadTextFile(r.path.split("/").pop() || `${name}.md`, r.content_md); toast.success(`Downloaded ${r.path}`); })
      .catch((e) => toast.error(designErrorText(e, errorText(e, "Could not export the design."))))
      .finally(() => setExporting(false));
  };

  const actions = (
    <>
      <Button variant="outline" disabled={exporting} title="Download the design as the file to commit under docs/designs" onClick={onExport}>
        <Download className="mr-1 h-4 w-4" aria-hidden />Export
      </Button>
      {d.state === "draft" || d.state === "rejected" ? (
        <Button variant="outline" disabled={!v.can_edit || editing} title={!v.can_edit ? (v.why_not_edit ?? "You can't edit this design.") : undefined} onClick={() => setEditing(true)}>Edit</Button>
      ) : null}
      {d.state === "draft" || d.state === "rejected" ? (
        <Button disabled={!v.can_submit || action.isPending} title={!v.can_submit ? (v.why_not_edit ?? "You can't submit this design.") : undefined} onClick={() => run("submit")}>
          Submit for review
        </Button>
      ) : null}
      {d.state === "in_review" ? (
        <>
          <Button variant="outline" disabled={!v.can_withdraw || action.isPending} title={!v.can_withdraw ? (v.why_not_edit ?? "Only an editor can withdraw.") : undefined} onClick={() => run("withdraw")}>Withdraw</Button>
          <Button variant="outline" disabled={!v.can_decide} title={!v.can_decide ? (v.why_not_decide ?? "You can't decide on this design.") : undefined} onClick={() => setRejecting(true)}>Request changes</Button>
          <Button disabled={!v.can_decide} title={!v.can_decide ? (v.why_not_decide ?? "You can't decide on this design.") : undefined} onClick={() => setApproving(true)}>Approve</Button>
        </>
      ) : null}
      {d.state === "approved" ? (
        <Button variant="outline" disabled={!v.can_reopen} title={!v.can_reopen ? (v.why_not_edit ?? "You can't reopen this design.") : undefined} onClick={() => setConfirm("reopen")}>Reopen</Button>
      ) : null}
      {d.state === "draft" || d.state === "rejected" ? (
        <Button variant="outline" disabled={!v.can_delete} title={!v.can_delete ? (v.why_not_edit ?? "You can't delete this design.") : undefined} onClick={() => setConfirm("delete")}>Delete</Button>
      ) : null}
    </>
  );

  return (
    <PageContainer>
      <DetailHeader
        back={{ to: `/pipelines/${ws}/designs`, label: "Designs" }}
        title={d.title}
        status={<DesignStateBadge state={d.state} />}
        description={<span className="font-mono text-xs">{d.path}</span>}
        actions={actions}
        meta={<Facts d={d} />}
      />
      {d.state === "rejected" && d.rejected_reason ? (
        <Alert className="mb-4">
          <AlertTitle>Changes requested{d.rejected_by ? ` by ${personName(d.rejected_by)}` : ""}</AlertTitle>
          <AlertDescription className="whitespace-pre-wrap">{d.rejected_reason}</AlertDescription>
        </Alert>
      ) : null}
      {d.state === "approved" ? (
        <p role="status" className="mb-4 text-sm text-muted-foreground">
          Approved as version {d.approved_revision ?? d.revision}{d.approved_by ? ` by ${personName(d.approved_by)}` : ""}. To change it, reopen it first.
        </p>
      ) : null}
      <Tabs value={tab} onValueChange={setTab}>
        <TabsList>
          <TabsTrigger value="overview">Overview</TabsTrigger>
          <TabsTrigger value="discussion">Discussion{comments.data ? ` (${comments.data.items.filter((c) => c.kind === "comment").length})` : ""}</TabsTrigger>
          <TabsTrigger value="history">History</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="space-y-6 pt-4">
          {editing ? (
            <Editor key={d.revision} ws={ws} d={d} onDone={() => setEditing(false)} />
          ) : d.body_md.trim() ? (
            <MarkdownPreview text={d.body_md} />
          ) : (
            <p className="text-sm text-muted-foreground">This design has no content yet.</p>
          )}
          <section aria-labelledby="design-crs" className="space-y-2">
            <h2 id="design-crs" className="text-base font-semibold">Change requests</h2>
            {d.change_requests.length === 0 ? (
              <p className="text-sm text-muted-foreground">No change request links this design yet. Link one from its page.</p>
            ) : (
              <ul className="space-y-1 text-sm">
                {d.change_requests.map((c) => (
                  <li key={c.number}>
                    <Link className="hover:underline" to={`/pipelines/${ws}/changes/${d.project_id}/${c.number}`}>#{c.number} {c.title}</Link>
                    <span className="ml-2 text-muted-foreground">{c.status}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </TabsContent>
        <TabsContent value="discussion" className="pt-4">
          <Discussion ws={ws} d={d} comments={comments} />
        </TabsContent>
        <TabsContent value="history" className="pt-4">
          {history.isLoading ? <Skeleton className="h-24 w-full" /> : history.isError ? (
            <Alert variant="destructive"><AlertDescription>{errorText(history.error, "Could not load the history.")}</AlertDescription></Alert>
          ) : (history.data?.items.length ?? 0) === 0 ? (
            <p className="text-sm text-muted-foreground">Nothing has happened to this design yet.</p>
          ) : (
            <ol className="space-y-2 text-sm">
              {history.data!.items.map((h, i) => (
                <li key={i}>
                  <span className="font-medium">{h.event.replace(/_/g, " ")}</span>
                  {h.revision !== null ? <span className="text-muted-foreground"> · version {h.revision}</span> : null}
                  {h.actor ? <span className="text-muted-foreground"> · {personName(h.actor)}</span> : null}
                  <span className="text-muted-foreground" title={fullTimestamp(h.at)}> · {timeAgo(h.at)}</span>
                </li>
              ))}
            </ol>
          )}
        </TabsContent>
      </Tabs>

      {rejecting ? <ReasonDialog title="Request changes" label="What needs to change?" confirm="Request changes" required
        onClose={() => setRejecting(false)} pending={action.isPending}
        onSubmit={(reason) => run("reject", { reason }, () => setRejecting(false))} /> : null}
      {approving ? <ReasonDialog title="Approve design" label="Comment (optional)" confirm="Approve"
        onClose={() => setApproving(false)} pending={action.isPending}
        onSubmit={(comment) => run("approve", comment ? { comment } : {}, () => setApproving(false))} /> : null}
      <ConfirmActionDialog open={confirm === "reopen"} onOpenChange={(o) => !o && setConfirm(null)} title="Reopen this design?"
        description="It goes back to a draft and loses its approval. Change requests that link it will no longer meet a design gate until it is approved again."
        confirmLabel="Reopen" onConfirm={() => run("reopen")} />
      <ConfirmActionDialog open={confirm === "delete"} onOpenChange={(o) => !o && setConfirm(null)} title="Delete this design?"
        description="The design and its discussion are removed. This can't be undone."
        confirmLabel="Delete design"
        onConfirm={() => del.mutate(undefined, {
          onSuccess: () => { toast.success("Design deleted."); navigate(`/pipelines/${ws}/designs`); },
          onError: (e) => toast.error(designErrorText(e, errorText(e, "Could not delete the design."))),
        })} />
    </PageContainer>
  );
}

function Facts({ d }: { d: DbtDesignDetailDto }) {
  const bits: [string, string][] = [
    ["Project", d.project_name],
    ["Version", String(d.revision)],
    ["Owners", d.owners.length ? d.owners.map((o) => personName(o)).join(", ") : "—"],
    ["Deadline", d.deadline ?? "—"],
    ["Updated", timeAgo(d.updated_at)],
  ];
  return (
    <>
      {bits.map(([k, val]) => (
        <span key={k} className="flex items-center gap-1.5">
          <span className="text-xs uppercase tracking-wide text-muted-foreground">{k}</span>
          <span>{val}</span>
        </span>
      ))}
    </>
  );
}

function Editor({ ws, d, onDone }: { ws: string; d: DbtDesignDetailDto; onDone: () => void }) {
  const [title, setTitle] = useState(d.title);
  const [body, setBody] = useState(d.body_md);
  const [preview, setPreview] = useState(false);
  const [stale, setStale] = useState(false);
  const save = useUpdateDesign(ws, d.project_id, d.name);
  const dirty = title !== d.title || body !== d.body_md;
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate({ base_revision: d.revision, title: title.trim(), body_md: body }, {
          onSuccess: () => { toast.success("Saved."); onDone(); },
          onError: (err) => {
            if ((err as { code?: string }).code === "design_stale") setStale(true);
            else toast.error(designErrorText(err, errorText(err, "Could not save the design.")));
          },
        });
      }}
    >
      {stale ? (
        <Alert variant="destructive" role="alert">
          <AlertDescription>{designErrorText({ code: "design_stale" }, "")} Your text stays here so you can copy it.</AlertDescription>
        </Alert>
      ) : null}
      <div className="space-y-1.5">
        <Label htmlFor="design-edit-title">Title</Label>
        <Input id="design-edit-title" value={title} onChange={(e) => setTitle(e.target.value)} maxLength={120} />
      </div>
      <div className="space-y-1.5">
        <div className="flex items-center justify-between">
          <Label htmlFor="design-edit-body">Document (Markdown)</Label>
          <Button type="button" size="sm" variant="ghost" aria-pressed={preview} onClick={() => setPreview((p) => !p)}>{preview ? "Edit" : "Preview"}</Button>
        </div>
        {preview ? <div className="min-h-48 rounded-md border p-3"><MarkdownPreview text={body} /></div>
          : <Textarea id="design-edit-body" className="min-h-64 font-mono text-sm" value={body} onChange={(e) => setBody(e.target.value)} />}
      </div>
      <div className="flex gap-2">
        <Button type="submit" disabled={!dirty || title.trim() === "" || save.isPending} title={!dirty ? "Nothing to save yet." : undefined}>{save.isPending ? "Saving…" : "Save"}</Button>
        <Button type="button" variant="outline" onClick={onDone}>Cancel</Button>
        {stale ? <Button type="button" variant="outline" onClick={() => { void save.reset(); onDone(); }}>Discard and reload</Button> : null}
      </div>
    </form>
  );
}

function Discussion({ ws, d, comments }: { ws: string; d: DbtDesignDetailDto; comments: ReturnType<typeof useDesignComments> }) {
  const [text, setText] = useState("");
  const post = useCreateDesignComment(ws, d.project_id, d.name);
  const items = comments.data?.items ?? [];
  return (
    <div className="space-y-4">
      {comments.isLoading ? <Skeleton className="h-24 w-full" /> : comments.isError ? (
        <Alert variant="destructive"><AlertDescription>{errorText(comments.error, "Could not load the discussion.")}</AlertDescription></Alert>
      ) : items.length === 0 ? (
        <p className="text-sm text-muted-foreground">No comments yet.</p>
      ) : (
        <ul className="space-y-3">
          {items.map((c) => (
            <li key={c.id} className={c.kind === "event" ? "text-sm text-muted-foreground" : "rounded-md border p-3 text-sm"}>
              <div className="mb-1 text-xs text-muted-foreground">
                {c.author ? personName(c.author) : "System"} · <span title={fullTimestamp(c.created_at)}>{timeAgo(c.created_at)}</span>
                {c.kind === "event" && c.event ? <> · {c.event.replace(/_/g, " ")}</> : null}
              </div>
              {c.body_md ? <p className="whitespace-pre-wrap break-words">{c.body_md}</p> : null}
            </li>
          ))}
        </ul>
      )}
      <form
        className="space-y-2"
        onSubmit={(e) => {
          e.preventDefault();
          post.mutate({ body_md: text.trim() }, {
            onSuccess: () => setText(""),
            onError: (err) => toast.error(designErrorText(err, errorText(err, "Could not post the comment."))),
          });
        }}
      >
        <Label htmlFor="design-comment">Add a comment</Label>
        <Textarea id="design-comment" value={text} onChange={(e) => setText(e.target.value)} disabled={!d.viewer.can_comment} />
        <Button type="submit" disabled={!d.viewer.can_comment || text.trim() === "" || post.isPending}
          title={!d.viewer.can_comment ? "You can't comment on this design." : text.trim() === "" ? "Write a comment first." : undefined}>Comment</Button>
      </form>
    </div>
  );
}

function ReasonDialog({ title, label, confirm, required, pending, onClose, onSubmit }: {
  title: string; label: string; confirm: string; required?: boolean; pending: boolean; onClose: () => void; onSubmit: (text: string) => void;
}) {
  const [text, setText] = useState("");
  const blocked = required && text.trim() === "";
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form onSubmit={(e) => { e.preventDefault(); if (!blocked) onSubmit(text.trim()); }} className="space-y-3">
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription>{required ? "The author sees this and can edit and submit again." : "Shown in the discussion."}</DialogDescription>
          </DialogHeader>
          <Label htmlFor="design-reason">{label}</Label>
          <Textarea id="design-reason" value={text} onChange={(e) => setText(e.target.value)} />
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>Cancel</Button>
            <Button type="submit" disabled={blocked || pending} title={blocked ? "Say what needs to change." : undefined}>{confirm}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
