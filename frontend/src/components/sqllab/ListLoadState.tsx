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
  if (isLoading) return <div role="status" className="p-4 text-center text-sm text-muted-foreground">Loading {what}…</div>;
  return null;
}
