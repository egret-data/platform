import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Pencil } from "lucide-react";
import { useMe } from "@/api/hooks";
import type { DbtPlanningIssueDetail, DbtPlanningUpdateIssue } from "@/api/generated/model";
import { planningKeys } from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { MentionTextarea } from "@/components/mentions/MentionTextarea";
import { decodeMentions } from "@/components/mentions/mentionText";
import { Label } from "@/components/ui/label";
import { timeAgo } from "@/lib/relativeTime";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { PersonAvatar } from "./IssueBadges";
import { PlanMarkdown } from "./PlanMarkdown";
import { clearPlanDraft, planDraftKey, planDraftNamesKey, readPlanDraft, writePlanDraft, type PlanDraft } from "./planDrafts";
import { issueMentionFinder, mentionPeople } from "./mentions";
import { personName, planErrorMessage, staleCurrent, type StaleCurrent } from "./planUi";

/** The 409 conflict UI: both texts side by side, visible and copyable, nothing overwritten silently. */
export function TextConflict({
  mine,
  theirs,
  busy = false,
  onKeepMine,
  onUseTheirs,
  onEdit,
}: {
  mine: string;
  theirs: string;
  busy?: boolean;
  onKeepMine: () => void;
  onUseTheirs: () => void;
  onEdit: () => void;
}) {
  return (
    <div role="region" aria-label="Text conflict" className="grid gap-3 rounded-md border border-destructive/40 p-3">
      <p role="alert" className="text-sm text-destructive">
        A colleague saved a newer version. Both texts are below; nothing was overwritten.
      </p>
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="grid gap-1">
          <h3 className="text-xs font-semibold text-muted-foreground">Mine</h3>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 text-xs select-text">
            {mine}
          </pre>
        </div>
        <div className="grid gap-1">
          <h3 className="text-xs font-semibold text-muted-foreground">Theirs</h3>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 text-xs select-text">
            {theirs}
          </pre>
        </div>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" disabled={busy} onClick={onKeepMine}>
          Keep mine
        </Button>
        <Button type="button" size="sm" variant="outline" disabled={busy} onClick={onUseTheirs}>
          Use theirs
        </Button>
        <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={onEdit}>
          Edit
        </Button>
      </div>
    </div>
  );
}

