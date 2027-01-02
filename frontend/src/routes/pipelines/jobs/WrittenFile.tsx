import { Badge } from "@/components/ui/badge";
import { useIsNarrowViewport } from "@/lib/useIsNarrowViewport";
import { cn } from "@/lib/utils";
import { TEXTS } from "./jobTexts";

/**
 * The file the server would commit, read only and as plain text. While the form has issues the last good text stays,
 * grey. Below the form and closed on a narrow screen.
 */
export function WrittenFile({ path, text, stale, problem }: {
  path: string | undefined;
  text: string | null;
  stale: boolean;
  /** Why the server wrote nothing, when it could not be asked. */
  problem: string | undefined;
}) {
  const narrow = useIsNarrowViewport();
  const body = (
    <>
      {problem && <p role="status" className="px-4 py-2 text-sm text-destructive">{problem}</p>}
      {stale && <p className="px-4 py-2 text-sm text-muted-foreground">{TEXTS.finishForm}</p>}
      {text !== null && (
        <pre
          role="region"
          // Scrolls sideways on a narrow screen, so the keyboard must reach it.
          // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          tabIndex={0}
          aria-label="The DAG file"
          data-stale={stale}
          className={cn("overflow-x-auto px-4 py-3 font-mono text-xs leading-6", stale && "text-muted-foreground")}
        >
          {text.replace(/\n$/, "").split("\n").map((line, i) => (
            <span key={i} className="block">
              <span aria-hidden className="inline-block w-8 select-none text-muted-foreground">{i + 1}</span>
              {line}
            </span>
          ))}
        </pre>
      )}
    </>
  );
  const head = (
    <>
      <span className="min-w-0 break-all font-mono text-sm">{(text !== null && path) || "The file"}</span>
      {text !== null && <Badge variant="secondary" className="ml-auto shrink-0">Written for you</Badge>}
    </>
  );
  return (
    <div data-testid="written-file" className="min-w-0 space-y-3">
      {narrow ? (
        <details className="rounded-lg border">
          <summary className="flex cursor-pointer items-center gap-2 px-4 py-3">{head}</summary>
          {body}
        </details>
      ) : (
        <div className="rounded-lg border">
          <div className="flex items-center gap-2 border-b px-4 py-3">{head}</div>
          {body}
        </div>
      )}
      <p className="text-sm text-muted-foreground">{TEXTS.onlyCopy}</p>
    </div>
  );
}
