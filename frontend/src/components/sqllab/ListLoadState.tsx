import { Skeleton } from "@/components/ui/skeleton";

/** What a sidebar list shows while its query is loading or has failed, so the
 *  empty-list text ("No queries run yet.") never stands in for "we don't know". */
export function ListLoadState({ what, isLoading, isError }: { what: string; isLoading?: boolean; isError?: boolean }) {
  if (isError) {
    return (
      <div role="alert" className="p-4 text-center text-sm text-destructive">
        Couldn’t load {what}. You may not have access, or the server had a problem. Reload to try again.
      </div>
    );
  }
  // A skeleton, not a bare "Loading…" (FE-STATE-2); `aria-label` names it for a screen reader.
  if (isLoading) {
    return (
      <div role="status" aria-label={`Loading ${what}`} className="space-y-2 p-3">
        <Skeleton className="h-5 w-full" /><Skeleton className="h-5 w-4/5" /><Skeleton className="h-5 w-3/5" />
      </div>
    );
  }
  return null;
}
