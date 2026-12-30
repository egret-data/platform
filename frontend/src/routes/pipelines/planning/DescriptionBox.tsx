import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Pencil } from "lucide-react";
import type { DbtPlanningIssueDetail, DbtPlanningUpdateIssue } from "@/api/generated/model";
import { planningKeys } from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { timeAgo } from "@/lib/relativeTime";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { PersonAvatar } from "./IssueBadges";
import { PlanMarkdown } from "./PlanMarkdown";
import { personName, planErrorMessage, staleCurrent, type StaleCurrent } from "./planUi";

const DRAFT_PREFIX = "egret-plan-draft";

export interface DraftRecord {
  text: string;
  version: number | null;
}

export function draftKey(ws: string, n: number, field: "title" | "description" | "comment"): string {
  return `${DRAFT_PREFIX}:${ws}:${n}:${field}`;
}

export function readDraft(key: string): DraftRecord | null {
  try {
    const raw = window.sessionStorage.getItem(key);
    if (raw === null) return null;
    try {
      const parsed = JSON.parse(raw) as { text?: unknown; version?: unknown } | null;
      if (parsed && typeof parsed === "object" && typeof parsed.text === "string") {
        return { text: parsed.text, version: typeof parsed.version === "number" ? parsed.version : null };
      }
    } catch {
      /* a plain-text draft from before versions were kept */
    }
    return { text: raw, version: null };
  } catch {
    return null;
  }
}

export function writeDraft(key: string, value: string, saved: string, version: number | null = null): void {
  try {
    if (value === saved) window.sessionStorage.removeItem(key);
    else if (version === null) window.sessionStorage.setItem(key, value);
    else window.sessionStorage.setItem(key, JSON.stringify({ text: value, version }));
  } catch {
    /* storage refused (private mode, quota): the draft still stays in memory */
  }
}

export function clearDraft(key: string): void {
  try {
    window.sessionStorage.removeItem(key);
  } catch {
    /* ignore */
  }
}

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
  const key = draftKey(ws, issue.number, "description");
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(issue.description);
  const [baseVersion, setBaseVersion] = useState(issue.text_version);
  const [error, setError] = useState<string | null>(null);
  const [conflict, setConflict] = useState<StaleCurrent | null>(null);
  const [saving, setSaving] = useState(false);
  const [storedDraft, setStoredDraft] = useState<DraftRecord | null>(() => {
    const stored = readDraft(key);
    return stored !== null && stored.text !== issue.description ? stored : null;
  });
  const composing = useRef(false);

  useUnsavedChangesWarning(editing && draft !== issue.description);

  const startEdit = (initial = issue.description, startVersion = issue.text_version) => {
    setEditing(true);
    setDraft(initial);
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
      setDraft(storedDraft.text);
      setBaseVersion(version);
      setError(null);
      setConflict({ title: issue.title, description: issue.description, version: issue.text_version });
      setStoredDraft(storedDraft);
      return;
    }
    startEdit(storedDraft.text, version);
  };

  const change = (value: string) => {
    setDraft(value);
    writeDraft(key, value, issue.description, baseVersion);
    setStoredDraft(value !== issue.description ? { text: value, version: baseVersion } : null);
  };

  const cancel = () => {
    clearDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    setDraft(issue.description);
  };

  const discardStored = () => {
    clearDraft(key);
    setStoredDraft(null);
  };

  const save = async (text = draft, version = baseVersion) => {
    if (saving) return;
    setSaving(true);
    setError(null);
    try {
      await patch({ description: text, text_version: version });
      clearDraft(key);
      setStoredDraft(null);
      setEditing(false);
      setConflict(null);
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
    clearDraft(key);
    setStoredDraft(null);
    setEditing(false);
    setConflict(null);
    setError(null);
    setDraft(conflict.description);
  };

  const editConflict = () => {
    if (!conflict) return;
    setBaseVersion(conflict.version);
    setConflict(null);
    setError(null);
    if (draft !== issue.description) {
      writeDraft(key, draft, issue.description, conflict.version);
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
              mine={draft}
              theirs={conflict.description}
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
              <Textarea
                id={`issue-description-${issue.number}`}
                rows={5}
                value={draft}
                onChange={(event) => change(event.target.value)}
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
            <PlanMarkdown text={issue.description} ws={ws} />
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
