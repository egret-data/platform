import { useMemo, useRef, useState, useEffect, type ComponentProps } from "react";
import { Textarea } from "@/components/ui/textarea";
import { useMentionPicker, type FindPeople } from "./MentionPicker";
import { decodeMentions, encodeMentions, type MentionDraft, type MentionPerson } from "./mentionText";

/** The names behind the marks of a draft kept in this tab, so that a restored draft reads "@Name" again. */
function storedNames(key: string | undefined): MentionPerson[] {
  if (key === undefined) return [];
  try {
    const parsed: unknown = JSON.parse(window.sessionStorage.getItem(key) ?? "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((p): p is MentionPerson => typeof p?.id === "string" && typeof p?.name === "string");
  } catch {
    return [];
  }
}

function keepNames(key: string | undefined, draft: MentionDraft): void {
  if (key === undefined || draft.spans.length === 0) return;
  try {
    window.sessionStorage.setItem(key, JSON.stringify(draft.spans.map(({ id, name }) => ({ id, name }))));
  } catch {
    /* storage refused: a restored draft shows the marks */
  }
}

/**
 * A text box with the `@` list. `value` and `onChange` hold the text as it is stored (`@[<user id>]`); the box shows
 * "@Name" for the people in `people` and for those picked here.
 */
export function MentionTextarea({
  value,
  onChange,
  people,
  find,
  namesKey,
  onPickerOpen,
  onKeyDown,
  onBlur,
  onCompositionStart,
  onCompositionEnd,
  ...props
}: Omit<ComponentProps<typeof Textarea>, "value" | "onChange" | "ref"> & {
  value: string;
  onChange: (body: string) => void;
  people?: readonly MentionPerson[];
  find: FindPeople | null;
  /** Where the names of a kept draft go. */
  namesKey?: string;
  /** A dialog around the box keeps Esc for the list while it is open. */
  onPickerOpen?: (open: boolean) => void;
}) {
  const box = useRef<HTMLTextAreaElement>(null);
  const [held, setHeld] = useState<{ body: string; draft: MentionDraft } | null>(null);
  const decoded = useMemo(
    () => decodeMentions(value, [...(people ?? []), ...storedNames(namesKey)], true),
    [value, people, namesKey],
  );
  // What was typed here is shown as typed; a text from outside is read again.
  const draft = held !== null && held.body === value ? held.draft : decoded;

  const picker = useMentionPicker({
    draft,
    onDraft: next => {
      const { body } = encodeMentions(next);
      setHeld({ body, draft: next });
      keepNames(namesKey, next);
      onChange(body);
    },
    find,
    emptyText: "No one found.",
    box,
  });

  useEffect(() => {
    onPickerOpen?.(picker.open);
  }, [picker.open, onPickerOpen]);

  return (
    <div className="grid gap-1">
      <Textarea
        {...props}
        ref={box}
        value={draft.text}
        {...picker.inputProps}
        onCompositionStart={event => {
          picker.inputProps.onCompositionStart();
          onCompositionStart?.(event);
        }}
        onCompositionEnd={event => {
          picker.inputProps.onCompositionEnd(event);
          onCompositionEnd?.(event);
        }}
        onBlur={event => {
          picker.inputProps.onBlur(event);
          onBlur?.(event);
        }}
        onKeyDown={event => {
          if (!picker.onKeyDown(event)) onKeyDown?.(event);
        }}
      />
      {picker.list}
    </div>
  );
}
