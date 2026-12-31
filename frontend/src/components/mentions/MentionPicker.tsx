import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ChangeEvent, type CompositionEvent, type FocusEvent, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import type { MentionCandidate } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { applyText, insertMention, mentionQuery, type MentionDraft } from "./mentionText";

/**
 * Asks the server who may be mentioned (spec §7.4). Answers null when this server has no mentions (501, or an answer that
 * is not a candidate list): the picker then stays off. Throws on any other failure.
 */
export type FindPeople = ((q: string, signal: AbortSignal) => Promise<MentionCandidate[] | null>) & {
  /**
   * The people of one row of a connected table. Each question costs an engine lookup and the server takes few of them, so
   * the answer can be long in coming: the list there is stays, narrowed to what is typed, until the next one is in.
   */
  row?: true;
};

const plain = (text: string) => text.normalize("NFD").replace(/\p{M}/gu, "").replace(/đ/gi, "d").toLowerCase();

/** The people of an older answer whose name, or its hint, still holds what is typed now, accents aside. */
export function narrow(people: readonly MentionCandidate[], q: string): MentionCandidate[] {
  const wanted = plain(q);
  return people.filter(p => plain(p.name).includes(wanted) || plain(p.hint ?? "").includes(wanted));
}

/** At most this many people are shown, as the server promises (spec §7.4). */
const MAX_SHOWN = 10;

export interface MentionPickerOptions {
  draft: MentionDraft;
  onDraft: (draft: MentionDraft) => void;
  /** Null or absent: no picker, `@` is a plain character. */
  find?: FindPeople | null;
  /** Given only to people who may share the workbook: "Not here? Share the workbook". */
  onShare?: () => void;
  /** Said when nobody matches. */
  emptyText?: string;
  box: RefObject<HTMLTextAreaElement | null>;
}

export interface MentionPicker {
  /** Spread on the textarea (with `value={draft.text}`). */
  inputProps: {
    "aria-autocomplete"?: "list";
    "aria-controls"?: string;
    "aria-activedescendant"?: string;
    onChange: (event: ChangeEvent<HTMLTextAreaElement>) => void;
    onCompositionStart: () => void;
    onCompositionEnd: (event: CompositionEvent<HTMLTextAreaElement>) => void;
    onBlur: (event: FocusEvent<HTMLTextAreaElement>) => void;
  };
  /** Call first in the textarea's key handler: true when the picker used the key. */
  onKeyDown: (event: KeyboardEvent<HTMLTextAreaElement>) => boolean;
  open: boolean;
  /** The list to render below the box, or null. */
  list: ReactNode;
}

type Query = { start: number; query: string };

/** The caret after the text became `next` though `typed` was typed: where it was, or as far from the end as it was. */
function caretAfter(typed: string, caret: number, next: string): number {
  if (next === typed) return caret;
  if (next.slice(0, caret) === typed.slice(0, caret)) return caret;
  return Math.max(0, next.length - (typed.length - caret));
}

/**
 * The `@` list of a comment box (spec §7.4): typing `@la` asks the server, only the newest answer counts, arrows move,
 * Enter picks, Tab moves on to the list's share link, Esc closes. While an input method is composing (Vietnamese Telex, say) nothing is asked and no key is
 * taken; the query is read when the composition ends. Names are rendered as text, never as HTML.
 */
