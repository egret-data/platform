import { cn } from "@/lib/utils";

export type GridCell = { key: string; label: string; mark: string; className: string; detail?: string };

/**
 * One square per day, newest last. A cell says its state in words (title and screen-reader text) and
 * with a mark, never with colour alone. With `onPick` a cell is a button; without, it is a plain box.
 */
export function PartitionGrid({
  cells, onPick, selected, testId = "partition-grid", label = "Partitions",
}: {
  cells: GridCell[]; onPick?: (key: string) => void; selected?: string | null; testId?: string; label?: string;
}) {
  return (
    <ul className="flex flex-wrap gap-1" aria-label={label} data-testid={testId}>
      {cells.map((c) => {
        const text = `${c.key}: ${c.label}${c.detail ? `. ${c.detail}` : ""}`;
        const box = (
          <>
            <span aria-hidden className="text-xs leading-none">{c.mark}</span>
            <span className="sr-only">{text}</span>
          </>
        );
        const cls = cn("flex h-8 w-8 items-center justify-center rounded-sm border text-foreground", c.className, selected === c.key && "ring-2 ring-ring");
        return (
          <li key={c.key} data-testid={`cell-${c.key}`} data-status={c.label}>
            {onPick ? (
              <button type="button" title={text} aria-pressed={selected === c.key} onClick={() => onPick(c.key)} className={cn(cls, "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring")}>{box}</button>
            ) : (
              <span title={text} className={cls}>{box}</span>
            )}
          </li>
        );
      })}
    </ul>
  );
}
