import { useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronDown, CircleDot } from "lucide-react";
import { useMe } from "@/api/hooks";
import type {
  DbtPlanningCloseReason,
  DbtPlanningIssueDetail,
  DbtPlanningUpdateIssue,
} from "@/api/generated/model";
import { usePlanningCreateComment } from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { MentionTextarea } from "@/components/mentions/MentionTextarea";
import type { FindPeople } from "@/components/mentions/MentionPicker";
import { Label } from "@/components/ui/label";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { clearPlanDraft, planDraftKey, planDraftNamesKey, readPlanDraft, writePlanDraft } from "./planDrafts";
import { issueMentionFinder } from "./mentions";
import { planErrorMessage } from "./planUi";

const CLOSE_REASONS: { value: DbtPlanningCloseReason; label: string; hint: string }[] = [
  { value: "completed", label: "Completed", hint: "Done, closed, fixed, resolved" },
  { value: "not_planned", label: "Not planned", hint: "Won't fix, can't repro, stale" },
  { value: "duplicate", label: "Duplicate", hint: "Duplicate of another issue" },
];

/** What the buttons beside "Comment" may do with the box. */
export interface CommentComposerActions {
  saving: boolean;
  hasText: boolean;
  /** Sends the typed text, if any, keeping whatever is typed while it is on the way. */
  send: () => Promise<void>;
  /** Runs one action at a time, showing the server's message when it fails. */
  run: (action: () => Promise<unknown>, fallback: string) => Promise<void>;
}

/** The comment box of an issue and of a pull request: draft, unsaved warning, Ctrl/Cmd+Enter. */
export function CommentComposer({
  id,
  draftKey: key,
  onSend,
  actions,
  find,
}: {
  id: string;
  /** Where the draft is kept; `null` while the signed-in user is not known. */
  draftKey: string | null;
  /** Who `@` offers. */
  find: FindPeople;
  onSend: (body: string) => Promise<unknown>;
  actions?: (box: CommentComposerActions) => ReactNode;
}) {
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const composing = useRef(false);
  const busy = useRef(false);
  const latestText = useRef("");

  useEffect(() => {
    if (!key) return;
    const stored = readPlanDraft(key);
    if (stored?.text) {
      latestText.current = stored.text;
      setText((current) => (current === "" ? stored.text : current));
    }
  }, [key]);

  useUnsavedChangesWarning(text.trim().length > 0);

  const change = (value: string) => {
    latestText.current = value;
    setText(value);
    if (key) writePlanDraft(key, value, "", null);
  };

  const send = async (): Promise<void> => {
    const sent = text;
    const clean = sent.trim();
    if (!clean) return;
    await onSend(clean);
    const current = latestText.current;
    if (current === sent) {
      if (key) clearPlanDraft(key);
      latestText.current = "";
      setText("");
    } else {
      const rest = current.startsWith(sent) ? current.slice(sent.length) : current;
      latestText.current = rest;
      setText(rest);
      if (key) writePlanDraft(key, rest, "", null);
    }
  };

  const run = async (action: () => Promise<unknown>, fallback: string) => {
    if (busy.current) return;
    busy.current = true;
    setSaving(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(planErrorMessage(e, fallback));
    } finally {
      busy.current = false;
      setSaving(false);
    }
  };

  const comment = async () => {
    if (!text.trim()) return;
    await run(send, "Could not send the comment. Try again.");
  };

  return (
    <form
      data-name="Comment box"
      className="mt-3 grid gap-3 border-t border-border pt-4"
      onSubmit={(event) => {
        event.preventDefault();
        void comment();
      }}
    >
      <h2 className="font-semibold">Add a comment</h2>
      {error ? (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      <Label htmlFor={id} className="sr-only">
        Comment
      </Label>
      <MentionTextarea
        find={find}
        namesKey={key === null ? undefined : planDraftNamesKey(key)}
        id={id}
        aria-label="Comment"
        placeholder="Use Markdown to format your comment"
        rows={4}
        value={text}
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
          void comment();
        }}
      />
      <div className="flex flex-wrap justify-end gap-2">
        {actions?.({ saving, hasText: text.trim().length > 0, send, run })}
        <Button type="submit" size="sm" disabled={saving}>
          Comment
        </Button>
      </div>
    </form>
  );
}

export function CommentBox({
  ws,
  issue,
  patch,
}: {
  ws: string;
  issue: DbtPlanningIssueDetail;
  patch: (data: DbtPlanningUpdateIssue) => Promise<DbtPlanningIssueDetail | undefined>;
}) {
  const create = usePlanningCreateComment(ws);
  const me = useMe();
  const key = me.data?.user_id ? planDraftKey(me.data.user_id, ws, issue.number, "comment") : null;
  const closed = issue.state === "closed";

  return (
    <CommentComposer
      id={`issue-comment-${issue.number}`}
      draftKey={key}
      find={issueMentionFinder(ws)}
      onSend={(body) => create.mutateAsync({ workspace: ws, n: issue.number, data: { body_md: body } })}
      actions={({ saving, hasText, send, run }) => {
        const closeWith = (reason: DbtPlanningCloseReason) =>
          void run(async () => {
            await send();
            await patch({ status: "done", close_reason: reason });
          }, "Could not close the issue. Try again.");
        return closed ? (
          <Button type="button" variant="outline" size="sm" disabled={saving} onClick={() => void run(() => patch({ status: "todo" }), "Could not reopen the issue. Try again.")}>
            <CircleDot aria-hidden="true" className="size-3.5 text-success" />
            Reopen issue
          </Button>
        ) : (
          <span className="inline-flex">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={saving}
              className="rounded-r-none"
              onClick={() => closeWith("completed")}
            >
              {hasText ? "Close with comment" : "Close issue"}
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  aria-label="Close with a reason"
                  disabled={saving}
                  className="rounded-l-none border-l-0 px-2"
                >
                  <ChevronDown aria-hidden="true" className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-72">
                <p className="border-b border-border px-3 py-2 text-sm font-semibold">Close as</p>
                {CLOSE_REASONS.map((reason) => (
                  <DropdownMenuItem key={reason.value} onSelect={() => closeWith(reason.value)}>
                    <span className="grid gap-0.5">
                      <span>{reason.label}</span>
                      <span className="text-xs text-muted-foreground">{reason.hint}</span>
                    </span>
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </span>
        );
      }}
    />
  );
}
