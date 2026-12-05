import { useEffect, useMemo } from "react";
import { useDbtManifestIndex } from "@/api/generated/dbt/dbt";
import { buildIndexView, type IndexView } from "../manifestIndex";
import { setAssistView } from "./monacoAssist";

/**
 * The manifest index behind autocomplete and go-to-definition, or `null` while there is none.
 *
 * One fetch per session: `staleTime: Infinity` means no refetch on focus, remount or a blanket
 * session invalidation. It is re-read when something that changes the manifest happens: an
 * invocation ends (`useStudioRuns` invalidates `/manifest`) and a `.yml` is saved
 * (`useStudioFiles`). A 409 (session not ready) or a missing manifest is an error here, and an
 * error means "no suggestions", silently: the editor works the same without them.
 */
export function useManifestIndex(ws: string, id: string): IndexView | null {
  const q = useDbtManifestIndex(ws, id, {
    query: { retry: false, staleTime: Infinity, refetchOnWindowFocus: false, refetchOnReconnect: false, refetchOnMount: "always" },
  });
  const data = q.data?.status === 200 ? q.data.data : null;
  const view = useMemo(() => (data ? buildIndexView(data) : null), [data]);
  useEffect(() => {
    setAssistView(view);
    return () => setAssistView(null);
  }, [view]);
  return view;
}