export function DescriptionBox({
  ws,
  issue,
  canEdit,
  patch,
}: {
  ws: string;
  issue: DbtPlanningIssueDetail;
  canEdit: boolean;
  patch: (data: DbtPlanningUpdateIssue) => Promise<unknown>;
}) {
  const qc = useQueryClient();
  const me = useMe();
  const key = me.data?.user_id ? planDraftKey(me.data.user_id, ws, issue.number, "description") : null;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(issue.description);
  const [baseVersion, setBaseVersion] = useState(issue.text_version);
  const [error, setError] = useState<string | null>(null);
  const [conflict, setConflict] = useState<StaleCurrent | null>(null);
  const [saving, setSaving] = useState(false);
  const [storedDraft, setStoredDraft] = useState<PlanDraft | null>(null);
  const composing = useRef(false);
  const draftRef = useRef(issue.description);

  useEffect(() => {
    if (!key) {
      setStoredDraft(null);
      return;
    }
    const stored = readPlanDraft(key);
    setStoredDraft(stored !== null && stored.text !== issue.description ? stored : null);
  }, [key, issue.description]);

  useUnsavedChangesWarning(editing && draft !== issue.description);

  const applyDraft = (value: string) => {
    draftRef.current = value;
    setDraft(value);
  };

  const startEdit = (initial = issue.description, startVersion = issue.text_version) => {
    setEditing(true);
    applyDraft(initial);
    setBaseVersion(startVersion);
    setError(null);
    setConflict(null);
    setStoredDraft(initial !== issue.description ? { text: initial, version: startVersion } : null);
  };

  const resumeDraft = () => {
    if (!storedDraft) return;
    const version = storedDraft.version ?? issue.text_version;
    if (version !== issue.text_version) {
      setEditing(true);
      applyDraft(storedDraft.text);
      setBaseVersion(version);
      setError(null);
      setConflict({ title: issue.title, description: issue.description, version: issue.text_version });
      setStoredDraft(storedDraft);
      return;
    }
    startEdit(storedDraft.text, version);
  };

  const change = (value: string) => {
    applyDraft(value);
    if (key) writePlanDraft(key, value, issue.description, baseVersion);
    setStoredDraft(value !== issue.description ? { text: value, version: baseVersion } : null);
  };

  const cancel = () => {
    if (key) clearPlanDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    applyDraft(issue.description);
  };

  const discardStored = () => {
    if (key) clearPlanDraft(key);
    setStoredDraft(null);
  };

  const save = async (text = draft, version = baseVersion) => {
    if (saving) return;
    setSaving(true);
    setError(null);
    try {
      const saved = (await patch({ description: text, text_version: version })) as DbtPlanningIssueDetail | undefined;
      const savedText = saved?.description ?? text;
      const nextVersion = saved?.text_version ?? version + 1;
      if (draftRef.current === text) {
        if (key) clearPlanDraft(key);
        setStoredDraft(null);
        setEditing(false);
        setConflict(null);
      } else {
        setBaseVersion(nextVersion);
        if (key) writePlanDraft(key, draftRef.current, savedText, nextVersion);
        setStoredDraft({ text: draftRef.current, version: nextVersion });
        setConflict(null);
      }
    } catch (e) {
      const current = staleCurrent(e);
      if (current) {
        setConflict(current);
      } else {
        setError(planErrorMessage(e, "Could not save the description. Try again."));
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
    // The answer to the refused save names nobody: read the people of a mention in their text.
    if (conflict.description.includes("@[")) void qc.invalidateQueries({ queryKey: planningKeys.issue(ws, issue.number) });
    if (key) clearPlanDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    applyDraft(conflict.description);
  };

  const editConflict = () => {
    if (!conflict) return;
    setBaseVersion(conflict.version);
    setConflict(null);
    setError(null);
    if (draft !== issue.description && key) {
      writePlanDraft(key, draft, issue.description, conflict.version);
      setStoredDraft({ text: draft, version: conflict.version });
    }
  };

  return (
    <section data-name="Description" className="rounded-md border border-border">
      <div className="flex h-10 items-center gap-2 rounded-t-md border-b border-border bg-muted/40 px-3">
        {issue.author ? <PersonAvatar person={issue.author} decorative className="h-6 w-6 text-xs" /> : null}
        <span className="font-semibold">{personName(issue.author)}</span>
        <span className="text-muted-foreground">opened {timeAgo(issue.created_at)}</span>
        {canEdit && !editing ? (
          <IconButton aria-label="Edit description" className="ml-auto" onClick={() => startEdit()}>
            <Pencil aria-hidden="true" className="size-3.5" />
          </IconButton>
        ) : null}
      </div>
      <div className="grid gap-3 p-4">
        {editing ? (
          conflict ? (
            <TextConflict
              mine={decodeMentions(draft, mentionPeople(issue.mentions), true).text}
              theirs={decodeMentions(conflict.description, mentionPeople(issue.mentions), true).text}
              busy={saving}
              onKeepMine={() => void save(draft, conflict.version)}
              onUseTheirs={useTheirs}
              onEdit={editConflict}
            />
          ) : (
            <form
              className="grid gap-3"
              onSubmit={(event) => {
                event.preventDefault();
                void save();
              }}
            >
              <Label htmlFor={`issue-description-${issue.number}`} className="sr-only">
                Description
              </Label>
              <MentionTextarea
                find={issueMentionFinder(ws)}
                people={mentionPeople(issue.mentions)}
                namesKey={key === null ? undefined : planDraftNamesKey(key)}
                id={`issue-description-${issue.number}`}
                rows={5}
                value={draft}
                onChange={change}
                onCompositionStart={() => {
                  composing.current = true;
                }}
                onCompositionEnd={() => {
                  composing.current = false;
                }}
                onKeyDown={(event) => {
                  if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
                  if (event.nativeEvent.isComposing || composing.current || event.keyCode === 229) return;
                  event.preventDefault();
                  void save();
                }}
                aria-invalid={error ? true : undefined}
                aria-describedby={error ? `issue-description-error-${issue.number}` : undefined}
              />
              {error ? (
                <Alert variant="destructive" id={`issue-description-error-${issue.number}`}>
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              ) : null}
              <div className="flex flex-wrap gap-2">
                <Button type="submit" size="sm" disabled={saving}>
                  Save
                </Button>
                <Button type="button" size="sm" variant="outline" disabled={saving} onClick={cancel}>
                  Cancel
                </Button>
              </div>
            </form>
          )
        ) : (
          issue.description ? (
            <PlanMarkdown text={issue.description} ws={ws} mentions={issue.mentions} />
          ) : (
            <p className="text-sm italic text-muted-foreground">No description provided.</p>
          )
        )}
        {!editing && storedDraft !== null ? (
          <div
            role="status"
            className="flex flex-wrap items-center gap-2 rounded-md border border-border bg-muted/40 px-3 py-2 text-xs"
          >
            <span>You have an unsaved description draft.</span>
            <Button type="button" size="sm" variant="outline" onClick={resumeDraft}>
              Resume draft
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={discardStored}>
              Discard
            </Button>
          </div>
        ) : null}
      </div>
    </section>
  );
}
