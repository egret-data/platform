import { Info } from "lucide-react";
import type { TabWarning } from "@/api/generated/model";

const NONE: readonly TabWarning[] = [];

export interface OpenNoticesProps {
  warnings?: readonly TabWarning[];
  dismissed: readonly string[];
  /** Dismiss was pressed: the codes of the notices on screen. */
  onDismiss: (codes: string[]) => void;
}

/**
 * What the server says about the data a tab opened with ("Part of this data is newer than the last refresh."), in its own
 * words, above the grid. Each sentence shows once. `dismissed` holds the codes the user has hidden; a notice with another
 * code still shows.
 * The live region stays on the page while empty: a screen reader reads what is added to it, not one that arrives full. It is
 * not `role="status"`: the save state owns that role on this screen.
 */
export function OpenNotices({ warnings = NONE, dismissed, onDismiss }: OpenNoticesProps) {
  const shown = warnings.filter(w => !dismissed.includes(w.code));
  const messages = [...new Set(shown.map(w => w.message))];
  return (
    <div aria-live="polite" data-name="open-notices">
      {messages.length > 0 && (
        <div className="flex items-start gap-2 border-b bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground">
          <Info aria-hidden className="mt-px h-3.5 w-3.5 shrink-0" />
          <ul className="min-w-0 flex-1 space-y-0.5">
            {messages.map(m => (
              <li key={m}>{m}</li>
            ))}
          </ul>
          <button
            type="button"
            className="shrink-0 rounded px-1 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            onClick={() => onDismiss(shown.map(w => w.code))}
          >
            Dismiss
          </button>
        </div>
      )}
    </div>
  );
}
