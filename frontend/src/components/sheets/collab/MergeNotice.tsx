import { Button } from "@/components/ui/button";

/** What an unsaved copy could not bring back as it was (spec §5.4): one line for each place both people changed. Closes on Dismiss. */
export function MergeNotice({ lines, dismiss }: { lines: readonly string[]; dismiss: () => void }) {
  if (lines.length === 0) return null;
  return (
    <section data-name="merge-notice" role="status" aria-label="Unsaved copy restored" className="flex items-start gap-2 border-b bg-background px-3 py-2 text-sm">
      <div className="flex-1">
        <p className="font-medium">Your unsaved copy was restored, with {lines.length === 1 ? "one place" : `${lines.length} places`} to check.</p>
        <ul className="list-disc pl-5">
          {lines.map((line, i) => (
            <li key={i}>{line}</li>
          ))}
        </ul>
      </div>
      <Button type="button" size="sm" variant="ghost" onClick={dismiss}>
        Dismiss
      </Button>
    </section>
  );
}
