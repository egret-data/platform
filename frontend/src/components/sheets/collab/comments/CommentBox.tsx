import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { useMentionPicker, type FindPeople } from "@/components/mentions/MentionPicker";
import { encodeMentions, type MentionDraft, type MentionSpan } from "@/components/mentions/mentionText";
import { MAX_COMMENT, charCount } from "./useComments";

export interface CommentBoxProps {
  /** The place the comment goes ("Plan!C6", "Plan, row 4"), shown above the box; null when nothing that takes a comment is selected. */
  target: string | null;
  /** The text is the caller's: it outlives an error, a new selection and a remount. */
  value: string;
  onChange: (text: string) => void;
  /** Sends the text; answers null when saved, else the sentence to show. */
  onSubmit: (text: string) => Promise<string | null>;
  onCancel?: () => void;
  /** Each new number puts the focus in the box (Ctrl+Alt+M, Add comment); 0 or absent leaves it alone. */
  focusKey?: number;
  /** The mentions in `value` (spec §7.4); kept by the caller with the text. */
  spans?: MentionSpan[];
  /** The text and its mentions after a change; without it only `onChange` hears of changes. */
  onDraft?: (draft: MentionDraft) => void;
  /** Who may be mentioned; null or absent: `@` is a plain character. */
  findPeople?: FindPeople | null;
  /** Only for people who may share the workbook. */
  onShare?: () => void;
  /** Who can read the comment. */
  readers?: string;
  /** What to do when there is no target. */
  noTarget?: string;
}

const NO_SPANS: MentionSpan[] = [];

const WARN_AT = 100;

export const NO_CELL_TEXT = "Select a cell on a sheet tab to comment on it.";

/**
 * The box for a new comment. The text is plain and is cleared only after the server said yes: an error, a selection change
 * or `place_moved` keeps every character. Ctrl+Enter (Cmd+Enter) sends; Enter is a new line.
 */
export function CommentBox({ target, value, onChange, onSubmit, onCancel, focusKey = 0, spans = NO_SPANS, onDraft, findPeople, onShare, readers = "Everyone who can open this workbook can read this.", noTarget = NO_CELL_TEXT }: CommentBoxProps) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const noteId = useId();
  const errorId = useId();
  // Counted as sent: a mention is "@[<uuid>]" there, and characters are code points, as the server counts them.
  const left = MAX_COMMENT - charCount(encodeMentions({ text: value, spans }).body);
  const box = useRef<HTMLTextAreaElement>(null);
  const latest = useRef(value);
  latest.current = value;
  useEffect(() => {
    if (focusKey > 0) box.current?.focus();
  }, [focusKey]);
  const picker = useMentionPicker({
    draft: { text: value, spans },
    onDraft: onDraft ?? (d => onChange(d.text)),
    find: findPeople,
    onShare,
    box,
  });

  const submit = async () => {
    if (pending || target === null || value.trim() === "") return;
    setPending(true);
    setError(null);
    const sent = value;
    const answer = await onSubmit(sent);
    setPending(false);
    // Clear only what was sent: text typed while the save was on its way stays.
    if (answer === null) {
      if (latest.current === sent) onChange("");
    }
    else setError(answer);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (picker.onKeyDown(event)) return;
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void submit();
    } else if (event.key === "Escape") onCancel?.();
  };

  return (
    <form
      data-name="comment-box"
      className="flex flex-col gap-1.5 border-b p-3"
      onSubmit={event => {
        event.preventDefault();
        void submit();
      }}
    >
      {target !== null && (
        <p data-name="comment-place" className="truncate text-xs text-muted-foreground" title={target}>
          {"On "}
          <span className="font-medium text-foreground">{target}</span>
        </p>
      )}
      <textarea
        aria-label={target === null ? "Comment" : `Comment on ${target}`}
        aria-describedby={error === null ? noteId : `${errorId} ${noteId}`}
        className="min-h-20 w-full resize-y rounded-md border bg-background px-2 py-1.5 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
        placeholder={target === null ? undefined : "Add a comment"}
        value={value}
        ref={box}
        {...picker.inputProps}
        onKeyDown={onKeyDown}
      />
      {picker.list}
      {target === null && <p className="text-xs text-muted-foreground">{noTarget}</p>}
      {error !== null && (
        <p id={errorId} role="alert" className="text-xs text-destructive">
          {error}
        </p>
      )}
      <p id={noteId} className="text-xs text-muted-foreground">
        {readers}
      </p>
      <div className="flex items-center gap-2">
        {left <= WARN_AT && (
          <span className={cn("text-xs", left < 0 ? "text-destructive" : "text-muted-foreground")} aria-live="polite">
            {left < 0 ? `${-left} ${left === -1 ? "character" : "characters"} too many` : `${left} ${left === 1 ? "character" : "characters"} left`}
          </span>
        )}
        <Button type="submit" size="sm" className="ml-auto" disabled={pending || target === null || value.trim() === ""}>
          Comment
        </Button>
      </div>
    </form>
  );
}