export function useMentionPicker({ draft, onDraft, find, onShare, emptyText = "No one found who can open this workbook.", box }: MentionPickerOptions): MentionPicker {
  const [off, setOff] = useState(false);
  const [query, setQuery] = useState<Query | null>(null);
  const [people, setPeople] = useState<MentionCandidate[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [active, setActive] = useState(0);
  const seq = useRef(0);
  const abort = useRef<AbortController | null>(null);
  const composing = useRef(false);
  const caret = useRef<number | null>(null);
  const latest = useRef(draft);
  useEffect(() => {
    latest.current = draft;
  });
  const listId = useId();
  const panel = useRef<HTMLDivElement>(null);
  const enabled = find != null && !off;

  useEffect(() => () => abort.current?.abort(), []);

  // Puts the caret back where it belongs after the text was changed for the person (a mention added or removed whole).
  useLayoutEffect(() => {
    const at = caret.current;
    if (at === null || box.current === null) return;
    caret.current = null;
    box.current.setSelectionRange(at, at);
  }, [draft.text, box]);

  const close = useCallback(() => {
    seq.current++;
    abort.current?.abort();
    abort.current = null;
    setQuery(null);
    setPeople(null);
    setFailed(false);
  }, []);

  const ask = useCallback(
    (q: Query | null) => {
      if (!enabled || find == null) return;
      if (q === null) {
        close();
        return;
      }
      if (query !== null && q.start === query.start && q.query === query.query) return;
      setQuery(q);
      setActive(0);
      setPeople(before => {
        const kept = find.row === true && before !== null && !failed ? narrow(before, q.query) : [];
        return kept.length > 0 ? kept : null;
      });
      setFailed(false);
      const n = ++seq.current;
      abort.current?.abort();
      const controller = new AbortController();
      abort.current = controller;
      find(q.query, controller.signal).then(
        list => {
          // An older question answered late: its list is not the one asked for now.
          if (n !== seq.current) return;
          if (list === null) {
            setOff(true);
            close();
            return;
          }
          const seen = new Set<string>();
          setPeople(list.filter(p => !seen.has(p.id) && (seen.add(p.id), true)).slice(0, MAX_SHOWN));
        },
        () => {
          if (n !== seq.current) return;
          setPeople([]);
          setFailed(true);
        },
      );
    },
    [enabled, find, query, close, failed],
  );

  const pick = (person: MentionCandidate) => {
    if (query === null) return;
    const next = insertMention(latest.current, { start: query.start, end: query.start + 1 + query.query.length }, person);
    caret.current = query.start + person.name.length + 2;
    onDraft(next);
    close();
  };

  const onChange = (event: ChangeEvent<HTMLTextAreaElement>) => {
    const typed = event.target.value;
    const at = event.target.selectionStart ?? typed.length;
    const next = applyText(latest.current, typed, at);
    const where = caretAfter(typed, at, next.text);
    if (next.text !== typed) caret.current = where;
    latest.current = next;
    onDraft(next);
    if (!composing.current) ask(mentionQuery(next.text, where, next.spans));
  };

  const onCompositionEnd = (event: CompositionEvent<HTMLTextAreaElement>) => {
    composing.current = false;
    const el = event.currentTarget;
    let current = latest.current;
    // Some browsers send the last input after compositionend: take the box's text as it is now.
    if (el.value !== current.text) {
      current = applyText(current, el.value, el.selectionStart ?? el.value.length);
      latest.current = current;
      onDraft(current);
    }
    ask(mentionQuery(current.text, el.selectionStart ?? current.text.length, current.spans));
  };

  const open = enabled && query !== null;
  const shown = people ?? [];

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // Keys belong to the input method while it composes (keyCode 229 in Chrome and Safari).
    if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return true;
    if (!open) return false;
    switch (event.key) {
      case "ArrowDown":
      case "ArrowUp": {
        if (shown.length === 0) return false;
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        setActive(i => (i + step + shown.length) % shown.length);
        return true;
      }
      case "Enter": {
        if (event.ctrlKey || event.metaKey || shown.length === 0) return false;
        event.preventDefault();
        pick(shown[Math.min(active, shown.length - 1)]!);
        return true;
      }
      case "Escape":
        event.preventDefault();
        event.stopPropagation();
        close();
        return true;
      default:
        return false;
    }
  };

  const optionId = (i: number) => `${listId}-${i}`;
  const list = open ? (
    <div
      ref={panel}
      data-name="mention-picker"
      className="rounded-md border bg-popover text-sm text-popover-foreground shadow-sm"
      onBlur={event => {
        const to = event.relatedTarget;
        if (to instanceof Node && (panel.current?.contains(to) || to === box.current)) return;
        close();
      }}
    >
      {people === null && (
        <p role="status" className="px-2 py-1.5 text-xs text-muted-foreground">
          Searching…
        </p>
      )}
      {people !== null && shown.length === 0 && (
        <p role="status" className="px-2 py-1.5 text-xs text-muted-foreground">
          {failed ? "People could not be loaded." : find?.row === true ? "No one found." : emptyText}
        </p>
      )}
      <ul role="listbox" id={listId} aria-label="People to mention" className="max-h-48 overflow-y-auto py-1">
        {shown.map((p, i) => (
          // Keys stay on the textbox, which points at the active option (aria-activedescendant); the click is for the mouse.
          // eslint-disable-next-line jsx-a11y/click-events-have-key-events
          <li
            key={p.id}
            id={optionId(i)}
            role="option"
            aria-selected={i === active}
            className={cn("flex cursor-pointer items-baseline gap-1.5 px-2 py-1", i === active && "bg-muted")}
            onMouseDown={event => event.preventDefault()}
            onMouseEnter={() => setActive(i)}
            onClick={() => pick(p)}
          >
            <span className="truncate">{p.name}</span>
            {p.hint !== null && p.hint !== "" && <span className="truncate text-xs text-muted-foreground">{p.hint}</span>}
          </li>
        ))}
      </ul>
      {onShare !== undefined && (
        <button
          type="button"
          className="block w-full border-t px-2 py-1.5 text-left text-xs text-primary hover:underline focus-visible:underline"
          onMouseDown={event => event.preventDefault()}
          onClick={() => {
            close();
            onShare();
          }}
        >
          Not here? Share the workbook
        </button>
      )}
    </div>
  ) : null;

  return {
    inputProps: {
      ...(enabled ? { "aria-autocomplete": "list" as const } : {}),
      ...(open ? { "aria-controls": listId } : {}),
      ...(open && shown.length > 0 ? { "aria-activedescendant": optionId(Math.min(active, shown.length - 1)) } : {}),
      onChange,
      onCompositionStart: () => {
        composing.current = true;
      },
      onCompositionEnd,
      onBlur: event => {
        // Tab to "Not here? Share the workbook" keeps the list; anywhere else closes it.
        if (event.relatedTarget instanceof Node && panel.current?.contains(event.relatedTarget)) return;
        close();
      },
    },
    onKeyDown,
    open,
    list,
  };
}
