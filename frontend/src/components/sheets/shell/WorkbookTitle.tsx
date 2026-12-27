import { useRef, type KeyboardEvent } from "react";

import { cn } from "@/lib/utils";

interface WorkbookTitleProps {
  name: string;
  canRename: boolean;
  onChange: (name: string) => void;
}

/**
 * The workbook's name. It reads as plain text and looks like a field only while it is edited. It stays an input, so a
 * click puts the caret where it was made, and the name is saved while it is typed.
 */
export function WorkbookTitle({ name, canRename, onChange }: WorkbookTitleProps) {
  /** The name when the edit began: Escape, or leaving the field blank, puts it back. */
  const before = useRef(name);

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    // While an IME composes, Enter and Escape belong to it.
    if (event.nativeEvent.isComposing) return;
    if (event.key !== "Enter" && event.key !== "Escape") return;
    event.preventDefault();
    if (event.key === "Escape" && name !== before.current) onChange(before.current);
    event.currentTarget.blur();
  };

  return (
    // The hidden copy of the name gives the field its width, so what follows stands right after the text.
    <div className="inline-grid min-w-0 max-w-[min(100%-1.75rem,28rem)] items-center text-base font-semibold" data-name="workbook-title">
      <span aria-hidden className="invisible col-start-1 row-start-1 min-w-8 overflow-hidden whitespace-pre border border-transparent px-2">
        {name}
      </span>
      <input
        aria-label="Workbook name"
        title={name}
        size={1}
        value={name}
        readOnly={!canRename}
        onFocus={() => {
          before.current = name;
        }}
        onBlur={() => {
          if (canRename && name.trim() === "" && before.current.trim() !== "") onChange(before.current);
        }}
        onChange={event => onChange(event.target.value)}
        onKeyDown={onKeyDown}
        className={cn(
          "col-start-1 row-start-1 h-8 w-full min-w-0 text-ellipsis rounded-md border border-transparent bg-transparent px-2 outline-none",
          canRename
            ? "cursor-text hover:bg-muted focus:border-ring focus:bg-background focus:ring-1 focus:ring-inset focus:ring-ring"
            : "cursor-default focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
        )}
      />
    </div>
  );
}
