import { Pencil } from "lucide-react";
import type { ReactNode } from "react";

import { Button } from "@/components/ui/button";

/**
 * The title row above a pivot or chart result: the tab's name and, while the editor is closed, a way back to it.
 * Double-clicking the row reopens the editor in the side panel (spec §5, §6); the Edit button is the same action for
 * keyboard and touch, where a double-click is not available. With the editor open (`onOpenEditor` absent) neither shows.
 */
export function VizResultHeader({ name, label, onOpenEditor, children }: { name: string; label: string; onOpenEditor?: () => void; children?: ReactNode }) {
  return (
    // The double-click is a shortcut for the Edit button beside it, which is the accessible path.
    <div data-testid="viz-result-header" data-name="viz-result-header" onDoubleClick={onOpenEditor} className="flex min-h-9 items-center gap-2">
      <h3 className="min-w-0 flex-1 truncate text-sm font-medium" title={name}>{name}</h3>
      {children}
      {onOpenEditor !== undefined && (
        <Button type="button" size="sm" variant="outline" className="gap-1.5" aria-label={`Edit ${label}`} onClick={onOpenEditor}>
          <Pencil aria-hidden className="h-3.5 w-3.5" /> Edit
        </Button>
      )}
    </div>
  );
}
