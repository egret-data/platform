import type { Ref } from "react";
import { Search, X } from "lucide-react";
import { Input } from "@/components/ui/input";

/**
 * The search box of the issues list (spec 9.3): the box holds the commit-on-Enter
 * search text, Clear filter empties it, and a refused search shows its message
 * under the box while the list stays.
 */
export function SearchBox({
  value,
  onChange,
  onSubmit,
  onClear,
  error,
  placeholder,
  inputRef,
}: {
  value: string;
  onChange: (value: string) => void;
  onSubmit: () => void;
  onClear: () => void;
  error?: string | null;
  placeholder?: string;
  inputRef?: Ref<HTMLInputElement>;
}) {
  const errorId = "issues-search-error";
  return (
    <div className="min-w-52 flex-1">
      <form
        role="search"
        className="flex min-w-0 overflow-hidden rounded-md border border-border bg-background"
        onSubmit={(event) => {
          event.preventDefault();
          onSubmit();
        }}
      >
        <Input
          ref={inputRef}
          aria-label="Search"
          placeholder={placeholder}
          value={value}
          onChange={(event) => onChange(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            if (event.nativeEvent.isComposing) return;
            event.preventDefault();
            onSubmit();
          }}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
          className="h-8 min-w-0 flex-1 rounded-none border-0 px-3 text-sm shadow-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        />
        {value ? (
          <button
            type="button"
            aria-label="Clear filter"
            onClick={onClear}
            className="px-2 text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
          >
            <X aria-hidden="true" className="h-4 w-4" />
          </button>
        ) : null}
        <span className="grid place-items-center border-l border-border bg-muted px-2.5">
          <Search aria-hidden="true" className="h-4 w-4 text-muted-foreground" />
        </span>
      </form>
      {error ? (
        <p id={errorId} role="alert" className="mt-1 text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}
